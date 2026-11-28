//! The static precision check of §2.2.1 Phase 5 (D73, M5/14 P3): a cached function never
//! rounds an intermediate value. The paper gives no precision rule; ours, checked on B's source
//! before a candidate runs, beside the narration check ([`crate::narration`]) and with the same
//! outcome (a refused file is not run, nor judged):
//!
//! - **Scope: the whole file.** Every function, method, nested item and closure, reached from
//!   `run` or not, and the tokens of every macro call (`json!`, `vec!`, `format!`, ...). A
//!   macro's tokens are parsed as comma-separated expressions; when they do not parse, they are
//!   split at their top-level `,`, `;` and lone `:` and each piece is parsed alone; a piece that
//!   still does not parse is scanned token by token (and its bracketed groups as macro tokens
//!   again). The token scan applies (a), (b) and (b2), not (c) (a known miss, D73).
//! - **(a)** any reference to a method or function named `round` or `round_ties_even`: a method
//!   call, a call by a path ending in that name (`f64::round(x)`, `round(x)`), a path of two or
//!   more segments ending in it used as a value (`.map(f64::round)`), or a function or method
//!   the file itself defines under that name (so `.map(round)` of a local `fn round` is caught).
//! - **(b)** a `floor`, `ceil` or `trunc` call (method or path) whose receiver or an argument
//!   contains, anywhere inside it, a scale-up by a power of ten: a multiplication (`*`, `*=`) by
//!   a power of ten above 1 (`10.0`, `100`, `1e2`, `-100.0`, or a `powi`/`powf`/`pow` of a
//!   literal 10 by a positive exponent) or a division (`/`, `/=`) by one below 1 (`0.01`,
//!   `10f64.powi(-2)`; an exponent that is not a literal, or a literal behind a cast that may
//!   change its sign, counts either way). A division by a power of ten above 1
//!   (`(n / 10.0).ceil()`, boxes of 10) is a count, not flagged.
//! - **(b2)** a remainder or Euclidean step by a power of ten below 1 (`x % 0.01`, `%=`,
//!   `rem_euclid(0.001)`, `div_euclid(0.01)`): cutting decimals without a cut call.
//! - **(c)** a parse (`.parse`, `str::parse(..)`, `f64::from_str(..)`, `FromStr::from_str(..)`)
//!   of a chain (method calls, parentheses, references, derefs, indexing) that starts at a
//!   `format!`, `write!` or `writeln!` whose format string, also one built by `concat!` from
//!   literals, has a precision (`{:.2}`, `{x:.3}`, `{:.*}`): rounding through text.
//!
//! Not flagged: `floor`, `ceil` and `trunc` of anything else, integer division, casts, and a
//! precision format that is only displayed. Known misses (D73; left to the Phase 5 prompt and to
//! M6): a scaled value bound to a variable and cut later, `as` casts, text parsed in another
//! statement, a power of ten held in a named constant or split into factors, `mul_add`,
//! `ops::Mul::mul`, `fract` arithmetic, a cut named as a value (`.map(f64::floor)`), a power of
//! a base other than 10 (`0.1f64.powi(2)`), a call in a (c) chain (`String::from(..)`), a
//! computed divisor (`x / (1.0 / 100.0)`), and the token scan's imprecision (a divisor read as
//! its leading literal, a power call not read whole).
//!
//! **Fail closed.** A source the check cannot fully check fails it with one entry
//! ([`Unchecked`]): over the narration check's size or nesting limits (it shares them, and its
//! parse thread), unparseable, or over [`WORK_BUDGET`], a fixed budget for the scan's repeated
//! walks (nested macro groups that do not parse, chains of cuts). The root is exempt exactly
//! when [`root_exempt`] holds (P4); the caller decides.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::str::FromStr;

use arc_host::parse_limits::{
    MAX_RUN_CEILING, ParseThread, ParseThreadError, check_nesting, on_parse_thread,
};
use proc_macro2::{Delimiter, Spacing, Span, TokenStream, TokenTree};
use syn::ext::IdentExt as _;
use syn::parse::Parser as _;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{BinOp, Expr, Ident, Lit, Token, UnOp};

use crate::BuilderConfig;
use crate::artifacts::{Contract, Kind};

/// Sites listed one by one in the feedback; the rest are counted in one more entry (P3).
pub const MAX_LISTED_SITES: usize = 8;

/// The scan's work budget, in units of one token walked or parsed or one node (expression,
/// item, statement, type or pattern) visited outside the single pass over the file. A source at
/// the default size cap with ordinary macro use spends a small fraction of it; nested macro
/// groups that do not parse, or long chains of cuts, spend it, and the source then fails closed
/// ([`Unchecked::OverBudget`]).
pub const WORK_BUDGET: u64 = 2_000_000;

/// A fault of the host, not of B's source: the check could not run.
#[derive(Debug, thiserror::Error)]
pub enum PrecisionError {
    /// The parsing thread could not be started.
    #[error("the precision check thread could not start")]
    Spawn(#[source] std::io::Error),
    /// The parsing thread panicked (a host bug).
    #[error("the precision check failed internally (a host bug)")]
    Internal,
}

/// Which of P3's patterns a site matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    /// (a) `round` or `round_ties_even`.
    Round,
    /// (b) `floor`, `ceil` or `trunc` of a value scaled up by a power of ten.
    ScaledCut,
    /// (b2) a remainder or Euclidean step by a power of ten below 1.
    Remainder,
    /// (c) a precision format parsed back to a number.
    TextRound,
}

impl Rule {
    fn describe(self) -> &'static str {
        match self {
            Self::Round => "(a) rounds with `round` or `round_ties_even`",
            Self::ScaledCut => {
                "(b) cuts with `floor`, `ceil` or `trunc` a value scaled up by a power of ten"
            }
            Self::Remainder => "(b2) cuts decimals with a remainder by a power of ten below 1",
            Self::TextRound => "(c) rounds through text: a format precision parsed back",
        }
    }
}

/// One offending site: the 1-based line and column of its name token, and the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Site {
    /// 1-based line (lines split on `\n`).
    pub line: usize,
    /// 0-based column of the site's name token.
    pub column: usize,
    /// Which pattern it matches.
    pub rule: Rule,
}

/// Why a source could not be fully checked (it then fails the check, P3 fail closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unchecked {
    /// Over the narration check's size limit.
    TooLarge,
    /// Over its nesting limits, or not parseable as a Rust file.
    Unparsable,
    /// The scan spent [`WORK_BUDGET`].
    OverBudget,
}

impl Unchecked {
    fn describe(self) -> &'static str {
        match self {
            Self::TooLarge => "the file is over the size limit",
            Self::Unparsable => "the file does not parse or nests too deeply",
            Self::OverBudget => {
                "checking the file needs more work than the limit allows (deeply nested macro \
                 tokens or long chains of cuts)"
            }
        }
    }
}

/// What the check found in a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// Every site of P3's patterns, ordered by position, each once (empty: it passes).
    Sites(Vec<Site>),
    /// The source could not be fully checked, so it fails.
    Unchecked(Unchecked),
}

/// What [`check`] found in `source`, before it is worded for B.
///
/// **Blocks**: parsing runs on a scoped thread with a large stack that this call joins; from
/// async code call it through `spawn_blocking` (D25).
///
/// # Errors
/// [`PrecisionError`] when the check could not run.
pub fn sites(source: &str, config: &BuilderConfig) -> Result<Found, PrecisionError> {
    if source.len() > config.max_narration_source_bytes {
        return Ok(Found::Unchecked(Unchecked::TooLarge));
    }
    let depth = config.max_narration_source_depth;
    // The narration check's thread: the two checks share its stack and limits.
    match on_parse_thread(ParseThread::NarrationCheck, || {
        find(source, depth, WORK_BUDGET)
    }) {
        Ok(found) => Ok(found),
        Err(ParseThreadError::Spawn(e)) => Err(PrecisionError::Spawn(e)),
        Err(ParseThreadError::Panicked) => Err(PrecisionError::Internal),
    }
}

/// What is wrong with the precision of `source`, for B (empty: it passes): one message per
/// site, at most [`MAX_LISTED_SITES`], then one message counting the rest. Each names the
/// line, the rule and the site's source line (Debug-quoted, cut to 80 characters). A source
/// that could not be fully checked gets one message saying why.
///
/// **Blocks** as [`sites`] does.
///
/// # Errors
/// [`PrecisionError`] when the check could not run.
pub fn check(source: &str, config: &BuilderConfig) -> Result<Vec<String>, PrecisionError> {
    let found = match sites(source, config)? {
        Found::Sites(found) => found,
        Found::Unchecked(why) => {
            return Ok(vec![format!(
                "the file could not be fully checked for rounding, so it is refused: {}",
                why.describe()
            )]);
        }
    };
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let lines: Vec<&str> = source.split('\n').collect();
    let mut problems: Vec<String> = found
        .iter()
        .take(MAX_LISTED_SITES)
        .map(|s| {
            let line = lines.get(s.line.saturating_sub(1)).copied().unwrap_or("");
            let text = crate::validate::quote(&excerpt(line, s.column));
            let rule = s.rule.describe();
            format!(
                "line {}: {rule}: {text}; keep full precision (only the root may round its final \
                 answer, when the question asks for a precision)",
                s.line
            )
        })
        .collect();
    if let Some(rest) = found.len().checked_sub(MAX_LISTED_SITES).filter(|&n| n > 0) {
        problems.push(format!("… and {rest} more rounding sites"));
    }
    Ok(problems)
}

/// The part of `line` that shows the site at character `column`: the trimmed line when it fits
/// the quote's cut, else from up to [`EXCERPT_LEAD`] characters before the site.
fn excerpt(line: &str, column: usize) -> String {
    let leading = line.chars().take_while(|c| c.is_whitespace()).count();
    let trimmed = line.trim();
    if trimmed.chars().count() <= QUOTE_CUT {
        return trimmed.to_owned();
    }
    let start = column.saturating_sub(leading).saturating_sub(EXCERPT_LEAD);
    trimmed.chars().skip(start).collect()
}

/// The cut `validate::quote` applies, in characters.
const QUOTE_CUT: usize = 80;

/// Characters kept before a site when its line is too long to quote whole.
const EXCERPT_LEAD: usize = 24;

/// Whether the problem template states a precision (P4 i, D73): case-insensitive, on words of
/// letters (digits and punctuation split words, so `2dp` holds the word `dp`): `round`,
/// `rounded` or `rounding` not followed by the word `trip` or `trips` (`round trip`,
/// `round-trips`), `nearest`, `closest`, `decimal`, `decimals`, `places`, `dp`, `cent`,
/// `cents`, `penny`, `pennies`, `tenth(s)`, `hundredth(s)`, `thousandth(s)`, `whole number(s)`,
/// `significant figure(s)` or `significant digit(s)`, or the abbreviation `d.p` ([`states_dp`]).
///
/// The list is wide on purpose (round-2 amendment, security r2-m1): the rule both exempts the
/// root from the check and tells J the question asks a precision, which turns J's one-way
/// exception off for the root's answer. Over-matching is safe on both counts; a missed phrasing
/// leaves only J's own reading of the transcript between an unrounded root answer and a pass.
pub fn states_precision(template: &str) -> bool {
    let lower = template.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    words.iter().enumerate().any(|(i, word)| {
        let next = words.get(i + 1).copied();
        match *word {
            "round" | "rounded" | "rounding" => !matches!(next, Some("trip" | "trips")),
            "nearest" | "closest" | "decimal" | "decimals" | "places" | "dp" | "cent" | "cents"
            | "penny" | "pennies" | "tenth" | "tenths" | "hundredth" | "hundredths"
            | "thousandth" | "thousandths" => true,
            "whole" => matches!(next, Some("number" | "numbers")),
            "significant" => matches!(next, Some("figure" | "figures" | "digit" | "digits")),
            _ => false,
        }
    }) || states_dp(&lower)
}

/// Whether `lower` holds the abbreviation `d.p` (with or without a final dot) with a word
/// boundary on both sides: no letter before it (Codex r2a 2: `d * p` is a product, `and.p` is
/// not it), and after it, past one optional dot, no letter or digit (Codex r2 M6: `d.p.m.` is
/// a unit).
fn states_dp(lower: &str) -> bool {
    lower.match_indices("d.p").any(|(at, m)| {
        let before = lower[..at].chars().next_back();
        let rest = &lower[at + m.len()..];
        let after = rest.strip_prefix('.').unwrap_or(rest).chars().next();
        !before.is_some_and(char::is_alphabetic) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Whether the root is exempt from the check (P4, D73): the template states a precision
/// ([`states_precision`]) or Phase 3's answer contract has kind `integer`. Helpers are never
/// exempt; the caller asks only for the root.
pub fn root_exempt(template: &str, answer: &Contract) -> bool {
    answer.kind == Kind::Integer || states_precision(template)
}

/// What the check finds in `source` with `budget` units of work.
fn find(source: &str, depth: usize, budget: u64) -> Found {
    let Ok(tokens) = TokenStream::from_str(source) else {
        return Found::Unchecked(Unchecked::Unparsable);
    };
    if check_nesting(&tokens, depth, MAX_RUN_CEILING).is_err() {
        return Found::Unchecked(Unchecked::Unparsable);
    }
    let Ok(file) = syn::parse2::<syn::File>(tokens) else {
        return Found::Unchecked(Unchecked::Unparsable);
    };
    let mut finder = Finder {
        sites: BTreeSet::new(),
        work: Work::new(budget),
    };
    finder.visit_file(&file);
    if finder.work.out {
        return Found::Unchecked(Unchecked::OverBudget);
    }
    Found::Sites(finder.sites.into_iter().collect())
}

/// The scan's remaining work ([`WORK_BUDGET`]); once spent, every walk stops at once.
struct Work {
    left: u64,
    out: bool,
}

impl Work {
    fn new(budget: u64) -> Self {
        Self {
            left: budget,
            out: false,
        }
    }

    /// Spends `n` (at least 1) units; false, and nothing left for good, when fewer are left.
    fn spend(&mut self, n: u64) -> bool {
        if let Some(left) = self.left.checked_sub(n) {
            self.left = left;
            true
        } else {
            self.left = 0;
            self.out = true;
            false
        }
    }

    /// Spends one unit per token of `tokens`, groups included; false once spent.
    fn spend_tokens(&mut self, tokens: &TokenStream) -> bool {
        tokens.clone().into_iter().all(|t| {
            self.spend(1)
                && match &t {
                    TokenTree::Group(g) => self.spend_tokens(&g.stream()),
                    _ => true,
                }
        })
    }
}

/// `name` without a raw prefix (`r#round` is `round`).
fn plain(name: &Ident) -> Ident {
    name.unraw()
}

fn named(name: &Ident, names: &[&str]) -> bool {
    let name = plain(name);
    names.iter().any(|n| name == n)
}

fn is_round(name: &Ident) -> bool {
    named(name, &["round", "round_ties_even"])
}

fn is_cut(name: &Ident) -> bool {
    named(name, &["floor", "ceil", "trunc"])
}

fn is_euclid(name: &Ident) -> bool {
    named(name, &["rem_euclid", "div_euclid"])
}

/// A macro's tokens as expressions: all of them comma-separated, else each top-level piece
/// that parses alone. `Err` holds the pieces that do not parse. Every parse attempt spends one
/// unit per token parsed.
fn macro_exprs(tokens: &TokenStream, work: &mut Work) -> (Vec<Expr>, Vec<Vec<TokenTree>>) {
    if !work.spend_tokens(tokens) {
        return (Vec::new(), Vec::new());
    }
    let parser = Punctuated::<Expr, Token![,]>::parse_terminated;
    if let Ok(exprs) = parser.parse2(tokens.clone()) {
        return (exprs.into_iter().collect(), Vec::new());
    }
    let (mut exprs, mut raw) = (Vec::new(), Vec::new());
    for piece in pieces(tokens.clone()) {
        let stream: TokenStream = piece.iter().cloned().collect();
        if !work.spend_tokens(&stream) {
            break;
        }
        match syn::parse2::<Expr>(stream) {
            Ok(e) => exprs.push(e),
            Err(_) => raw.push(piece),
        }
    }
    (exprs, raw)
}

/// Collects the sites of everything it visits, macro tokens included.
struct Finder {
    sites: BTreeSet<Site>,
    work: Work,
}

impl Finder {
    fn push_at(&mut self, span: Span, rule: Rule) {
        let start = span.start();
        self.sites.insert(Site {
            line: start.line,
            column: start.column,
            rule,
        });
    }

    fn push(&mut self, name: &Ident, rule: Rule) {
        self.push_at(name.span(), rule);
    }

    /// A macro's tokens: as expressions, else piece by piece, else token by token.
    fn scan(&mut self, tokens: &TokenStream) {
        let (exprs, raw) = macro_exprs(tokens, &mut self.work);
        for e in &exprs {
            self.visit_expr(e);
        }
        for piece in &raw {
            self.scan_raw(piece);
        }
    }

    /// Tokens that parse as nothing: (a) a `round` name after `.` or `::` or before `(..)`;
    /// (b) a `floor`/`ceil`/`trunc` likewise in a piece that scales up by a power of ten
    /// anywhere (coarser than the parsed form: it may refuse an unscaled cut beside a scale,
    /// never the other way); (b2) a `%` or `%=` by a power of ten below 1, or a
    /// `rem_euclid`/`div_euclid` after `.` (first argument) or `::` (second) whose divisor is
    /// one, parentheses peeled. Groups are macro tokens again.
    fn scan_raw(&mut self, piece: &[TokenTree]) {
        let scaled = raw_scaled(piece, &mut self.work);
        for (i, token) in piece.iter().enumerate() {
            if !self.work.spend(1) {
                return;
            }
            let before = i.checked_sub(1).and_then(|j| piece.get(j));
            let after_dot = is_punct(before, &['.']);
            let after_path = is_punct(before, &[':']);
            let call = match piece.get(i + 1) {
                Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis => Some(g),
                _ => None,
            };
            match token {
                TokenTree::Ident(id)
                    if is_round(id) && (after_dot || after_path || call.is_some()) =>
                {
                    self.push(id, Rule::Round);
                }
                TokenTree::Ident(id)
                    if is_cut(id) && (after_dot || after_path || call.is_some()) && scaled =>
                {
                    self.push(id, Rule::ScaledCut);
                }
                TokenTree::Ident(id)
                    if is_euclid(id)
                        && (after_dot || after_path)
                        && call.is_some_and(|g| {
                            // The divisor: a method's first argument, a path call's second,
                            // and only when it is the whole argument (Codex r2a 5).
                            let args = pieces_at_commas(g.stream());
                            args.get(usize::from(after_path)).is_some_and(|arg| {
                                raw_operand(arg) == Some((Ordering::Less, arg.len()))
                            })
                        }) =>
                {
                    self.push(id, Rule::Remainder);
                }
                TokenTree::Punct(p) if p.as_char() == '%' => {
                    // `% 0.01`, `% -0.01`, `% (0.01)` or `%= 0.01`.
                    let skip = usize::from(is_punct(piece.get(i + 1), &['=']));
                    let rest = piece.get(i + 1 + skip..).unwrap_or_default();
                    if raw_operand(rest).map(|(o, _)| o) == Some(Ordering::Less) {
                        self.push_at(p.span(), Rule::Remainder);
                    }
                }
                TokenTree::Group(g) => self.scan(&g.stream()),
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Finder {
    fn visit_expr(&mut self, e: &'ast Expr) {
        if !self.work.out {
            visit::visit_expr(self, e);
        }
    }

    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        if is_round(&m.method) {
            self.push(&m.method, Rule::Round);
        } else if is_cut(&m.method)
            && (scaled(&m.receiver, &mut self.work)
                || m.args.iter().any(|a| scaled(a, &mut self.work)))
        {
            self.push(&m.method, Rule::ScaledCut);
        } else if is_euclid(&m.method) && m.args.first().is_some_and(|a| scales(a, Ordering::Less))
        {
            self.push(&m.method, Rule::Remainder);
        } else if plain(&m.method) == "parse" && formats_with_precision(&m.receiver, &mut self.work)
        {
            self.push(&m.method, Rule::TextRound);
        }
        visit::visit_expr_method_call(self, m);
    }

    /// A call by a one-segment path (`round(x)`), or a cut, Euclidean step or parse by any
    /// path (`f64::floor(..)`, `f64::rem_euclid(x, 0.01)`, `str::parse(..)`, `f64::from_str(..)`).
    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if let Expr::Path(p) = &*c.func
            && let Some(last) = p.path.segments.last()
        {
            let name = &last.ident;
            let single = p.path.segments.len() == 1 && p.qself.is_none();
            if single && is_round(name) {
                self.push(name, Rule::Round);
            } else if is_cut(name) && c.args.iter().any(|a| scaled(a, &mut self.work)) {
                self.push(name, Rule::ScaledCut);
            } else if is_euclid(name)
                && c.args
                    .iter()
                    .nth(1)
                    .is_some_and(|a| scales(a, Ordering::Less))
            {
                self.push(name, Rule::Remainder);
            } else if named(name, &["parse", "from_str"])
                && c.args
                    .iter()
                    .any(|a| formats_with_precision(a, &mut self.work))
            {
                self.push(name, Rule::TextRound);
            }
        }
        visit::visit_expr_call(self, c);
    }

    /// `x % 0.01` and `x %= 0.01` (b2).
    fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
        let rem = match &b.op {
            BinOp::Rem(t) => Some(t.spans[0]),
            BinOp::RemAssign(t) => Some(t.spans[0]),
            _ => None,
        };
        if let Some(span) = rem
            && scales(&b.right, Ordering::Less)
        {
            self.push_at(span, Rule::Remainder);
        }
        visit::visit_expr_binary(self, b);
    }

    /// A path of two or more segments (or a qualified one) ending in `round`, as a callee or a
    /// value. A one-segment `round` may be a variable; as a callee it is caught above.
    fn visit_expr_path(&mut self, e: &'ast syn::ExprPath) {
        if (e.path.segments.len() > 1 || e.qself.is_some())
            && let Some(last) = e.path.segments.last()
            && is_round(&last.ident)
        {
            self.push(&last.ident, Rule::Round);
        }
        visit::visit_expr_path(self, e);
    }

    /// A function or method the file defines as `round` or `round_ties_even` (a), so a local
    /// `fn round` passed as a value (`.map(round)`) is caught at its definition.
    fn visit_signature(&mut self, s: &'ast syn::Signature) {
        if is_round(&s.ident) {
            self.push(&s.ident, Rule::Round);
        }
        visit::visit_signature(self, s);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.scan(&mac.tokens);
        visit::visit_macro(self, mac);
    }
}

/// `tokens` split at their top-level `,`, `;` and lone `:` (not part of `::`).
fn pieces(tokens: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut out = vec![Vec::new()];
    let mut joint_colon = false;
    for token in tokens {
        let mut separator = false;
        let after_joint_colon = std::mem::take(&mut joint_colon);
        if let TokenTree::Punct(p) = &token {
            let c = p.as_char();
            let lone_colon = c == ':' && !after_joint_colon && p.spacing() == Spacing::Alone;
            separator = c == ',' || c == ';' || lone_colon;
            joint_colon = c == ':' && p.spacing() == Spacing::Joint;
        }
        if separator {
            out.push(Vec::new());
        } else if let Some(last) = out.last_mut() {
            last.push(token);
        }
    }
    out
}

/// Whether `expr` contains a scale-up by a power of ten (P3 b): a product with a factor above
/// 1, or a quotient by a divisor below 1. Each node visited (expression, item, statement, type
/// or pattern) spends one unit of `work`.
fn scaled(expr: &Expr, work: &mut Work) -> bool {
    struct Scale<'w> {
        found: bool,
        work: &'w mut Work,
    }
    impl<'ast> Visit<'ast> for Scale<'_> {
        fn visit_expr(&mut self, e: &'ast Expr) {
            if self.go() {
                visit::visit_expr(self, e);
            }
        }

        // Items, statements, types and patterns inside the operand are walked too, so each
        // spends a unit like an expression (Codex r2 M2).
        fn visit_item(&mut self, i: &'ast syn::Item) {
            if self.go() {
                visit::visit_item(self, i);
            }
        }

        fn visit_stmt(&mut self, s: &'ast syn::Stmt) {
            if self.go() {
                visit::visit_stmt(self, s);
            }
        }

        fn visit_type(&mut self, t: &'ast syn::Type) {
            if self.go() {
                visit::visit_type(self, t);
            }
        }

        fn visit_pat(&mut self, p: &'ast syn::Pat) {
            if self.go() {
                visit::visit_pat(self, p);
            }
        }

        fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
            let up = Ordering::Greater;
            self.found |= match b.op {
                BinOp::Mul(_) => scales(&b.left, up) || scales(&b.right, up),
                BinOp::MulAssign(_) => scales(&b.right, up),
                BinOp::Div(_) | BinOp::DivAssign(_) => scales(&b.right, Ordering::Less),
                _ => false,
            };
            visit::visit_expr_binary(self, b);
        }

        /// A macro inside the cut's operand (`vec![x * 100.0][0].floor()`): its expressions,
        /// else its raw tokens.
        fn visit_macro(&mut self, m: &'ast syn::Macro) {
            let (exprs, raw) = macro_exprs(&m.tokens, self.work);
            for e in &exprs {
                self.visit_expr(e);
            }
            for piece in &raw {
                self.found = self.found || raw_scaled(piece, self.work);
            }
        }
    }
    impl Scale<'_> {
        /// Whether to walk on into a node: nothing found yet, and one unit spent for it.
        fn go(&mut self) -> bool {
            !self.found && self.work.spend(1)
        }
    }
    let mut s = Scale { found: false, work };
    s.visit_expr(expr);
    s.found
}

/// `expr` without parentheses, invisible groups, casts and negation.
fn bare(mut expr: &Expr) -> &Expr {
    loop {
        expr = match expr {
            Expr::Paren(p) => &p.expr,
            Expr::Group(g) => &g.expr,
            Expr::Cast(c) => &c.expr,
            Expr::Unary(u) if matches!(u.op, UnOp::Neg(_)) => &u.expr,
            other => return other,
        };
    }
}

/// Whether `expr` is a power of ten above 1 (`Greater`) or below 1 (`Less`) in direction
/// `want`: a literal (`100.0`, `-1e2`; `0.01`), or a `powi`/`powf`/`pow` of a literal 10
/// (method or path call) by its exponent's sign (Codex r2a 1: `10f64.powi(-2)` is below 1;
/// an exponent that is not a literal counts on either side).
fn scales(expr: &Expr, want: Ordering) -> bool {
    pow_of_ten_scales(expr, want).unwrap_or_else(|| {
        matches!(bare(expr), Expr::Lit(l)
            if literal_power(&l.lit).map(|p| p.cmp(&0)) == Some(want) && want.is_ne())
    })
}

/// For a `powi`/`powf`/`pow` of a literal 10 (method or path call): whether its exponent has
/// the sign `want` (a literal exponent) or is not a literal (either side); `None` for anything
/// else.
fn pow_of_ten_scales(expr: &Expr, want: Ordering) -> Option<bool> {
    let ten = |e: &Expr| matches!(bare(e), Expr::Lit(l) if literal_power(&l.lit) == Some(1));
    let pow = |name: &Ident| named(name, &["powi", "powf", "pow"]);
    let exponent = match bare(expr) {
        Expr::MethodCall(m) if pow(&m.method) && ten(&m.receiver) => m.args.first(),
        Expr::Call(c)
            if matches!(&*c.func, Expr::Path(p) if p.path.segments.last().is_some_and(|s| pow(&s.ident)))
                && c.args.first().is_some_and(ten) =>
        {
            c.args.iter().nth(1)
        }
        _ => return None,
    };
    Some(exponent.and_then(sign).is_none_or(|e| e == want))
}

/// The sign of a numeric literal, through parentheses, groups, casts and negation.
fn sign(expr: &Expr) -> Option<Ordering> {
    match expr {
        Expr::Paren(p) => sign(&p.expr),
        Expr::Group(g) => sign(&g.expr),
        Expr::Cast(c) if keeps_sign(c) => sign(&c.expr),
        Expr::Unary(u) if matches!(u.op, UnOp::Neg(_)) => sign(&u.expr).map(Ordering::reverse),
        Expr::Lit(l) => {
            let digits = match &l.lit {
                Lit::Int(i) => i.base10_digits(),
                Lit::Float(f) => f.base10_digits(),
                _ => return None,
            };
            let zero = digits
                .split(['e', 'E'])
                .next()
                .is_some_and(|m| m.chars().all(|c| c == '0' || c == '.'));
            Some(if zero {
                Ordering::Equal
            } else {
                Ordering::Greater
            })
        }
        _ => None,
    }
}

/// Whether cast `c` keeps its operand's sign (Codex r2 M5: `255_u8 as i8` is negative): a cast
/// to a float; to a signed integer of a float literal (saturating) or of an integer literal
/// that fits every signed type (at most 127); or to an unsigned integer of a non-negative
/// literal (an integer at most 255), through parentheses, groups and negation. Any other cast
/// makes the exponent unknown, so it counts on either side.
fn keeps_sign(c: &syn::ExprCast) -> bool {
    let target = match &*c.ty {
        syn::Type::Path(p) if p.qself.is_none() => p.path.get_ident().map(Ident::to_string),
        _ => None,
    };
    let Some(target) = target else {
        return false;
    };
    if matches!(target.as_str(), "f32" | "f64") {
        return true;
    }
    let signed = matches!(
        target.as_str(),
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize"
    );
    let unsigned = matches!(
        target.as_str(),
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
    );
    let (mut operand, mut negated) = (&*c.expr, false);
    loop {
        operand = match operand {
            Expr::Paren(p) => &p.expr,
            Expr::Group(g) => &g.expr,
            Expr::Unary(u) if matches!(u.op, UnOp::Neg(_)) => {
                negated = !negated;
                &u.expr
            }
            // A literal that fits every type of its kind keeps its sign: any float to a signed
            // integer (saturating), an integer up to 127 to a signed one, and a non-negative
            // literal up to 255 to an unsigned one (Codex r3: `2_u8 as u32` is 2).
            Expr::Lit(l) => {
                return match &l.lit {
                    Lit::Float(_) => signed || (unsigned && !negated),
                    Lit::Int(i) => i
                        .base10_parse::<u8>()
                        .is_ok_and(|v| (signed && v <= 127) || (unsigned && !negated)),
                    _ => false,
                };
            }
            _ => return false,
        };
    }
}

/// The power of ten a numeric literal is (`100.0` is 2, `0.01` is -2, `1` is 0), if it is one.
fn literal_power(lit: &Lit) -> Option<i64> {
    let digits = match lit {
        Lit::Int(i) => i.base10_digits(),
        Lit::Float(f) => f.base10_digits(),
        _ => return None,
    };
    let lower = digits.to_ascii_lowercase();
    let (mantissa, exponent) = match lower.split_once('e') {
        Some((m, e)) => (m, e.parse::<i64>().ok()?),
        None => (lower.as_str(), 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut nonzero = int.chars().chain(frac.chars()).enumerate();
    let mut nonzero = nonzero.by_ref().filter(|(_, c)| *c != '0');
    let (index, digit) = nonzero.next()?;
    if digit != '1' || nonzero.next().is_some() {
        return None;
    }
    let place = i64::try_from(int.len()).ok()? - 1 - i64::try_from(index).ok()?;
    place.checked_add(exponent)
}

/// Whether `expr`'s chain (method receivers, parentheses, references, indexing) starts at a
/// `format!`/`write!`/`writeln!` with a precision. Each step spends one unit of `work`.
fn formats_with_precision(mut expr: &Expr, work: &mut Work) -> bool {
    loop {
        if !work.spend(1) {
            return false;
        }
        expr = match expr {
            Expr::MethodCall(m) => &m.receiver,
            Expr::Paren(p) => &p.expr,
            Expr::Group(g) => &g.expr,
            Expr::Reference(r) => &r.expr,
            // A reborrow through a deref (`&*format!(..)`, test review r2 m3).
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => &u.expr,
            Expr::Index(i) => &i.expr,
            Expr::Macro(m) => {
                let formats = m
                    .mac
                    .path
                    .segments
                    .last()
                    .is_some_and(|s| named(&s.ident, &["format", "write", "writeln"]));
                // Finding the format string walks the macro's tokens again for each parse of
                // the chain, so it spends them (Codex r2a 4).
                return formats
                    && work.spend_tokens(&m.mac.tokens)
                    && format_string(&m.mac.tokens).is_some_and(|f| has_precision(&f));
            }
            _ => return false,
        };
    }
}

/// A format macro's format string: the first top-level string literal, or the first
/// `concat!(..)` of literals (resolved), whichever comes first.
fn format_string(tokens: &TokenStream) -> Option<String> {
    let tokens: Vec<TokenTree> = tokens.clone().into_iter().collect();
    tokens.iter().enumerate().find_map(|(i, t)| match t {
        TokenTree::Literal(l) => match Lit::new(l.clone()) {
            Lit::Str(s) => Some(s.value()),
            _ => None,
        },
        TokenTree::Ident(id) => concat_at(&tokens, i, id),
        _ => None,
    })
}

/// The value of `concat!(..)` starting at ident `id` (index `i` of `tokens`), when every
/// argument is a literal or another such `concat!`.
fn concat_at(tokens: &[TokenTree], i: usize, id: &Ident) -> Option<String> {
    if plain(id) != "concat" || !is_punct(tokens.get(i + 1), &['!']) {
        return None;
    }
    let Some(TokenTree::Group(g)) = tokens.get(i + 2) else {
        return None;
    };
    let inner: Vec<TokenTree> = g.stream().into_iter().collect();
    let mut out = String::new();
    let mut j = 0;
    while let Some(t) = inner.get(j) {
        match t {
            TokenTree::Punct(p) if p.as_char() == ',' => {}
            TokenTree::Punct(p) if p.as_char() == '-' => out.push('-'),
            TokenTree::Literal(l) => match Lit::new(l.clone()) {
                Lit::Str(text) => out.push_str(&text.value()),
                Lit::Char(ch) => out.push(ch.value()),
                Lit::Int(int) => out.push_str(int.base10_digits()),
                Lit::Float(float) => out.push_str(float.base10_digits()),
                _ => return None,
            },
            // `true` and `false` are literals to `concat!` (Codex r2a 6).
            TokenTree::Ident(word) if plain(word) == "true" || plain(word) == "false" => {
                out.push_str(&plain(word).to_string());
            }
            TokenTree::Ident(nested) => {
                out.push_str(&concat_at(&inner, j, nested)?);
                j += 2;
            }
            _ => return None,
        }
        j += 1;
    }
    Some(out)
}

/// Whether a format string has a placeholder with a precision (`{:.2}`, `{x:>8.3}`, `{:.*}`,
/// `{:.prec$}`).
fn has_precision(format: &str) -> bool {
    let mut rest = format;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        if let Some(after) = rest.strip_prefix('{') {
            rest = after;
            continue;
        }
        let Some(close) = rest.find('}') else {
            return false;
        };
        let spec = &rest[..close];
        rest = &rest[close + 1..];
        if let Some((_, options)) = spec.split_once(':')
            && let Some((_, precision)) = without_fill_align(options).split_once('.')
            && precision
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '*' || c == '_')
        {
            return true;
        }
    }
    false
}

/// A format spec without its optional `[[fill]align]` prefix, so a `.` fill (`{x:.>8.2}`) is
/// not read as the precision's dot.
fn without_fill_align(options: &str) -> &str {
    let align = |c: char| matches!(c, '<' | '^' | '>');
    let mut chars = options.char_indices();
    match (chars.next(), chars.next()) {
        (Some(_), Some((i, c))) if align(c) => &options[i + c.len_utf8()..],
        (Some((_, c)), _) if align(c) => &options[c.len_utf8()..],
        _ => options,
    }
}

fn is_punct(t: Option<&TokenTree>, c: &[char]) -> bool {
    matches!(t, Some(TokenTree::Punct(p)) if c.contains(&p.as_char()))
}

/// The power of the literal at index `i` of `piece` (see [`scales`]), when it is one.
fn raw_power(piece: &[TokenTree], i: usize) -> Option<Ordering> {
    match piece.get(i) {
        Some(TokenTree::Literal(l)) => literal_power(&Lit::new(l.clone()))
            .map(|p| p.cmp(&0))
            .filter(|o| o.is_ne()),
        _ => None,
    }
}

/// The power of the operand that starts `tokens` and the tokens it takes: a power-of-ten
/// literal, after an optional `-`, or a parenthesis group holding only such an operand
/// (`(0.01)`, `((-0.01))`; Codex r2a 5).
fn raw_operand(tokens: &[TokenTree]) -> Option<(Ordering, usize)> {
    let neg = usize::from(is_punct(tokens.first(), &['-']));
    let power = match tokens.get(neg)? {
        TokenTree::Literal(_) => raw_power(tokens, neg)?,
        TokenTree::Group(g) if g.delimiter() == Delimiter::Parenthesis => {
            let inner: Vec<TokenTree> = g.stream().into_iter().collect();
            match raw_operand(&inner) {
                Some((power, taken)) if taken == inner.len() => power,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some((power, neg + 1))
}

/// `stream` split at its top-level commas.
fn pieces_at_commas(stream: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut out = vec![Vec::new()];
    for token in stream {
        if is_punct(Some(&token), &[',']) {
            out.push(Vec::new());
        } else if let Some(last) = out.last_mut() {
            last.push(token);
        }
    }
    out
}

/// Whether `piece` (raw tokens, groups included) scales up by a power of ten: a power above 1
/// after a `*` or `*=` or before a `*`, one below 1 after a `/` or `/=` (a `-` before the
/// literal allowed), or a `powi`/`powf`/`pow` of a literal 10 anywhere (coarse: in raw tokens
/// it is not known which side it is on). Each token spends one unit of `work`.
fn raw_scaled(piece: &[TokenTree], work: &mut Work) -> bool {
    let at = |i: usize, back: usize| i.checked_sub(back).and_then(|j| piece.get(j));
    for (i, token) in piece.iter().enumerate() {
        if !work.spend(1) {
            return false;
        }
        let found = match token {
            TokenTree::Literal(_) => {
                let neg = usize::from(is_punct(at(i, 1), &['-']));
                let op = |c: char| {
                    is_punct(at(i, 1 + neg), &[c])
                        || (is_punct(at(i, 1 + neg), &['=']) && is_punct(at(i, 2 + neg), &[c]))
                };
                match raw_power(piece, i) {
                    Some(Ordering::Greater) => op('*') || is_punct(piece.get(i + 1), &['*']),
                    Some(Ordering::Less) => op('/'),
                    _ => false,
                }
            }
            TokenTree::Ident(id) if named(id, &["powi", "powf", "pow"]) => {
                let receiver_ten = is_punct(at(i, 1), &['.'])
                    && matches!(at(i, 2), Some(TokenTree::Literal(l))
                        if literal_power(&Lit::new(l.clone())) == Some(1));
                let argument_ten = matches!(piece.get(i + 1), Some(TokenTree::Group(g))
                    if g.delimiter() == Delimiter::Parenthesis
                        && matches!(g.stream().into_iter().next(), Some(TokenTree::Literal(l))
                            if literal_power(&Lit::new(l.clone())) == Some(1)));
                receiver_ten || argument_ten
            }
            TokenTree::Group(g) => raw_scaled(&g.stream().into_iter().collect::<Vec<_>>(), work),
            _ => false,
        };
        if found {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;

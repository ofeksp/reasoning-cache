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
//!   again).
//! - **(a)** any reference to a method or function named `round` or `round_ties_even`: a method
//!   call, a call by a path ending in that name (`f64::round(x)`, `round(x)`), or a path of two
//!   or more segments ending in it used as a value (`.map(f64::round)`).
//! - **(b)** a `floor`, `ceil` or `trunc` call (method or path) whose receiver or an argument
//!   contains, anywhere inside it, a multiplication or division (`*`, `/`, `*=`, `/=`) by a
//!   power of ten: a literal power of ten other than 1 (`10.0`, `100`, `1e2`, `0.01`) or a
//!   `powi`/`powf` of a literal 10. The scale-and-cut form of rounding to decimals.
//! - **(c)** a `.parse` whose receiver chain (method calls, parentheses, references) starts at a
//!   `format!`, `write!` or `writeln!` whose format string has a precision (`{:.2}`, `{x:.3}`,
//!   `{:.*}`): rounding through text.
//!
//! Not flagged: `floor`, `ceil` and `trunc` of anything else, integer division, casts, and a
//! precision format that is only displayed. Known misses (D73; left to the Phase 5 prompt and to
//! M6): a scaled value bound to a variable and cut later, `as` casts, text parsed in another
//! statement, a power of ten held in a named constant.
//!
//! The root is exempt exactly when [`root_exempt`] holds (P4); the caller decides. The source
//! shares the narration check's input limits (size cap, nesting depth, the parse thread): a
//! source those limits refuse, or that does not parse, has no precision problems here, since
//! the narration check already reports it.

use std::collections::BTreeSet;
use std::str::FromStr;

use arc_host::parse_limits::{
    MAX_RUN_CEILING, ParseThread, ParseThreadError, check_nesting, on_parse_thread,
};
use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use syn::ext::IdentExt as _;
use syn::parse::Parser as _;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{BinOp, Expr, Ident, Lit, Token};

use crate::BuilderConfig;
use crate::artifacts::{Contract, Kind};

/// Sites listed one by one in the feedback; the rest are counted in one more entry (P3).
pub const MAX_LISTED_SITES: usize = 8;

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
    /// (b) `floor`, `ceil` or `trunc` of a value scaled by a power of ten.
    ScaledCut,
    /// (c) a precision format parsed back to a number.
    TextRound,
}

impl Rule {
    fn describe(self) -> &'static str {
        match self {
            Self::Round => "(a) rounds with `round` or `round_ties_even`",
            Self::ScaledCut => {
                "(b) cuts with `floor`, `ceil` or `trunc` a value scaled by a power of ten"
            }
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

/// Every site of P3's patterns in `source`, ordered by position, each once. Empty when the
/// source is over the narration check's size or nesting limits or does not parse (that check
/// reports those).
///
/// **Blocks**: parsing runs on a scoped thread with a large stack that this call joins; from
/// async code call it through `spawn_blocking` (D25).
///
/// # Errors
/// [`PrecisionError`] when the check could not run.
pub fn sites(source: &str, config: &BuilderConfig) -> Result<Vec<Site>, PrecisionError> {
    if source.len() > config.max_narration_source_bytes {
        return Ok(Vec::new());
    }
    let depth = config.max_narration_source_depth;
    // The narration check's thread: the two checks share its stack and limits.
    match on_parse_thread(ParseThread::NarrationCheck, || find(source, depth)) {
        Ok(found) => Ok(found.into_iter().collect()),
        Err(ParseThreadError::Spawn(e)) => Err(PrecisionError::Spawn(e)),
        Err(ParseThreadError::Panicked) => Err(PrecisionError::Internal),
    }
}

/// What is wrong with the precision of `source`, for B (empty: it passes): one message per
/// site, at most [`MAX_LISTED_SITES`], then one message counting the rest. Each names the
/// line, the rule and the site's source line (Debug-quoted, cut to 80 characters).
///
/// **Blocks** as [`sites`] does.
///
/// # Errors
/// [`PrecisionError`] when the check could not run.
pub fn check(source: &str, config: &BuilderConfig) -> Result<Vec<String>, PrecisionError> {
    let found = sites(source, config)?;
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
/// letters: `round`, `rounded` or `rounding` not followed by the word `trip` (`round trip`,
/// `round-trip`), `nearest`, `decimal place(s)`, `significant figure(s)` or
/// `significant digit(s)`.
pub fn states_precision(template: &str) -> bool {
    let lower = template.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    words.iter().enumerate().any(|(i, word)| {
        let next = words.get(i + 1).copied();
        match *word {
            "round" | "rounded" | "rounding" => next != Some("trip"),
            "nearest" => true,
            "decimal" => matches!(next, Some("place" | "places")),
            "significant" => matches!(next, Some("figure" | "figures" | "digit" | "digits")),
            _ => false,
        }
    })
}

/// Whether the root is exempt from the check (P4, D73): the template states a precision
/// ([`states_precision`]) or Phase 3's answer contract has kind `integer`. Helpers are never
/// exempt; the caller asks only for the root.
pub fn root_exempt(template: &str, answer: &Contract) -> bool {
    answer.kind == Kind::Integer || states_precision(template)
}

/// The sites, or none when the source is refused by the limits or does not parse.
fn find(source: &str, depth: usize) -> BTreeSet<Site> {
    let Ok(tokens) = TokenStream::from_str(source) else {
        return BTreeSet::new();
    };
    if check_nesting(&tokens, depth, MAX_RUN_CEILING).is_err() {
        return BTreeSet::new();
    }
    let Ok(file) = syn::parse2::<syn::File>(tokens) else {
        return BTreeSet::new();
    };
    let mut finder = Finder::default();
    finder.visit_file(&file);
    finder.sites
}

/// `name` without a raw prefix (`r#round` is `round`).
fn plain(name: &Ident) -> Ident {
    name.unraw()
}

fn is_round(name: &Ident) -> bool {
    let name = plain(name);
    name == "round" || name == "round_ties_even"
}

fn is_cut(name: &Ident) -> bool {
    let name = plain(name);
    name == "floor" || name == "ceil" || name == "trunc"
}

/// Collects the sites of everything it visits, macro tokens included.
#[derive(Default)]
struct Finder {
    sites: BTreeSet<Site>,
}

impl Finder {
    fn push(&mut self, name: &Ident, rule: Rule) {
        let start = name.span().start();
        self.sites.insert(Site {
            line: start.line,
            column: start.column,
            rule,
        });
    }

    /// A macro's tokens: as expressions, else piece by piece, else token by token.
    fn scan(&mut self, tokens: TokenStream) {
        let parser = Punctuated::<Expr, Token![,]>::parse_terminated;
        if let Ok(exprs) = parser.parse2(tokens.clone()) {
            exprs.iter().for_each(|e| self.visit_expr(e));
            return;
        }
        for piece in pieces(tokens) {
            let stream: TokenStream = piece.iter().cloned().collect();
            match syn::parse2::<Expr>(stream) {
                Ok(e) => self.visit_expr(&e),
                Err(_) => self.scan_raw(&piece),
            }
        }
    }

    /// Tokens that parse as nothing: (a) a `round` name after `.` or `::` or before `(..)`,
    /// (b) a `floor`/`ceil`/`trunc` after `.` or `::` in a piece that scales by a power of ten
    /// anywhere (coarser than the parsed form: it may refuse an unscaled cut beside a scale,
    /// never the other way); groups
    /// are macro tokens again.
    fn scan_raw(&mut self, piece: &[TokenTree]) {
        let scaled = raw_scaled(piece);
        for (i, token) in piece.iter().enumerate() {
            let before = i.checked_sub(1).and_then(|j| piece.get(j));
            let after_dot = matches!(before, Some(TokenTree::Punct(p)) if p.as_char() == '.');
            let after_path = matches!(before, Some(TokenTree::Punct(p)) if p.as_char() == ':');
            let before_call = matches!(piece.get(i + 1),
                Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis);
            match token {
                TokenTree::Ident(id)
                    if is_round(id) && (after_dot || after_path || before_call) =>
                {
                    self.push(id, Rule::Round);
                }
                TokenTree::Ident(id) if is_cut(id) && (after_dot || after_path) && scaled => {
                    self.push(id, Rule::ScaledCut);
                }
                TokenTree::Group(g) => self.scan(g.stream()),
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Finder {
    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        if is_round(&m.method) {
            self.push(&m.method, Rule::Round);
        } else if is_cut(&m.method) && (scaled(&m.receiver) || m.args.iter().any(scaled)) {
            self.push(&m.method, Rule::ScaledCut);
        } else if plain(&m.method) == "parse" && formats_with_precision(&m.receiver) {
            self.push(&m.method, Rule::TextRound);
        }
        visit::visit_expr_method_call(self, m);
    }

    /// A call by a one-segment path (`round(x)`, `floor(x * 100.0)`), or a cut by any path.
    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if let Expr::Path(p) = &*c.func
            && let Some(last) = p.path.segments.last()
        {
            let single = p.path.segments.len() == 1 && p.qself.is_none();
            if single && is_round(&last.ident) {
                self.push(&last.ident, Rule::Round);
            } else if is_cut(&last.ident) && c.args.iter().any(scaled) {
                self.push(&last.ident, Rule::ScaledCut);
            }
        }
        visit::visit_expr_call(self, c);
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

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.scan(mac.tokens.clone());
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

/// Whether `expr` contains a multiplication or division by a power of ten (P3 b).
fn scaled(expr: &Expr) -> bool {
    struct Scale(bool);
    impl<'ast> Visit<'ast> for Scale {
        fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
            // A product scales by either factor; a quotient only by its divisor (`100.0 / price`
            // is a count, not a scale).
            self.0 |= match b.op {
                BinOp::Mul(_) | BinOp::MulAssign(_) => {
                    power_of_ten(&b.left) || power_of_ten(&b.right)
                }
                BinOp::Div(_) | BinOp::DivAssign(_) => power_of_ten(&b.right),
                _ => false,
            };
            visit::visit_expr_binary(self, b);
        }

        /// A macro inside the cut's operand (`vec![x * 100.0][0].floor()`): its raw tokens.
        fn visit_macro(&mut self, m: &'ast syn::Macro) {
            self.0 |= raw_scaled(&m.tokens.clone().into_iter().collect::<Vec<_>>());
        }
    }
    let mut s = Scale(false);
    s.visit_expr(expr);
    s.0
}

/// `expr` without parentheses, invisible groups and casts.
fn bare(mut expr: &Expr) -> &Expr {
    loop {
        expr = match expr {
            Expr::Paren(p) => &p.expr,
            Expr::Group(g) => &g.expr,
            Expr::Cast(c) => &c.expr,
            other => return other,
        };
    }
}

/// A literal power of ten other than 1, or `powi`/`powf` of a literal 10 (method or path call).
fn power_of_ten(expr: &Expr) -> bool {
    let ten = |e: &Expr| matches!(bare(e), Expr::Lit(l) if literal_power(&l.lit) == Some(1));
    match bare(expr) {
        Expr::Lit(l) => literal_power(&l.lit).is_some_and(|p| p != 0),
        Expr::MethodCall(m) => {
            let name = plain(&m.method);
            (name == "powi" || name == "powf") && ten(&m.receiver)
        }
        Expr::Call(c) => {
            matches!(&*c.func, Expr::Path(p) if p.path.segments.last()
                .is_some_and(|s| { let n = plain(&s.ident); n == "powi" || n == "powf" }))
                && c.args.first().is_some_and(ten)
        }
        _ => false,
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

/// Whether `expr`'s method chain starts at a `format!`/`write!`/`writeln!` with a precision.
fn formats_with_precision(mut expr: &Expr) -> bool {
    loop {
        expr = match expr {
            Expr::MethodCall(m) => &m.receiver,
            Expr::Paren(p) => &p.expr,
            Expr::Group(g) => &g.expr,
            Expr::Reference(r) => &r.expr,
            Expr::Macro(m) => {
                let named = m.mac.path.segments.last().is_some_and(|s| {
                    let n = plain(&s.ident);
                    n == "format" || n == "write" || n == "writeln"
                });
                return named && first_string(&m.mac.tokens).is_some_and(|f| has_precision(&f));
            }
            _ => return false,
        };
    }
}

/// The first string literal among `tokens`' top-level tokens.
fn first_string(tokens: &TokenStream) -> Option<String> {
    tokens.clone().into_iter().find_map(|t| match t {
        TokenTree::Literal(l) => match Lit::new(l) {
            Lit::Str(s) => Some(s.value()),
            _ => None,
        },
        _ => None,
    })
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

/// Whether `piece` (raw tokens, groups included) scales by a literal power of ten: such a
/// literal after a `*`, `/`, `*=` or `/=`, or before a `*` (a dividend is not a scale).
fn raw_scaled(piece: &[TokenTree]) -> bool {
    let punct = |t: Option<&TokenTree>, c: &[char]| matches!(t, Some(TokenTree::Punct(p)) if c.contains(&p.as_char()));
    let at = |i: usize, back: usize| i.checked_sub(back).and_then(|j| piece.get(j));
    piece.iter().enumerate().any(|(i, token)| match token {
        TokenTree::Literal(l) => {
            let power = literal_power(&Lit::new(l.clone())).is_some_and(|p| p != 0);
            let after_op = punct(at(i, 1), &['*', '/'])
                || (punct(at(i, 1), &['=']) && punct(at(i, 2), &['*', '/']));
            power && (after_op || punct(piece.get(i + 1), &['*']))
        }
        TokenTree::Group(g) => raw_scaled(&g.stream().into_iter().collect::<Vec<_>>()),
        _ => false,
    })
}

#[cfg(test)]
mod tests;

//! Host-side validation of B's artifacts (§2.2.1 Phases 1–4, D37). Each function returns
//! every problem found, as messages that name the offending id, slot or description; an
//! empty list means valid. The messages go back to B on a re-ask.
//!
//! Later slices turn these artifacts into code, registry keys and file names, so the
//! strings are restricted here: operation and function ids match `[a-z][a-z0-9_]*` with at
//! most [`MAX_ID_BYTES`] bytes (a valid Rust identifier and file stem); descriptions, input
//! and output descriptions, format examples and valid-range notes are at most
//! [`BuilderConfig::max_text_bytes`] and hold no control character, Unicode format (Cf, e.g. bidi) character or line/paragraph separator
//! character. The isolated input/output and the template are the user's own text and are
//! not restricted this way.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;

use arc_core::Value;

use crate::artifacts::{Decomposition, Isolation, Operation, Parameters, Plan};
use crate::config::BuilderConfig;
use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;

use crate::phases::{MAX_PROBLEMS, more_line};
use crate::{judge, prompts};

pub mod contract;
mod seed;

pub use contract::contracts;

/// Longest operation or function id, in bytes.
pub const MAX_ID_BYTES: usize = 64;

/// Phase 1: input and expected output must be non-blank, and the expected output within the
/// cap J applies to an expected answer as sent (`max_query_bytes`, one rule with J's), since it is
/// the root's Phase 5 reference (D41 d, D57 k).
pub fn isolation(iso: &Isolation, cfg: &BuilderConfig) -> Vec<String> {
    let mut problems = Vec::new();
    if iso.input.trim().is_empty() {
        problems.push("input is empty".to_owned());
    }
    let cap = judge::expected_answer_cap(cfg);
    if iso.expected_output.trim().is_empty() {
        problems.push("expected_output is empty".to_owned());
    } else if let Some(len) = prompts::over_cap(&iso.expected_output, cap) {
        problems.push(format!(
            "expected_output is at least {len} bytes as sent, over the cap of {cap}; give only \
             the final answer"
        ));
    }
    problems
}

/// Phase 2: at least one operation; ids well-formed and unique across the tree;
/// descriptions and inputs well-formed text; nesting at most `max_depth` (top level is depth
/// 1); at most `max_operations` operations in all. Operations below the depth cap are not
/// visited.
pub fn decomposition(d: &Decomposition, cfg: &BuilderConfig) -> Vec<String> {
    if d.operations.is_empty() {
        return vec!["the decomposition has no operations".to_owned()];
    }
    let mut walk = OpWalk {
        cfg,
        seen: BTreeSet::new(),
        count: 0,
        problems: Vec::new(),
    };
    walk.visit(&d.operations, 1);
    if walk.count > cfg.max_operations {
        walk.problems.push(format!(
            "the decomposition has {} operations, more than the cap of {}",
            walk.count, cfg.max_operations
        ));
    }
    walk.problems
}

struct OpWalk<'a> {
    cfg: &'a BuilderConfig,
    seen: BTreeSet<&'a str>,
    count: usize,
    problems: Vec<String>,
}

impl<'a> OpWalk<'a> {
    fn visit(&mut self, ops: &'a [Operation], depth: usize) {
        let cap = self.cfg.max_text_bytes;
        for op in ops {
            self.count += 1;
            let id = quote(&op.id);
            if let Some(p) = id_problem("operation", &op.id) {
                self.problems.push(p);
            } else if !self.seen.insert(&op.id) {
                self.problems.push(format!("duplicate operation id {id}"));
            }
            let what = format!("operation {id}: description");
            self.problems
                .extend(text_problem(what, &op.description, cap));
            for input in &op.inputs {
                let what = format!("operation {id}: input");
                self.problems.extend(text_problem(what, input, cap));
            }
            if depth > self.cfg.max_depth {
                self.problems.push(format!(
                    "operation {id} is nested at depth {depth}, deeper than the cap of {}",
                    self.cfg.max_depth
                ));
            } else {
                self.visit(&op.children, depth + 1);
            }
        }
    }
}

/// Phase 3: at least one and at most `max_function_io` parameters (the root takes every
/// parameter as an input, D39 b; D57 g); the template holds every slot `{{1}}`..`{{n}}` (a
/// slot may repeat), no slot outside `1..=n` and no other `{{` or `}}`; descriptions
/// well-formed and unique; format examples well-formed; valid-range notes may be blank but are
/// otherwise well-formed. A slot is `{{`, digits without a leading zero, `}}`. The template's
/// own problems (stray, malformed, out-of-range and missing slots) are capped (D57 e). It does
/// not apply the whole-problem rule, which needs the isolated input, nor the glued-slot rule
/// (D68 c): [`parameters_for`] does. The loader re-checks saved entries with this function, so
/// a saved cache whose template has a glued slot still loads (it never serves).
pub fn parameters(p: &Parameters, cfg: &BuilderConfig) -> Vec<String> {
    parameters_with(p, cfg, false)
}

/// [`parameters`], plus the glued-slot rule when `glued` is set (D68 c).
fn parameters_with(p: &Parameters, cfg: &BuilderConfig, glued: bool) -> Vec<String> {
    let n = p.parameters.len();
    if n == 0 {
        return vec!["there are no parameters".to_owned()];
    }
    let max = cfg.max_function_io;
    if n > max {
        return vec![format!(
            "there are {n} parameters, more than the cap of {max}: the root function takes \
             every parameter as an input"
        )];
    }
    let cap = cfg.max_text_bytes;
    let mut template = Capped::default();
    let found = template_slots(&p.template, n, glued, &mut template);
    for (k, _) in (1..=n).zip(found).filter(|(_, used)| !used) {
        template.push(|| format!("slot {{{{{k}}}}} is missing from the template"));
    }
    let mut problems = template.finish();
    let mut descriptions = BTreeSet::new();
    for (i, param) in p.parameters.iter().enumerate() {
        let k = i + 1;
        let what = format!("parameter {{{{{k}}}}} description");
        if let Some(problem) = text_problem(what, &param.description, cap) {
            problems.push(problem);
        } else if !descriptions.insert(param.description.as_str()) {
            let desc = quote(&param.description);
            problems.push(format!("duplicate parameter description {desc}"));
        }
        let what = format!("parameter {{{{{k}}}}} format_example");
        problems.extend(text_problem(what, &param.format_example, cap));
        if !param.valid_range.trim().is_empty() {
            let what = format!("parameter {{{{{k}}}}} valid_range");
            problems.extend(text_problem(what, &param.valid_range, cap));
        }
    }
    problems
}

/// Phase 3 for an analysis: [`parameters`], plus §2.2.1 Phase 3's exclusion of the whole
/// problem as a parameter (D57 f): a template with no literal text left once its slots are
/// removed is refused when the isolated `input` (Phase 1) has more than one sentence
/// (a sentence end followed by more text; the heuristic is D57 f's); and the glued-slot rule
/// (D68 c): a well-formed slot directly preceded or followed by a word character (Unicode
/// alphanumeric or `_`) or joined to a digit by one `.` or `,` ([`glued_to_text`]), or
/// following another slot directly or through one `.` or `,` ([`joined_slots`]), is a
/// template problem naming the slot, capped with the others (D57 e). Phase 3, Phases 4 and 5
/// and root validation apply it.
pub fn parameters_for(p: &Parameters, input: &str, cfg: &BuilderConfig) -> Vec<String> {
    parameters_checked(p, input, None, cfg)
}

/// Phase 3 on the seed (D68 d): [`parameters_for`], plus the seed match: the template filled
/// with its own values must give back `query`, the raw query the entry is registered under,
/// every value written exactly as serve renders it. The problem is a template problem, capped
/// like the others (D57 e), checked only once the template has no other problem; its template
/// excerpts are withheld when `secret` flags the template (D68 b). Phase 3 and root
/// validation's input check apply it, both with B's client's scan; Phases 4 and 5 (which run
/// only after Phase 3 accepted the template) and the loader's [`parameters`] do not.
pub fn parameters_seeded(
    p: &Parameters,
    input: &str,
    query: &str,
    cfg: &BuilderConfig,
    secret: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    parameters_checked(p, input, Some((query, secret)), cfg)
}

/// A secret scan over a text (D68 b).
type Scan<'a> = &'a dyn Fn(&str) -> bool;

/// [`parameters_for`], with the seed match when `seeded` gives the query and the scan.
fn parameters_checked(
    p: &Parameters,
    input: &str,
    seeded: Option<(&str, Scan<'_>)>,
    cfg: &BuilderConfig,
) -> Vec<String> {
    let mut problems = parameters_with(p, cfg, true);
    if !literal_text_left(&p.template) && several_sentences(input) {
        problems.push(
            "the template has no text besides its slots, but the input has several sentences: \
             a parameter is a value a similar problem would change, never the whole problem or \
             a whole sentence"
                .to_owned(),
        );
    }
    // Only a template with no other problem is matched: a missing or malformed slot never
    // gives the query back, and one problem at a time keeps the re-ask readable.
    if let Some((query, secret)) = seeded.filter(|_| problems.is_empty()) {
        problems = seed_match(p, query, cfg.max_query_bytes, secret);
    }
    problems
}

/// The seed match alone (D68 d): the mismatch problem of [`parameters_seeded`], if any, capped
/// (D57 e); an empty list means the template, rendered as serve renders it under
/// `max_query_bytes`, gives back `query` (D68 e's comparison). The template's excerpts are
/// withheld when `secret` flags the template (D68 b: a text that may hold a secret is never
/// echoed into a problem or an error).
pub(crate) fn seed_match(
    p: &Parameters,
    query: &str,
    max_query_bytes: usize,
    secret: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut problems = Capped::default();
    let quote_template = !secret(&p.template);
    seed::check(
        &p.template,
        &p.parameters,
        query,
        max_query_bytes,
        quote_template,
        &mut problems,
    );
    problems.finish()
}

/// Whether `scan` flags `text` in any of D68 b's forms: as it stands, as a JSON string (a key
/// written with escapes in plain prose), or, when it holds a backslash, with its backslashes
/// left out (a key with a backslash inside). A JSON encoding failure counts as a hit.
pub(crate) fn flagged_in_any_form(scan: &dyn Fn(&str) -> bool, text: &str) -> bool {
    scan(text)
        || serde_json::to_string(text).map_or(true, |json| scan(&json))
        || (text.contains('\\') && scan(&text.replace('\\', "")))
}

/// A well-formed slot body (D57 e) at the start of the text after a `{{`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotRef {
    /// The slot number `k` of `{{k}}` (1-based).
    pub number: usize,
    /// The bytes the body spans after the `{{`: the digits and the closing `}}`.
    pub len: usize,
}

/// The slot of a well-formed slot body at the start of `after` (the text right after a `{{`):
/// digits without a leading zero, then `}}` (D57 e). The one slot scanner of Phase 3's checks
/// and serve's render (D67 c).
#[must_use]
pub fn slot_number(after: &str) -> Option<SlotRef> {
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    let canonical = digits == 1 || (digits > 1 && !after.starts_with('0'));
    let number = after[..digits].parse().ok().filter(|_| canonical)?;
    (after[digits..].starts_with("}}")).then_some(SlotRef {
        number,
        len: digits + 2,
    })
}

/// Whether `template` keeps a letter or digit (Unicode alphabetic or numeric, so non-Latin
/// text counts) outside its well-formed slots (`{{`, digits without a leading zero, `}}`;
/// D57 f).
fn literal_text_left(template: &str) -> bool {
    let mut rest = template;
    while let Some(at) = rest.find("{{") {
        if rest[..at].chars().any(char::is_alphanumeric) {
            return true;
        }
        let after = &rest[at + 2..];
        rest = slot_number(after).map_or(after, |slot| &after[slot.len..]);
    }
    rest.chars().any(char::is_alphanumeric)
}

/// The full-width sentence ends (U+3002, U+FF01, U+FF1F): no whitespace needed after them.
const WIDE_ENDS: [char; 3] = ['\u{3002}', '\u{FF01}', '\u{FF1F}'];

/// The documented heuristic for "more than one sentence" (D57 f): a sentence end followed by
/// more non-whitespace text. A sentence end is a run of `.`, `!`, `?` and the [`WIDE_ENDS`],
/// with any closing brackets or quotes after it (Unicode close punctuation Pe, final and
/// initial quotes Pf and Pi, since a language may close with either, e.g. German `„…“` or `»…«`,
/// and the ASCII `"` and `'`); an ASCII end needs whitespace after that, a
/// run holding a full-width end does not. So `3.5`, `$2.50`, a trailing `e.g.` and a single
/// question are one sentence; `Mr. Lee buys 3 apples` is two (a false rejection, accepted:
/// it only refuses a slots-only template and costs one re-ask).
pub(crate) fn several_sentences(input: &str) -> bool {
    let is_end = |c: char| matches!(c, '.' | '!' | '?') || WIDE_ENDS.contains(&c);
    let is_closer = |c: char| {
        let category = CodePointMapData::<GeneralCategory>::new().get(c);
        matches!(c, '"' | '\'')
            || matches!(
                category,
                GeneralCategory::ClosePunctuation
                    | GeneralCategory::FinalPunctuation
                    | GeneralCategory::InitialPunctuation
            )
    };
    let mut rest = input;
    while let Some(at) = rest.find(is_end) {
        let from = &rest[at..];
        let ends = from.trim_start_matches(is_end);
        let after = ends.trim_start_matches(is_closer);
        let wide = from[..from.len() - ends.len()].contains(WIDE_ENDS);
        let next = after.trim_start();
        if !next.is_empty() && (wide || next.len() < after.len()) {
            return true;
        }
        rest = after;
    }
    false
}

/// A `valid_range` as it leaves Phase 3 (D57 h): a blank one (empty or whitespace only, which
/// is allowed) is the empty string, so no later request, entry or manifest carries it.
pub fn canonical_range(range: &str) -> &str {
    if range.trim().is_empty() { "" } else { range }
}

/// Phase 3's template problems (D57 e): at most [`MAX_PROBLEMS`] are recorded, then one line
/// counts the rest exactly ([`more_line`], which the re-ask's summary keeps exact); a problem
/// past the cap is counted without being formatted.
#[derive(Default)]
struct Capped {
    kept: Vec<String>,
    more: usize,
}

impl Capped {
    fn push(&mut self, problem: impl FnOnce() -> String) {
        if self.kept.len() < MAX_PROBLEMS {
            self.kept.push(problem());
        } else {
            self.more += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.more > 0 {
            self.kept.push(more_line(self.more));
        }
        self.kept
    }
}

/// The first `{{` or `}}` in `bytes` at or after `from`: its offset, and whether it is `{{`.
fn next_brace(bytes: &[u8], from: usize) -> Option<(usize, bool)> {
    let at = bytes.get(from..)?;
    let i = at.windows(2).position(|w| w == b"{{" || w == b"}}")?;
    Some((from + i, at[i] == b'{'))
}

/// Whether the slot `template[at..end]` is glued to the text around it (D68 c, 09a A3): directly
/// preceded or followed by a word character (Unicode alphanumeric or `_`), or joined to an
/// ASCII digit by a single `.` or `,` (`{{1}}.5`, `0.{{1}}`, `3,{{1}}`). Either way a rendered
/// value would read as part of a longer word or number. Serve's value accounting
/// ([`is_standalone`]) keeps a word character or a `.`-joined digit inside one token, so such
/// a slot never serves; the `,` case is the spec's addition (a thousands separator or a
/// decimal comma). `at` and `end` sit on the ASCII braces.
fn glued_to_text(template: &str, at: usize, end: usize) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let joins = |sep: Option<char>, digit: Option<char>| {
        matches!(sep, Some('.' | ',')) && digit.is_some_and(|c| c.is_ascii_digit())
    };
    let mut before = template[..at].chars().rev();
    let mut after = template[end..].chars();
    let (b1, b2) = (before.next(), before.next());
    let (a1, a2) = (after.next(), after.next());
    word(b1) || word(a1) || joins(b1, b2) || joins(a1, a2)
}

/// Whether the text between a slot ending at `prev_end` and the next starting at `at` is one
/// `.` or `,` (09a A3, `{{1}}.{{2}}`): the two values render as one numeral (`3.25`), which
/// serve's value accounting never reads as two standalone values.
fn joined_slots(template: &str, prev_end: usize, at: usize) -> bool {
    matches!(template.get(prev_end..at), Some("." | ","))
}

/// Which of the slots `1..=n` `template` uses (entry `k - 1` for `{{k}}`, so a repeated slot
/// costs O(1)); malformed, stray and out-of-range ones go to `problems`, stray `}}` once
/// however many there are. One pass, linear in the template
/// (D57 e): each step resumes after the brace pair it handled, and a malformed slot's
/// look-ahead for its own `}}` stops at the next pair, which the next step starts from. With
/// `glued`, a well-formed slot glued to its text ([`glued_to_text`]) or to the slot before it
/// is one problem (D68 c); the neighbour checks look at two characters on each side.
fn template_slots(template: &str, n: usize, glued: bool, problems: &mut Capped) -> Vec<bool> {
    let bytes = template.as_bytes();
    let mut found = vec![false; n];
    let mut stray = false;
    let mut from = 0;
    // Where the last well-formed slot ended, and its number.
    let mut last: Option<(usize, usize)> = None;
    while let Some((at, open)) = next_brace(bytes, from) {
        if !open {
            if !stray {
                stray = true;
                problems.push(|| "the template has a stray \"}}\" outside a slot".to_owned());
            }
            from = at + 2;
            continue;
        }
        let start = at + 2;
        let after = &template[start..];
        if let Some(SlotRef { number: k, len }) = slot_number(after) {
            if let Some(used) = k.checked_sub(1).and_then(|i| found.get_mut(i)) {
                *used = true;
            } else {
                problems.push(|| {
                    format!("the template has slot {{{{{k}}}}}, outside 1..={n} ({n} parameters)")
                });
            }
            let end = start + len;
            if glued {
                match last {
                    Some((prev_end, j))
                        if prev_end == at || joined_slots(template, prev_end, at) =>
                    {
                        problems.push(|| {
                            format!(
                                "slot {{{{{k}}}}} is glued to slot {{{{{j}}}}} before it, \
                                 directly or through one \".\" or \",\": put a space or other \
                                 punctuation between two slots"
                            )
                        });
                    }
                    _ if glued_to_text(template, at, end) => problems.push(|| {
                        format!(
                            "slot {{{{{k}}}}} is glued to a letter, digit or \"_\" next to it, \
                             or to a digit through one \".\" or \",\": put a space between a \
                             slot and a word or number"
                        )
                    }),
                    _ => {}
                }
            }
            last = Some((end, k));
            from = end;
        } else {
            problems.push(|| {
                let shown: String = after.chars().take(12).collect();
                format!(
                    "the template has a malformed slot at \"{{{{{shown}\"; write slots as \
                         {{{{1}}}}..{{{{{n}}}}}"
                )
            });
            // Skip this slot's own `}}`, if it closes before the next `{{`.
            from = match next_brace(bytes, start) {
                Some((close, false)) => close + 2,
                _ => start,
            };
        }
    }
    found
}

/// Phase 4: at least one and at most `max_functions` functions; ids well-formed and unique;
/// descriptions well-formed and unique; input and output descriptions well-formed, at most
/// `max_function_io` of each per function (D39); every
/// callee known and listed once; no call cycle (a self-call is one); the root is a function,
/// called by none, and reaches every function; `order` lists every id exactly once, each
/// callee before its callers, and ends with the root; the root lists exactly one output, the
/// final answer (M5/13 A3, D72 a); no description contains a parameter's
/// concrete value (§2.2.1 Phase 4: the plan must not depend on the specific values).
///
/// Values are checked when scalar. A number matches any numeral in the description with the
/// same value, however it is written (`2.5`, `2.50`, `$2.50`; `1000`, `1,000`, `1000.0`), but
/// not inside a word or a longer number (`2` is not in `12`, `2.5` or `x2`). A string matches
/// as a standalone token, trimmed and ignoring case. Booleans, null, empty strings and
/// collections are not checked.
pub fn plan(plan: &Plan, params: &Parameters, cfg: &BuilderConfig) -> Vec<String> {
    let fns = &plan.functions;
    if fns.is_empty() {
        return vec!["the plan has no functions".to_owned()];
    }
    if fns.len() > cfg.max_functions {
        let (n, cap) = (fns.len(), cfg.max_functions);
        return vec![format!(
            "the plan has {n} functions, more than the cap of {cap}"
        )];
    }
    let cap = cfg.max_text_bytes;
    let mut problems = Vec::new();
    let mut index: BTreeMap<&str, usize> = BTreeMap::new();
    let mut descriptions = BTreeSet::new();
    let mut ids_ok = true;
    for (i, f) in fns.iter().enumerate() {
        let id = quote(&f.id);
        if let Some(p) = id_problem("function", &f.id) {
            problems.push(p);
            ids_ok = false;
        } else if index.insert(&f.id, i).is_some() {
            problems.push(format!("duplicate function id {id}"));
            ids_ok = false;
        }
        let what = format!("function {id}: description");
        if let Some(problem) = text_problem(what, &f.description, cap) {
            problems.push(problem);
        } else if !descriptions.insert(f.description.as_str()) {
            let desc = quote(&f.description);
            problems.push(format!("duplicate function description {desc}"));
        }
        for (kind, list) in [("input", &f.inputs), ("output", &f.outputs)] {
            // Phase 5 turns these into a payload and a written set (D39).
            if list.len() > cfg.max_function_io {
                let (n, cap) = (list.len(), cfg.max_function_io);
                problems.push(format!(
                    "function {id} has {n} {kind}s, more than the cap of {cap}"
                ));
            }
            for s in list {
                let what = format!("function {id}: {kind}");
                problems.extend(text_problem(what, s, cap));
            }
        }
        let mut callees = BTreeSet::new();
        for c in &f.calls {
            if !callees.insert(c.as_str()) {
                let c = quote(c);
                problems.push(format!("function {id} calls {c} more than once"));
            }
        }
        problems.extend(value_problems(&id, &f.description, params));
    }
    if !ids_ok {
        // Ambiguous ids make the graph checks below meaningless.
        return problems;
    }
    let mut edges = vec![Vec::new(); fns.len()];
    for (i, f) in fns.iter().enumerate() {
        for c in &f.calls {
            match index.get(c.as_str()) {
                Some(&j) => edges[i].push(j),
                None => problems.push(format!(
                    "function {} calls unknown function {}",
                    quote(&f.id),
                    quote(c)
                )),
            }
        }
    }
    cycles(plan, &edges, &mut problems);
    let root = quote(&plan.root);
    match index.get(plan.root.as_str()) {
        None => problems.push(format!("the root {root} is not a function of the plan")),
        Some(&r) => {
            problems.extend(root_outputs_problem(&root, fns[r].outputs.len()));
            for (i, callees) in edges.iter().enumerate() {
                if callees.contains(&r) {
                    let caller = quote(&fns[i].id);
                    problems.push(format!("the root {root} is called by {caller}"));
                }
            }
            let mut reached = vec![false; fns.len()];
            let mut stack = vec![r];
            while let Some(v) = stack.pop() {
                if !std::mem::replace(&mut reached[v], true) {
                    stack.extend(&edges[v]);
                }
            }
            for (f, _) in fns.iter().zip(&reached).filter(|(_, r)| !**r) {
                let id = quote(&f.id);
                problems.push(format!(
                    "function {id} is not reachable from the root {root}"
                ));
            }
        }
    }
    check_order(plan, &index, &mut problems);
    problems
}

/// The root (`root`, quoted) must list exactly one output, the final answer (§2.2.1 Phase 4;
/// M5/13 A3, D72 a): an entry with `n != 1` outputs has no answer output and could never serve
/// (D67 b).
fn root_outputs_problem(root: &str, n: usize) -> Option<String> {
    (n != 1).then(|| {
        format!(
            "the root {root} lists {n} outputs: the root stores exactly one output, the final \
             answer"
        )
    })
}

/// One problem per back edge found by a depth-first search (iterative: no recursion on
/// B-controlled depth).
fn cycles(plan: &Plan, edges: &[Vec<usize>], problems: &mut Vec<String>) {
    const WHITE: u8 = 0;
    const GREY: u8 = 1;
    let mut color = vec![WHITE; edges.len()];
    for start in 0..edges.len() {
        if color[start] != WHITE {
            continue;
        }
        color[start] = GREY;
        let mut stack = vec![(start, 0)];
        while let Some(top) = stack.last_mut() {
            let v = top.0;
            if let Some(&w) = edges[v].get(top.1) {
                top.1 += 1;
                if color[w] == WHITE {
                    color[w] = GREY;
                    stack.push((w, 0));
                } else if color[w] == GREY {
                    let from = quote(&plan.functions[v].id);
                    let to = quote(&plan.functions[w].id);
                    problems.push(format!(
                        "call cycle: {from} calls {to}, which leads back to {from}"
                    ));
                }
            } else {
                color[v] = GREY + 1;
                stack.pop();
            }
        }
    }
}

fn check_order(plan: &Plan, index: &BTreeMap<&str, usize>, problems: &mut Vec<String>) {
    let mut pos: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, id) in plan.order.iter().enumerate() {
        if !index.contains_key(id.as_str()) {
            problems.push(format!("the order has unknown id {}", quote(id)));
        } else if pos.insert(id, i).is_some() {
            problems.push(format!("the order lists {} more than once", quote(id)));
        }
    }
    for f in &plan.functions {
        let Some(&at) = pos.get(f.id.as_str()) else {
            problems.push(format!("the order is missing {}", quote(&f.id)));
            continue;
        };
        for c in &f.calls {
            if pos.get(c.as_str()).is_some_and(|&pc| pc > at) {
                problems.push(format!(
                    "{} comes after its caller {} in the order; list callees first",
                    quote(c),
                    quote(&f.id)
                ));
            }
        }
    }
    if plan.order.last() != Some(&plan.root) {
        let root = quote(&plan.root);
        problems.push(format!("the order must end with the root {root}"));
    }
}

/// `s` Debug-quoted, cut to 80 chars (problem messages stay short whatever B wrote).
pub(crate) fn quote(s: &str) -> String {
    const MAX: usize = 80;
    if s.chars().count() <= MAX {
        format!("{s:?}")
    } else {
        let cut: String = s.chars().take(MAX).collect();
        format!("{cut:?}…")
    }
}

/// `[a-z][a-z0-9_]*`, at most [`MAX_ID_BYTES`] bytes.
fn id_problem(kind: &str, id: &str) -> Option<String> {
    let well_formed = id.len() <= MAX_ID_BYTES
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    (!well_formed).then(|| {
        format!(
            "{kind} id {} is not of the form [a-z][a-z0-9_]* (at most {MAX_ID_BYTES} bytes)",
            quote(id)
        )
    })
}

/// Non-blank, at most `cap` bytes, no control or format character.
pub(crate) fn text_problem(what: impl Display, s: &str, cap: usize) -> Option<String> {
    if s.trim().is_empty() {
        return Some(format!("{what} is empty"));
    }
    if s.len() > cap {
        return Some(format!(
            "{what} is {} bytes, over the cap of {cap}",
            s.len()
        ));
    }
    let bad = s.chars().find(|&c| c.is_control() || is_format_char(c))?;
    Some(format!(
        "{what} contains the control or format character U+{:04X}",
        u32::from(bad)
    ))
}

pub(crate) use arc_llm::escape::is_format_char;

/// Problems for each scalar parameter value found in function `id`'s `description`.
fn value_problems(id: &str, description: &str, params: &Parameters) -> Vec<String> {
    let numerals = numerals(description);
    let lower = description.to_lowercase();
    let mut problems = Vec::new();
    for p in &params.parameters {
        let found = match &p.value {
            Value::Number(n) => {
                let exact = (n.as_i64().map(i128::from)).or_else(|| n.as_u64().map(i128::from));
                let value = n.as_f64();
                // An integer matches exactly the numerals with an integral value, however
                // written (`1000`, `1000.0`, `1e3`; 2^53 + 1 is not 2^53); a float by value
                // (D57 o).
                let hit = numerals.iter().any(|numeral| match exact {
                    Some(i) => numeral.exact == Some(i),
                    None => value == Some(numeral.value),
                });
                hit.then(|| n.to_string())
            }
            Value::String(s) => {
                let s = s.trim().to_lowercase();
                (!s.is_empty() && contains_token(&lower, &s)).then_some(s)
            }
            _ => None,
        };
        if let Some(value) = found {
            let param = quote(&p.description);
            problems.push(format!(
                "function {id}: its description contains {}, the value of parameter {param}; \
                 describe the computation for any value",
                quote(&value)
            ));
        }
    }
    problems
}

/// One numeral of a text: its value, and its exact value when that is an integer
/// (`1000`, `1,000`, `1000.0`, `1e3`, `9007199254740993e0`), computed from its digits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Numeral {
    /// The value (the nearest `f64`).
    pub value: f64,
    /// The exact value when it is an integer that fits an `i128`.
    pub exact: Option<i128>,
    /// Byte offsets of its digits (sign and currency symbol excluded) in the text.
    pub start: usize,
    /// End (exclusive) of its digits, exponent included.
    pub end: usize,
}

/// The value of every numeral in `text` that is not part of a word: an optional `-` or `\u{2212}`
/// (not after a letter or digit), right before the digits or before one currency symbol
/// (`-$5` is -5; D67 a), digits with optional thousands groups (`,` + exactly three
/// digits), an optional `.` + digits, an optional exponent (`e` or `E`, an optional sign,
/// digits; D57 o). A leading `.5` reads as 0.5. The D37 numeral matcher, public for serve's
/// value accounting (D67 c).
#[must_use]
pub fn numerals(text: &str) -> Vec<Numeral> {
    let b = text.as_bytes();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let digit_at = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        // `.5` (a dot not after a digit) starts a decimal too.
        let leading_dot = b[i] == b'.' && digit_at(i + 1) && !(i > 0 && digit_at(i - 1));
        if !digit_at(i) && !leading_dot {
            i += 1;
            continue;
        }
        let start = i;
        let mut num = String::new();
        if leading_dot {
            num.push('0');
        }
        while digit_at(i) {
            num.push(char::from(b[i]));
            i += 1;
        }
        while !leading_dot
            && b.get(i) == Some(&b',')
            && (1..=3).all(|k| digit_at(i + k))
            && !digit_at(i + 4)
        {
            num.push_str(&text[i + 1..i + 4]);
            i += 4;
        }
        let fraction = b.get(i) == Some(&b'.') && digit_at(i + 1);
        if fraction {
            num.push('.');
            i += 1;
            while digit_at(i) {
                num.push(char::from(b[i]));
                i += 1;
            }
        }
        let sign = usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
        let exponent = matches!(b.get(i), Some(b'e' | b'E')) && digit_at(i + 1 + sign);
        if exponent {
            num.push_str(&text[i..i + 1 + sign]);
            i += 1 + sign;
            while digit_at(i) {
                num.push(char::from(b[i]));
                i += 1;
            }
        }
        let before = text[..start].chars().next_back();
        let after = text[i..].chars().next();
        if before.is_some_and(word) || after.is_some_and(word) {
            continue;
        }
        // A sign right before the digits, or before one currency symbol (`-$5`); `-` or the
        // Unicode minus, not after a word.
        let mut back = text[..start].chars().rev().peekable();
        let currency = |c: &char| {
            CodePointMapData::<GeneralCategory>::new().get(*c) == GeneralCategory::CurrencySymbol
        };
        back.next_if(currency);
        let negative =
            matches!(back.next(), Some('-' | '\u{2212}')) && !back.next().is_some_and(word);
        let exact = exact_integer(&num);
        if let Ok(v) = num.parse::<f64>() {
            out.push(Numeral {
                value: if negative { -v } else { v },
                exact: exact.map(|j| if negative { -j } else { j }),
                start,
                end: i,
            });
        }
    }
    out
}

/// The exact integer a numeral (`digits[.digits][e[+-]digits]`, as [`numerals`] collects it)
/// denotes, if it is one that fits an `i128`: trailing zeros cover a negative exponent, and a
/// positive one multiplies, never through `f64`.
fn exact_integer(num: &str) -> Option<i128> {
    let (mantissa, exp) = match num.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i64>().ok()?),
        None => (num, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digits = format!("{int}{frac}");
    let mut exp = exp.checked_sub(i64::try_from(frac.len()).ok()?)?;
    if digits.bytes().all(|b| b == b'0') {
        return Some(0); // Zero, whatever its fraction or exponent (`0e-5`, `0.0e999`).
    }
    while exp < 0 {
        digits.strip_suffix('0')?;
        digits.pop();
        exp += 1;
    }
    let mut value = digits.parse::<i128>().ok()?;
    for _ in 0..exp {
        value = value.checked_mul(10)?;
    }
    Some(value)
}

/// Whether `needle` occurs in `hay` as a standalone token ([`is_standalone`]). Every
/// occurrence is tried, overlapping ones included.
fn contains_token(hay: &str, needle: &str) -> bool {
    hay.char_indices()
        .filter(|(i, _)| hay[*i..].starts_with(needle))
        .any(|(i, _)| is_standalone(hay, i, i + needle.len()))
}

/// Whether `hay[start..end]` is a standalone token: not inside a word, and not the whole or
/// fractional part of a longer decimal. Case-sensitive: callers lowercase both sides. Public
/// for serve's text accounting (D67 c); `false` when the bounds are not char boundaries.
#[must_use]
pub fn is_standalone(hay: &str, start: usize, end: usize) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let (Some(head), Some(tail)) = (hay.get(..start), hay.get(end..)) else {
        return false;
    };
    let mut before = head.chars().rev();
    let mut after = tail.chars();
    let (b1, b2) = (before.next(), before.next());
    let (a1, a2) = (after.next(), after.next());
    !(b1.is_some_and(word)
        || a1.is_some_and(word)
        || (b1 == Some('.') && digit(b2))
        || (a1 == Some('.') && digit(a2)))
}

#[cfg(test)]
mod seed_tests;
#[cfg(test)]
mod tests;

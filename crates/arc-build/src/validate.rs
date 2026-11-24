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
use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;

use crate::artifacts::{Decomposition, Isolation, Operation, Parameters, Plan};
use crate::config::BuilderConfig;
use crate::phases::{MAX_PROBLEMS, more_line};

/// Longest operation or function id, in bytes.
pub const MAX_ID_BYTES: usize = 64;

/// Phase 1: input and expected output must be non-blank.
pub fn isolation(iso: &Isolation) -> Vec<String> {
    let mut problems = Vec::new();
    if iso.input.trim().is_empty() {
        problems.push("input is empty".to_owned());
    }
    if iso.expected_output.trim().is_empty() {
        problems.push("expected_output is empty".to_owned());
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

/// Phase 3: at least one parameter; the template holds every slot `{{1}}`..`{{n}}` (a slot
/// may repeat), no slot outside `1..=n` and no other `{{` or `}}`; descriptions well-formed
/// and unique; format examples well-formed; valid-range notes may be blank but are otherwise
/// well-formed. A slot is `{{`, digits without a leading zero, `}}`. The template's own
/// problems (stray, malformed, out-of-range and missing slots) are capped (D57 e).
pub fn parameters(p: &Parameters, cfg: &BuilderConfig) -> Vec<String> {
    let n = p.parameters.len();
    if n == 0 {
        return vec!["there are no parameters".to_owned()];
    }
    let cap = cfg.max_text_bytes;
    let mut template = Capped::default();
    let found = template_slots(&p.template, n, &mut template);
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

/// Which of the slots `1..=n` `template` uses (entry `k - 1` for `{{k}}`, so a repeated slot
/// costs O(1)); malformed, stray and out-of-range ones go to `problems`, stray `}}` once
/// however many there are. One pass, linear in the template
/// (D57 e): each step resumes after the brace pair it handled, and a malformed slot's
/// look-ahead for its own `}}` stops at the next pair, which the next step starts from.
fn template_slots(template: &str, n: usize, problems: &mut Capped) -> Vec<bool> {
    let bytes = template.as_bytes();
    let mut found = vec![false; n];
    let mut stray = false;
    let mut from = 0;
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
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let canonical = digits == 1 || !after.starts_with('0');
        match after[..digits].parse::<usize>() {
            Ok(k) if canonical && after[digits..].starts_with("}}") => {
                if let Some(used) = k.checked_sub(1).and_then(|i| found.get_mut(i)) {
                    *used = true;
                } else {
                    problems.push(|| {
                        format!(
                            "the template has slot {{{{{k}}}}}, outside 1..={n} ({n} parameters)"
                        )
                    });
                }
                from = start + digits + 2;
            }
            _ => {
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
    }
    found
}

/// Phase 4: at least one and at most `max_functions` functions; ids well-formed and unique;
/// descriptions well-formed and unique; input and output descriptions well-formed, at most
/// `max_function_io` of each per function (D39); every
/// callee known and listed once; no call cycle (a self-call is one); the root is a function,
/// called by none, and reaches every function; `order` lists every id exactly once, each
/// callee before its callers, and ends with the root; no description contains a parameter's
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

/// Characters that can hide, reorder or break text: every Unicode format character (general
/// category Cf: zero-width and bidi controls, BOM, tags, …; table from `icu_properties`, so
/// it follows the Unicode version of that crate) and the line and paragraph separators
/// U+2028/U+2029 (category Zl/Zp, not `char::is_control`).
pub(crate) fn is_format_char(c: char) -> bool {
    matches!(c, '\u{2028}' | '\u{2029}')
        || CodePointMapData::<GeneralCategory>::new().get(c) == GeneralCategory::Format
}

/// Problems for each scalar parameter value found in function `id`'s `description`.
fn value_problems(id: &str, description: &str, params: &Parameters) -> Vec<String> {
    let numerals = numerals(description);
    let lower = description.to_lowercase();
    let mut problems = Vec::new();
    for p in &params.parameters {
        let found = match &p.value {
            Value::Number(n) => n
                .as_f64()
                .filter(|v| numerals.contains(v))
                .map(|_| n.to_string()),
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

/// The value of every numeral in `text` that is not part of a word: an optional `-` (not
/// after a letter or digit), digits with optional thousands groups (`,` + exactly three
/// digits), an optional `.` + digits. A leading `.5` reads as 0.5.
fn numerals(text: &str) -> Vec<f64> {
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
        if b.get(i) == Some(&b'.') && digit_at(i + 1) {
            num.push('.');
            i += 1;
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
        let negative =
            before == Some('-') && !text[..start - 1].chars().next_back().is_some_and(word);
        if let Ok(v) = num.parse::<f64>() {
            out.push(if negative { -v } else { v });
        }
    }
    out
}

/// Whether `needle` occurs in `hay` as a standalone token: not inside a word, and not as the
/// whole or fractional part of a longer decimal. Every occurrence is tried, overlapping ones
/// included.
fn contains_token(hay: &str, needle: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    hay.char_indices()
        .filter(|(i, _)| hay[*i..].starts_with(needle))
        .any(|(i, _)| {
            let mut before = hay[..i].chars().rev();
            let mut after = hay[i + needle.len()..].chars();
            let (b1, b2) = (before.next(), before.next());
            let (a1, a2) = (after.next(), after.next());
            !(b1.is_some_and(word)
                || a1.is_some_and(word)
                || (b1 == Some('.') && digit(b2))
                || (a1 == Some('.') && digit(a2)))
        })
}

#[cfg(test)]
mod tests;

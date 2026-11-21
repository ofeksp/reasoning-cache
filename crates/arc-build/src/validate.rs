//! Host-side validation of B's artifacts (§2.2.1 Phases 1–4, D37). Each function returns
//! every problem found, as messages that name the offending id, slot or description; an
//! empty list means valid. The messages go back to B on a re-ask.

use std::collections::{BTreeMap, BTreeSet};

use arc_core::Value;

use crate::artifacts::{Decomposition, Isolation, Operation, Parameters, Plan};
use crate::config::BuilderConfig;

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

/// Phase 2: at least one operation; ids and descriptions non-blank, ids unique across the
/// tree; nesting at most `max_depth` (top level is depth 1); at most `max_operations`
/// operations in all. Operations below the depth cap are not visited.
pub fn decomposition(d: &Decomposition, cfg: &BuilderConfig) -> Vec<String> {
    if d.operations.is_empty() {
        return vec!["the decomposition has no operations".to_owned()];
    }
    let mut walk = OpWalk {
        max_depth: cfg.max_depth,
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
    max_depth: usize,
    seen: BTreeSet<&'a str>,
    count: usize,
    problems: Vec<String>,
}

impl<'a> OpWalk<'a> {
    fn visit(&mut self, ops: &'a [Operation], depth: usize) {
        for op in ops {
            self.count += 1;
            if op.id.trim().is_empty() {
                let desc = &op.description;
                self.problems.push(format!(
                    "an operation has an empty id (description {desc:?})"
                ));
            } else if !self.seen.insert(&op.id) {
                self.problems
                    .push(format!("duplicate operation id {:?}", op.id));
            }
            if op.description.trim().is_empty() {
                self.problems
                    .push(format!("operation {:?} has an empty description", op.id));
            }
            if depth > self.max_depth {
                self.problems.push(format!(
                    "operation {:?} is nested at depth {depth}, deeper than the cap of {}",
                    op.id, self.max_depth
                ));
            } else {
                self.visit(&op.children, depth + 1);
            }
        }
    }
}

/// Phase 3: at least one parameter; the template holds every slot `{{1}}`..`{{n}}` (a slot
/// may repeat), no slot outside `1..=n` and no other `{{` or `}}`; descriptions non-blank and
/// unique; format examples non-blank. A slot is `{{`, digits without a leading zero, `}}`.
pub fn parameters(p: &Parameters) -> Vec<String> {
    let n = p.parameters.len();
    if n == 0 {
        return vec!["there are no parameters".to_owned()];
    }
    let mut problems = Vec::new();
    let found = template_slots(&p.template, n, &mut problems);
    for k in 1..=n {
        if !found.contains(&k) {
            problems.push(format!("slot {{{{{k}}}}} is missing from the template"));
        }
    }
    let mut descriptions = BTreeSet::new();
    for (i, param) in p.parameters.iter().enumerate() {
        let k = i + 1;
        if param.description.trim().is_empty() {
            problems.push(format!("parameter {{{{{k}}}}} has an empty description"));
        } else if !descriptions.insert(param.description.as_str()) {
            problems.push(format!(
                "duplicate parameter description {:?}",
                param.description
            ));
        }
        if param.format_example.trim().is_empty() {
            problems.push(format!("parameter {{{{{k}}}}} has an empty format_example"));
        }
    }
    problems
}

/// The slots `1..=n` used in `template`; malformed, stray and out-of-range ones go to
/// `problems`.
fn template_slots(template: &str, n: usize, problems: &mut Vec<String>) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut rest = template;
    loop {
        let open = match (rest.find("{{"), rest.find("}}")) {
            (None, None) => break,
            (Some(o), None) => o,
            (Some(o), Some(c)) if o < c => o,
            (_, Some(c)) => {
                problems.push("the template has a stray \"}}\" outside a slot".to_owned());
                rest = &rest[c + 2..];
                continue;
            }
        };
        let after = &rest[open + 2..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let canonical = digits == 1 || !after.starts_with('0');
        match after[..digits].parse::<usize>() {
            Ok(k) if canonical && after[digits..].starts_with("}}") => {
                if (1..=n).contains(&k) {
                    found.insert(k);
                } else {
                    problems.push(format!(
                        "the template has slot {{{{{k}}}}}, outside 1..={n} ({n} parameters)"
                    ));
                }
                rest = &after[digits + 2..];
            }
            _ => {
                let shown: String = after.chars().take(12).collect();
                problems.push(format!(
                    "the template has a malformed slot at \"{{{{{shown}\"; write slots as \
                     {{{{1}}}}..{{{{{n}}}}}"
                ));
                // Skip this slot's own `}}`, if it closes before the next `{{`.
                rest = match (after.find("}}"), after.find("{{")) {
                    (Some(c), o) if o.is_none_or(|o| c < o) => &after[c + 2..],
                    _ => after,
                };
            }
        }
    }
    found
}

/// Phase 4: at least one and at most `max_functions` functions; ids and descriptions
/// non-blank and unique; every callee known; no call cycle (a self-call is one); the root is
/// a function, called by none, and reaches every function; `order` lists every id exactly
/// once, each callee before its callers, and ends with the root; no description contains a
/// parameter's concrete value as a standalone token (§2.2.1 Phase 4: the plan must not
/// depend on the specific values). Values are checked when scalar: a string as written
/// (trimmed, ignoring case) or a number as JSON writes it; booleans, null, empty strings and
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
    let mut problems = Vec::new();
    let mut index: BTreeMap<&str, usize> = BTreeMap::new();
    let mut descriptions = BTreeSet::new();
    let values = scalar_values(params);
    let mut ids_ok = true;
    for (i, f) in fns.iter().enumerate() {
        if f.id.trim().is_empty() {
            let desc = &f.description;
            problems.push(format!("a function has an empty id (description {desc:?})"));
            ids_ok = false;
        } else if index.insert(&f.id, i).is_some() {
            problems.push(format!("duplicate function id {:?}", f.id));
            ids_ok = false;
        }
        if f.description.trim().is_empty() {
            problems.push(format!("function {:?} has an empty description", f.id));
        } else if !descriptions.insert(f.description.as_str()) {
            problems.push(format!(
                "duplicate function description {:?}",
                f.description
            ));
        }
        let desc = f.description.to_lowercase();
        for (value, param) in &values {
            if contains_token(&desc, value) {
                problems.push(format!(
                    "function {:?}: its description contains {value:?}, the value of \
                     parameter {param:?}; describe the computation for any value",
                    f.id
                ));
            }
        }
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
                None => problems.push(format!("function {:?} calls unknown function {c:?}", f.id)),
            }
        }
    }
    cycles(plan, &edges, &mut problems);
    let root = &plan.root;
    match index.get(root.as_str()) {
        None => problems.push(format!("the root {root:?} is not a function of the plan")),
        Some(&r) => {
            for (i, callees) in edges.iter().enumerate() {
                if callees.contains(&r) {
                    let caller = &fns[i].id;
                    problems.push(format!("the root {root:?} is called by {caller:?}"));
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
                let id = &f.id;
                problems.push(format!(
                    "function {id:?} is not reachable from the root {root:?}"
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
                    let (from, to) = (&plan.functions[v].id, &plan.functions[w].id);
                    problems.push(format!(
                        "call cycle: {from:?} calls {to:?}, which leads back to {from:?}"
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
            problems.push(format!("the order has unknown id {id:?}"));
        } else if pos.insert(id, i).is_some() {
            problems.push(format!("the order lists {id:?} more than once"));
        }
    }
    for f in &plan.functions {
        let Some(&at) = pos.get(f.id.as_str()) else {
            problems.push(format!("the order is missing {:?}", f.id));
            continue;
        };
        for c in &f.calls {
            if pos.get(c.as_str()).is_some_and(|&pc| pc > at) {
                problems.push(format!(
                    "{c:?} comes after its caller {:?} in the order; list callees first",
                    f.id
                ));
            }
        }
    }
    if plan.order.last() != Some(&plan.root) {
        let root = &plan.root;
        problems.push(format!("the order must end with the root {root:?}"));
    }
}

/// `(lowercased rendering, parameter description)` of each checked scalar value.
fn scalar_values(params: &Parameters) -> Vec<(String, &str)> {
    params
        .parameters
        .iter()
        .filter_map(|p| {
            let rendered = match &p.value {
                Value::String(s) => s.trim().to_lowercase(),
                Value::Number(n) => n.to_string(),
                _ => return None,
            };
            (!rendered.is_empty()).then_some((rendered, p.description.as_str()))
        })
        .collect()
}

/// Whether `needle` occurs in `hay` as a standalone token: not inside a word, and not as the
/// whole or fractional part of a longer decimal (`2` is not in `2.5` or `1.2`).
fn contains_token(hay: &str, needle: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    hay.match_indices(needle).any(|(i, _)| {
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

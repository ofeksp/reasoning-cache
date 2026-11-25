//! The parameter contracts of Phase 3 (D67 a): the one contract check ([`check`]) and Phase
//! 3's rules for the contracts themselves ([`contracts`]).
//!
//! §2.2.1 Phase 3 describes each parameter in prose (description, format example, valid range)
//! and §2.2.2 IS2 has T extract the values from a new query; the paper checks neither value.
//! D67 a has B also write a [`Contract`] per parameter, the answer's contract and a closed list
//! of conditions between parameters ([`Contracts`]), and the host checks values against them
//! with [`check`]: Phase 3's seed values, every Stage 2 extraction (a value that breaks it fails
//! the round before the root runs) and, later, every value extracted at serve. One function,
//! so the three cannot drift apart.

use std::fmt;

use serde_json::{Number, Value};

use super::{numerals, quote};
use crate::artifacts::{
    Condition, ConditionReply, Contract, ContractReply, Contracts, Isolation, Kind, Parameter,
    Parameters, ParametersReply, Relation, Shape,
};

/// Most elements of a list, table row list, table row or record (per level).
pub const MAX_ELEMENTS: usize = 64;

/// Longest text leaf, in bytes.
pub const MAX_TEXT_BYTES: usize = 256;

/// The largest integer magnitude (2^53): every integer up to it is exact as an `f64`.
pub const MAX_INTEGER: u64 = 1 << 53;

/// How far a product or quotient may be from a whole number and still count as one, relative
/// to its magnitude (at least 1): `30 × 0.1` is `3.0000000000000004` in `f64`.
pub const INTEGRAL_TOLERANCE: f64 = 1e-9;

/// Which rule a value broke (D67 a): serve reports them as `value-type`, `value-range` and
/// `condition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViolationKind {
    /// Wrong arity, shape, size or leaf kind (an integer beyond ±2^53, a text leaf too long or
    /// holding `{{`, a null).
    Type,
    /// A numeric leaf outside its inclusive bounds.
    Range,
    /// A [`Condition`] the values break (or one that names no numeric scalar slot).
    Condition,
}

/// One broken rule: its kind and a message naming the slot (`parameter {{k}}`) or condition.
/// Values are quoted through [`quote`] (bounded, Debug-escaped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// Which rule.
    pub kind: ViolationKind,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Violation {
    fn new(kind: ViolationKind, message: String) -> Self {
        Self { kind, message }
    }
}

/// The contract check (D67 a, B4): `values` (slot order, records as JSON objects) against
/// `contracts`. Per slot, the first broken rule of its value ([`check_value`]); then every
/// condition whose two slots passed. An empty list means the values fit. A wrong number of
/// values is one [`ViolationKind::Type`] violation and nothing else is checked.
///
/// Linear in the values' leaves (at most [`MAX_ELEMENTS`]² per slot), no recursion beyond a
/// table's two levels.
pub fn check(contracts: &Contracts, values: &[&Value]) -> Vec<Violation> {
    let want = contracts.parameters.len();
    if values.len() != want {
        let n = values.len();
        let message = format!("there are {n} values for {want} parameters");
        return vec![Violation::new(ViolationKind::Type, message)];
    }
    let mut out = Vec::new();
    let mut ok = vec![false; want];
    for (i, (contract, value)) in contracts.parameters.iter().zip(values).enumerate() {
        match check_value(contract, value, &format!("parameter {{{{{}}}}}", i + 1)) {
            Some(v) => out.push(v),
            None => ok[i] = true,
        }
    }
    for (i, condition) in contracts.conditions.iter().enumerate() {
        let name = condition_name(i, condition);
        let slot = |k: usize| -> Result<Option<f64>, Violation> {
            let at = k.checked_sub(1).filter(|&at| at < want);
            let at = at.ok_or_else(|| {
                let m = format!("{name} names slot {{{{{k}}}}}, outside 1..={want}");
                Violation::new(ViolationKind::Condition, m)
            })?;
            let c = &contracts.parameters[at];
            if !c.kind.is_numeric() || c.shape != Shape::Scalar {
                let m = format!("{name} names slot {{{{{k}}}}}, which is not a numeric scalar");
                return Err(Violation::new(ViolationKind::Condition, m));
            }
            Ok(ok[at].then(|| values[at].as_f64()).flatten())
        };
        match (slot(condition.first), slot(condition.second)) {
            (Err(v), _) | (_, Err(v)) => out.push(v),
            (Ok(Some(a)), Ok(Some(b))) if !holds(condition.relation, a, b) => {
                let m = format!("the values break {name}");
                out.push(Violation::new(ViolationKind::Condition, m));
            }
            _ => {}
        }
    }
    out
}

/// The first rule `value` breaks under `contract` (shape and sizes, then each leaf's kind and
/// bounds, in order), named by `what`; `None` when it fits.
pub fn check_value(contract: &Contract, value: &Value, what: &str) -> Option<Violation> {
    let type_error = |m: String| Some(Violation::new(ViolationKind::Type, m));
    let shape = contract.shape.name();
    let sized = |n: usize, of: &str| {
        (!(1..=MAX_ELEMENTS).contains(&n)).then(|| {
            let m = format!("{what} has {n} {of}, outside 1..={MAX_ELEMENTS}");
            Violation::new(ViolationKind::Type, m)
        })
    };
    match (contract.shape, value) {
        (Shape::Scalar, Value::Array(_) | Value::Object(_)) => {
            type_error(format!("{what} is not a scalar"))
        }
        (Shape::Scalar, leaf) => check_leaf(contract, leaf, what),
        (Shape::List, Value::Array(items)) => sized(items.len(), "elements").or_else(|| {
            let mut leaves = items.iter().enumerate();
            leaves.find_map(|(j, v)| check_leaf(contract, v, &format!("{what}[{j}]")))
        }),
        (Shape::Table, Value::Array(rows)) => sized(rows.len(), "rows").or_else(|| {
            rows.iter().enumerate().find_map(|(r, row)| {
                let at = format!("{what}[{r}]");
                let Value::Array(cells) = row else {
                    return type_error(format!("{at} is not a row (a list of scalars)"));
                };
                let size = (!(1..=MAX_ELEMENTS).contains(&cells.len())).then(|| {
                    let n = cells.len();
                    let m = format!("{at} has {n} cells, outside 1..={MAX_ELEMENTS}");
                    Violation::new(ViolationKind::Type, m)
                });
                size.or_else(|| {
                    let mut leaves = cells.iter().enumerate();
                    leaves.find_map(|(j, v)| check_leaf(contract, v, &format!("{at}[{j}]")))
                })
            })
        }),
        (Shape::Record, Value::Object(fields)) => sized(fields.len(), "fields").or_else(|| {
            let mut leaves = fields.iter();
            leaves.find_map(|(name, v)| check_leaf(contract, v, &format!("{what}.{}", quote(name))))
        }),
        (Shape::List | Shape::Table | Shape::Record, _) => {
            type_error(format!("{what} is not a {shape}"))
        }
    }
}

/// One scalar leaf: its kind, then its bounds.
fn check_leaf(contract: &Contract, leaf: &Value, what: &str) -> Option<Violation> {
    let kind = contract.kind;
    let shown = || quote(&leaf.to_string());
    let type_error = |why: String| Some(Violation::new(ViolationKind::Type, why));
    let x = match (kind, leaf) {
        (Kind::Text, Value::String(s)) => {
            return if s.trim().is_empty() {
                type_error(format!("{what} is a blank text"))
            } else if s.len() > MAX_TEXT_BYTES {
                let n = s.len();
                type_error(format!("{what} is {n} bytes, over {MAX_TEXT_BYTES}"))
            } else if s.contains("{{") {
                type_error(format!("{what} contains \"{{{{\""))
            } else {
                None
            };
        }
        (Kind::Boolean, Value::Bool(_)) => return None,
        (Kind::Integer, Value::Number(n)) => {
            let Some(x) = integer(n) else {
                let v = shown();
                return type_error(format!("{what} is {v}, not an integer within ±2^53"));
            };
            x
        }
        (Kind::Number | Kind::Money | Kind::Percent, Value::Number(n)) => {
            let Some(x) = n.as_f64().filter(|x| x.is_finite()) else {
                return type_error(format!("{what} is {}, not finite", shown()));
            };
            x
        }
        _ => {
            let (v, k) = (shown(), kind.name());
            return type_error(format!("{what} is {v}, not of kind {k}"));
        }
    };
    let below = contract
        .min
        .as_ref()
        .and_then(Number::as_f64)
        .filter(|&min| x < min);
    let above = contract
        .max
        .as_ref()
        .and_then(Number::as_f64)
        .filter(|&max| x > max);
    let (bound, name) = match (below, above) {
        (Some(min), _) => (min, "minimum"),
        (_, Some(max)) => (max, "maximum"),
        _ => return None,
    };
    let side = if name == "minimum" { "below" } else { "above" };
    let m = format!("{what} is {}, {side} the {name} {bound}", shown());
    Some(Violation::new(ViolationKind::Range, m))
}

/// 2^53 as an `f64` ([`MAX_INTEGER`]).
const MAX_INTEGER_F64: f64 = 9_007_199_254_740_992.0;

/// `n` as an `f64` when it is a whole number within ±2^53 (`3.0` is one).
fn integer(n: &Number) -> Option<f64> {
    let whole = match (n.as_i64(), n.as_u64()) {
        (Some(i), _) => i.unsigned_abs() <= MAX_INTEGER,
        (None, Some(u)) => u <= MAX_INTEGER,
        (None, None) => n
            .as_f64()
            .is_some_and(|x| x.fract() == 0.0 && x.abs() <= MAX_INTEGER_F64),
    };
    whole.then(|| n.as_f64()).flatten()
}

/// Whether `relation(a, b)` holds.
fn holds(relation: Relation, a: f64, b: f64) -> bool {
    match relation {
        Relation::IntegralProduct => integral(a * b),
        Relation::IntegralQuotient => b != 0.0 && integral(a / b),
        Relation::AtMost => a <= b,
    }
}

/// Whether `x` is a whole number, within [`INTEGRAL_TOLERANCE`].
fn integral(x: f64) -> bool {
    x.is_finite() && (x - x.round()).abs() <= INTEGRAL_TOLERANCE * x.abs().max(1.0)
}

/// How a problem names condition `i` (from 0): `condition 1 integral_product({{1}}, {{2}})`.
fn condition_name(i: usize, condition: &Condition) -> String {
    let (number, relation) = (i + 1, condition.relation.name());
    let (first, second) = (condition.first, condition.second);
    format!("condition {number} {relation}({{{{{first}}}}}, {{{{{second}}}}})")
}

/// Phase 3's rules for `contracts` (D67 a, B2), given the parameters they describe and Phase
/// 1's `isolation`: one contract per parameter; bounds only on numeric kinds, finite, `min ≤
/// max` (the answer's too); every condition names two numeric scalar slots in `1..=n`; then
/// the seed values pass [`check`] (so a seed outside its own bounds, or one breaking a
/// condition, is a problem); and a numeric answer contract fits Phase 1's expected output read
/// by D37's numeral rules: it holds a numeral, and every numeral in it has the answer's kind
/// and bounds.
pub fn contracts(c: &Contracts, p: &Parameters, isolation: &Isolation) -> Vec<String> {
    let n = p.parameters.len();
    if c.parameters.len() != n {
        let m = c.parameters.len();
        return vec![format!(
            "there are {m} parameter contracts for {n} parameters"
        )];
    }
    let mut problems = Vec::new();
    for (i, contract) in c.parameters.iter().enumerate() {
        let what = format!("parameter {{{{{}}}}}", i + 1);
        problems.extend(bound_problems(contract, &what));
    }
    for (i, condition) in c.conditions.iter().enumerate() {
        let name = condition_name(i, condition);
        for k in [condition.first, condition.second] {
            match k.checked_sub(1).and_then(|at| c.parameters.get(at)) {
                None => problems.push(format!("{name} names slot {{{{{k}}}}}, outside 1..={n}")),
                Some(s) if !s.kind.is_numeric() || s.shape != Shape::Scalar => problems.push(
                    format!("{name} names slot {{{{{k}}}}}, which is not a numeric scalar"),
                ),
                Some(_) => {}
            }
        }
    }
    if problems.is_empty() {
        let seeds: Vec<&Value> = p.parameters.iter().map(|p| &p.value).collect();
        let seed = |v: Violation| format!("seed value: {v}; a seed value must fit its contract");
        problems.extend(check(c, &seeds).into_iter().map(seed));
    }
    let answer = bound_problems(&c.answer, "the answer");
    let bounded = answer.is_empty();
    problems.extend(answer);
    if bounded && c.answer.kind.is_numeric() {
        problems.extend(expected_output_problem(
            &c.answer,
            &isolation.expected_output,
        ));
    }
    problems
}

/// Bounds only on numeric kinds, finite, `min ≤ max`.
fn bound_problems(c: &Contract, what: &str) -> Vec<String> {
    let bounds = [("min", &c.min), ("max", &c.max)];
    if !c.kind.is_numeric() {
        let set: Vec<&str> = (bounds.iter())
            .filter(|(_, b)| b.is_some())
            .map(|(name, _)| *name)
            .collect();
        if set.is_empty() {
            return Vec::new();
        }
        let (k, set) = (c.kind.name(), set.join(" and "));
        return vec![format!(
            "{what} has {set}, but kind {k} has no bounds: write null"
        )];
    }
    let mut problems = Vec::new();
    let mut values = [None, None];
    for (slot, (name, bound)) in values.iter_mut().zip(bounds) {
        let Some(n) = bound else { continue };
        match n.as_f64().filter(|x| x.is_finite()) {
            Some(x) => *slot = Some(x),
            None => problems.push(format!("{what} {name} is not a finite number")),
        }
    }
    if let [Some(min), Some(max)] = values
        && min > max
    {
        problems.push(format!("{what} min {min} is greater than its max {max}"));
    }
    problems
}

/// A numeric answer contract against Phase 1's expected output (D37's numerals).
fn expected_output_problem(answer: &Contract, expected: &str) -> Option<String> {
    let found = numerals(expected);
    let shown = quote(expected);
    if found.is_empty() {
        let k = answer.kind.name();
        return Some(format!(
            "the answer has kind {k}, but Phase 1's expected output {shown} holds no number"
        ));
    }
    let min = answer.min.as_ref().and_then(Number::as_f64);
    let max = answer.max.as_ref().and_then(Number::as_f64);
    let breaks = found.iter().find(|n| {
        let whole = (n.exact).is_some_and(|i| i.unsigned_abs() <= u128::from(MAX_INTEGER));
        (answer.kind == Kind::Integer && !whole)
            || min.is_some_and(|m| n.value < m)
            || max.is_some_and(|m| n.value > m)
    })?;
    let v = breaks.value;
    Some(format!(
        "the answer contract does not fit Phase 1's expected output {shown}: its number {v} \
         breaks the answer's kind or bounds"
    ))
}

/// Splits B's Phase 3 reply (D67 a) into the [`Parameters`] and, when every name and slot
/// number in it is one the host knows, the [`Contracts`]; with the problems naming each unknown
/// one (re-asked like D37's other problems).
pub(crate) fn split(reply: ParametersReply) -> (Parameters, Option<Contracts>, Vec<String>) {
    let mut problems = Vec::new();
    let mut parameters = Vec::new();
    let mut contracts = Vec::new();
    for (i, p) in reply.parameters.into_iter().enumerate() {
        let what = format!("parameter {{{{{}}}}}", i + 1);
        let c = ContractReply {
            kind: p.kind,
            shape: p.shape,
            min: p.min,
            max: p.max,
        };
        contracts.push(contract(c, &what, &mut problems));
        parameters.push(Parameter {
            description: p.description,
            value: p.value,
            format_example: p.format_example,
            valid_range: p.valid_range,
        });
    }
    let answer = contract(reply.answer, "the answer", &mut problems);
    let conditions: Vec<Option<Condition>> = (reply.conditions.iter().enumerate())
        .map(|(i, c)| condition(i, c, &mut problems))
        .collect();
    let parameters = Parameters {
        template: reply.template,
        parameters,
    };
    let contracts = (|| {
        Some(Contracts {
            parameters: contracts.into_iter().collect::<Option<_>>()?,
            answer: answer?,
            conditions: conditions.into_iter().collect::<Option<_>>()?,
            other_conditions: reply.other_conditions,
        })
    })();
    (parameters, contracts, problems)
}

/// A [`ContractReply`]'s names, checked.
fn contract(c: ContractReply, what: &str, problems: &mut Vec<String>) -> Option<Contract> {
    let kind = named(
        &Kind::ALL,
        Kind::name,
        &c.kind,
        &format!("{what} kind"),
        problems,
    );
    let shape = named(
        &Shape::ALL,
        Shape::name,
        &c.shape,
        &format!("{what} shape"),
        problems,
    );
    Some(Contract {
        kind: kind?,
        shape: shape?,
        min: c.min,
        max: c.max,
    })
}

/// A [`ConditionReply`]'s name and slot numbers, checked (their range is [`contracts`]').
fn condition(i: usize, c: &ConditionReply, problems: &mut Vec<String>) -> Option<Condition> {
    let what = format!("condition {}", i + 1);
    let name = format!("{what} name");
    let relation = named(&Relation::ALL, Relation::name, &c.name, &name, problems);
    let mut slot = |n: &Number| {
        let k = n.as_u64().and_then(|k| usize::try_from(k).ok());
        if k.is_none() {
            problems.push(format!("{what} slot {n} is not a slot number (1, 2, …)"));
        }
        k
    };
    let (first, second) = (slot(&c.first), slot(&c.second));
    Some(Condition {
        relation: relation?,
        first: first?,
        second: second?,
    })
}

/// The item of `all` whose `name` is `written`, else a problem listing the names.
fn named<T: Copy>(
    all: &[T],
    name: fn(T) -> &'static str,
    written: &str,
    what: &str,
    problems: &mut Vec<String>,
) -> Option<T> {
    let found = all.iter().copied().find(|&t| name(t) == written);
    if found.is_none() {
        let names: Vec<&str> = all.iter().map(|&t| name(t)).collect();
        let (w, names) = (quote(written), names.join(", "));
        problems.push(format!("{what} {w} is not one of: {names}"));
    }
    found
}

#[cfg(test)]
mod tests;

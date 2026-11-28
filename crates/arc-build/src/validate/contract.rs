//! The parameter contracts of Phase 3 (D67 a): the one contract check ([`check`],
//! [`check_outputs`]), the rules on the contracts alone ([`Contracts::problems`], what a
//! loader can re-check) and Phase 3's rules with the seed and Phase 1 ([`contracts`]).
//!
//! §2.2.1 Phase 3 describes each parameter in prose (description, format example, valid range)
//! and §2.2.2 IS2 has T extract the values from a new query; the paper checks neither value.
//! D67 a has B also write a [`Contract`] per parameter, the answer's contract and a closed list
//! of conditions between parameters ([`Contracts`]), and the host checks values against them
//! with [`check`]: Phase 3's seed values, every Stage 2 extraction (a value that breaks it fails
//! the round before the root runs) and, later, every value extracted at serve. One function,
//! so the three cannot drift apart.
//!
//! Numbers are compared exactly: JSON integers as integers (beyond 2^53 too), a float against
//! an integer without rounding the integer, so a bound or `at_most` never loses an order that
//! the JSON text states.

use std::cmp::Ordering;
use std::fmt;

use arc_core::Outputs;
use serde_json::{Number, Value};

use super::{is_format_char, numerals, quote};
use crate::artifacts::{
    Condition, ConditionReply, Contract, ContractReply, Contracts, Isolation, Kind, Parameter,
    Parameters, ParametersReply, Relation, Shape,
};

/// Most elements of a list, table row list, table row or record (per level).
pub const MAX_ELEMENTS: usize = 64;

/// Longest text leaf or record field name, in bytes.
pub const MAX_TEXT_BYTES: usize = 256;

/// The largest integer magnitude (2^53): every integer up to it is exact as an `f64`.
pub const MAX_INTEGER: u64 = 1 << 53;

/// Most conditions one Phase 3 reply may list.
pub const MAX_CONDITIONS: usize = 16;

/// Most significant decimal digits an operand of `integral_product` / `integral_quotient` may
/// have (as JSON writes it); more breaks the condition. Two such mantissas multiply within
/// `i128`.
pub const MAX_DIGITS: usize = 18;

/// Most bytes of the answer value's JSON (E3): serve's answer check and, since M5/13 (D72 a),
/// the build's check of the root's answer on the seed values ([`check_answer`]).
pub const MAX_ANSWER_BYTES: usize = 1024;

/// Which rule a value broke (D67 a): serve reports them as `value-type`, `value-range` and
/// `condition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViolationKind {
    /// Wrong arity, shape, size or leaf kind (an integer beyond ±2^53, a text leaf or record
    /// name too long, blank, holding `{{` or a control character, a null).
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
/// `contracts`. Per slot, the first broken rule of its value; then every condition whose two
/// slots passed. An empty list means the values fit. A wrong number of values is one
/// [`ViolationKind::Type`] violation and nothing else is checked.
///
/// Linear in the values' leaves (at most [`MAX_ELEMENTS`]² per slot), no recursion beyond a
/// table's two levels.
#[must_use]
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
        if let Some(problem) = slot_problem(contracts, condition) {
            let m = format!("{name} {problem}");
            out.push(Violation::new(ViolationKind::Condition, m));
            continue;
        }
        let (a, b) = (condition.first - 1, condition.second - 1);
        // A condition on a value that failed its slot is not evaluated (that value's own
        // violation is reported); one on two passed values is decided.
        if ok[a]
            && ok[b]
            && !decide(
                condition.relation,
                operand(&contracts.parameters[a], values[a]),
                operand(&contracts.parameters[b], values[b]),
            )
        {
            let m = format!("the values break {name}");
            out.push(Violation::new(ViolationKind::Condition, m));
        }
    }
    out
}

/// [`check`] on T's payload `outputs` (keyed by description), read in slot order by
/// `descriptions` (a missing one is checked as `null`). When the values fit, every `integer`
/// leaf is rewritten as a JSON integer ([`canonicalize`]), so the root is dispatched on `3`, not
/// `3.0`. Stage 2 calls it; serve checks slot by slot with [`check_value`] (to report each
/// value, D67 c), then [`check`] and [`canonicalize`].
#[must_use]
pub fn check_outputs(
    contracts: &Contracts,
    descriptions: &[&str],
    outputs: &mut Outputs,
) -> Vec<Violation> {
    let null = Value::Null;
    let values: Vec<&Value> = (descriptions.iter())
        .map(|d| outputs.get(*d).unwrap_or(&null))
        .collect();
    let violations = check(contracts, &values);
    if violations.is_empty() {
        for (d, contract) in descriptions.iter().zip(&contracts.parameters) {
            if let Some(value) = outputs.get_mut(*d) {
                canonicalize(contract, value);
            }
        }
    }
    violations
}

/// The rule a served answer must pass (E3, D67 c): its JSON at most [`MAX_ANSWER_BYTES`], then
/// [`check_value`] against the answer contract (kind, shape, bounds), named "the answer";
/// `None` when it fits. Serve applies it to every root run it would serve; the build applies
/// it to the root's answer on the seed values in Phase 5 and root validation's Stage 1
/// (§2.2.1 Phase 5, M5/13 A1/A2, D72 a), so no entry is saved whose seed answer serve would
/// refuse.
#[must_use]
pub fn check_answer(contract: &Contract, answer: &Value) -> Option<Violation> {
    let len = answer.to_string().len();
    if len > MAX_ANSWER_BYTES {
        let m = format!("the answer is {len} bytes as JSON, over {MAX_ANSWER_BYTES}");
        return Some(Violation::new(ViolationKind::Type, m));
    }
    check_value(contract, answer, "the answer")
}

/// Rewrites every `integer` leaf of `value` (one that passed [`check`] under `contract`) as a
/// JSON integer: `3.0`, `1e2` and `-0` become `3`, `100` and `0` (D67 a, B4). Other kinds are
/// left as they are.
pub fn canonicalize(contract: &Contract, value: &mut Value) {
    if contract.kind != Kind::Integer {
        return;
    }
    match value {
        Value::Array(items) => items.iter_mut().for_each(|v| canonicalize(contract, v)),
        Value::Object(fields) => fields.values_mut().for_each(|v| canonicalize(contract, v)),
        Value::Number(n) => {
            if let Some(i) = integer(n) {
                *n = Number::from(i);
            }
        }
        _ => {}
    }
}

/// The first rule `value` breaks under `contract` (shape and sizes, record names, then each
/// leaf's kind and bounds, in order), named by `what`; `None` when it fits. Public for serve's
/// per-value results and its answer check (D67 c).
#[must_use]
pub fn check_value(contract: &Contract, value: &Value, what: &str) -> Option<Violation> {
    let type_error = |m: String| Some(Violation::new(ViolationKind::Type, m));
    let sized = |at: &str, n: usize, of: &str| {
        (!(1..=MAX_ELEMENTS).contains(&n)).then(|| {
            let m = format!("{at} has {n} {of}, outside 1..={MAX_ELEMENTS}");
            Violation::new(ViolationKind::Type, m)
        })
    };
    match (contract.shape, value) {
        (Shape::Scalar, Value::Array(_) | Value::Object(_)) => {
            type_error(format!("{what} is not a scalar"))
        }
        (Shape::Scalar, leaf) => check_leaf(contract, leaf, what),
        (Shape::List, Value::Array(items)) => sized(what, items.len(), "elements").or_else(|| {
            let mut leaves = items.iter().enumerate();
            leaves.find_map(|(j, v)| check_leaf(contract, v, &format!("{what}[{j}]")))
        }),
        (Shape::Table, Value::Array(rows)) => sized(what, rows.len(), "rows").or_else(|| {
            rows.iter().enumerate().find_map(|(r, row)| {
                let at = format!("{what}[{r}]");
                let Value::Array(cells) = row else {
                    return type_error(format!("{at} is not a row (a list of scalars)"));
                };
                sized(&at, cells.len(), "cells").or_else(|| {
                    let mut leaves = cells.iter().enumerate();
                    leaves.find_map(|(j, v)| check_leaf(contract, v, &format!("{at}[{j}]")))
                })
            })
        }),
        (Shape::Record, Value::Object(fields)) => {
            sized(what, fields.len(), "fields").or_else(|| {
                fields.iter().find_map(|(name, v)| {
                    let at = format!("{what}.{}", quote(name));
                    match text_problem(name) {
                        Some(why) => type_error(format!("{what} has a field name that {why}")),
                        None => check_leaf(contract, v, &at),
                    }
                })
            })
        }
        (Shape::List | Shape::Table | Shape::Record, _) => {
            type_error(format!("{what} is not a {}", contract.shape.name()))
        }
    }
}

/// Why `s` is not a valid text leaf or record field name: blank, over [`MAX_TEXT_BYTES`],
/// holding `{{` (a slot marker) or a control or format character.
fn text_problem(s: &str) -> Option<String> {
    if s.trim().is_empty() {
        Some("is blank".to_owned())
    } else if s.len() > MAX_TEXT_BYTES {
        Some(format!("is {} bytes, over {MAX_TEXT_BYTES}", s.len()))
    } else if s.contains("{{") {
        Some("contains \"{{\"".to_owned())
    } else if let Some(c) = s.chars().find(|&c| c.is_control() || is_format_char(c)) {
        let code = u32::from(c);
        Some(format!(
            "contains the control or format character U+{code:04X}"
        ))
    } else {
        None
    }
}

/// One scalar leaf: its kind, then its bounds (exact).
fn check_leaf(contract: &Contract, leaf: &Value, what: &str) -> Option<Violation> {
    let kind = contract.kind;
    let shown = || quote(&leaf.to_string());
    let type_error = |why: String| Some(Violation::new(ViolationKind::Type, why));
    let n = match (kind, leaf) {
        (Kind::Text | Kind::Mixed, Value::String(s)) => {
            return text_problem(s).and_then(|why| type_error(format!("{what} {why}")));
        }
        (Kind::Boolean, Value::Bool(_)) | (Kind::Mixed, Value::Number(_)) => return None,
        (Kind::Integer, Value::Number(n)) if integer(n).is_none() => {
            let v = shown();
            return type_error(format!("{what} is {v}, not an integer within ±2^53"));
        }
        (Kind::Integer | Kind::Number | Kind::Money | Kind::Percent, Value::Number(n)) => n,
        _ => {
            let (v, k) = (shown(), kind.name());
            return type_error(format!("{what} is {v}, not of kind {k}"));
        }
    };
    let x = num(n);
    let (bound, side) = match (&contract.min, &contract.max) {
        (Some(min), _) if cmp(x, num(min)) == Some(Ordering::Less) => (min, "below the minimum"),
        (_, Some(max)) if cmp(x, num(max)) == Some(Ordering::Greater) => (max, "above the maximum"),
        _ => return None,
    };
    let m = format!("{what} is {}, {side} {bound}", shown());
    Some(Violation::new(ViolationKind::Range, m))
}

/// `n` as an `i64` when it is a whole number within ±2^53 (`3.0`, `1e2`, `-0` are).
fn integer(n: &Number) -> Option<i64> {
    let max = i64::try_from(MAX_INTEGER).ok()?;
    if let Some(i) = n.as_i64() {
        return (i.unsigned_abs() <= MAX_INTEGER).then_some(i);
    }
    if n.as_u64().is_some() {
        return None; // Above i64::MAX, so beyond 2^53.
    }
    let x = n.as_f64()?;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "x is whole and within ±2^53, where the cast is exact"
    )]
    let whole = (x.fract() == 0.0 && x.abs() <= max as f64).then_some(x as i64);
    whole
}

/// A JSON number, exactly: an integer as written (within `i128`), else its `f64`.
#[derive(Debug, Clone, Copy)]
enum Num {
    Int(i128),
    Float(f64),
}

fn num(n: &Number) -> Num {
    let int = (n.as_i64().map(i128::from)).or_else(|| n.as_u64().map(i128::from));
    int.map_or_else(|| Num::Float(n.as_f64().unwrap_or(f64::NAN)), Num::Int)
}

/// Whether `a` and `b` are the same value: numbers compared exactly by value (`2` is `2.0`,
/// D67 b), arrays and objects element by element, everything else as written.
#[must_use]
pub fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => cmp(num(x), num(y)) == Some(Ordering::Equal),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_value(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| same_value(v, w)))
        }
        _ => a == b,
    }
}

/// Whether two value tuples are the same, slot by slot ([`same_value`]).
#[must_use]
pub fn same_tuple(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_value(x, y))
}

/// The exact order of two numbers (`None` only for a NaN, which no JSON number is).
fn cmp(a: Num, b: Num) -> Option<Ordering> {
    match (a, b) {
        (Num::Int(x), Num::Int(y)) => Some(x.cmp(&y)),
        (Num::Int(x), Num::Float(y)) => int_vs_float(x, y),
        (Num::Float(x), Num::Int(y)) => int_vs_float(y, x).map(Ordering::reverse),
        (Num::Float(x), Num::Float(y)) => x.partial_cmp(&y),
    }
}

/// `i` against `x` without rounding `i` to an `f64`.
fn int_vs_float(i: i128, x: f64) -> Option<Ordering> {
    if !x.is_finite() {
        return x.partial_cmp(&0.0).map(Ordering::reverse);
    }
    let whole = x.trunc();
    #[allow(
        clippy::cast_possible_truncation,
        reason = "saturating: a whole part beyond i128 still orders correctly against any i"
    )]
    let w = whole as i128;
    Some(i.cmp(&w).then_with(|| 0.0_f64.total_cmp(&(x - whole))))
}

/// A numeric scalar slot's value in a condition, a `percent` read as value / 100 (its 33 is
/// 0.33 in a product or a comparison).
#[derive(Debug, Clone)]
struct Operand {
    /// The value exactly, at any number of digits (`at_most`, D74 c).
    exact: Decimal,
    /// The value as `mantissa × 10^exponent`, `None` beyond [`MAX_DIGITS`] significant digits
    /// (`integral_product`, `integral_quotient`).
    decimal: Option<(i128, i32)>,
}

/// `relation` on two passed values' operands. An operand that cannot be read exactly
/// (`None`: a JSON text [`Decimal::parse`] refuses, reachable only with `serde_json`'s
/// `arbitrary_precision`) breaks the condition: fail closed, never skipped.
fn decide(relation: Relation, a: Option<Operand>, b: Option<Operand>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => holds(relation, &a, &b),
        _ => false,
    }
}

/// `value` as an operand of `contract`'s slot; `None` when it is not a number or cannot be
/// read exactly ([`Decimal::parse`]).
fn operand(contract: &Contract, value: &Value) -> Option<Operand> {
    let percent = contract.kind == Kind::Percent;
    let exact = Decimal::parse(value.as_number()?)?.over_100(percent);
    Some(Operand::new(exact))
}

impl Operand {
    fn new(exact: Decimal) -> Self {
        let decimal = exact.bounded();
        Self { exact, decimal }
    }
}

/// A number exactly as JSON writes it (the shortest decimal for a float, so `0.33` is
/// 33 × 10^-2, never the binary `f64` behind it): its sign and `digits × 10^exponent`, the
/// significant digits with no leading or trailing zero (empty for zero, which has no sign).
/// The exponent is held in `i128` so a percent's shift ([`Decimal::over_100`]) never
/// overflows; [`Decimal::from_text`] still reads only a final exponent within `i64`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decimal {
    negative: bool,
    digits: String,
    exponent: i128,
}

impl Decimal {
    /// `n` from its JSON text ([`Decimal::from_text`]).
    fn parse(n: &Number) -> Option<Self> {
        Self::from_text(&n.to_string())
    }

    /// A JSON number's text, read exactly. `None` when the text is not a plain JSON number
    /// (a mantissa other than JSON's `int[.frac]`: digits, no leading zero but a lone `0`,
    /// and at least one digit after a `.`), when its exponent does not fit an `i64`, or when
    /// the final exponent (after moving the point past the fraction and dropping the
    /// trailing zeros) of a non-zero value does not fit an `i64`. `serde_json`'s default
    /// `Number` text (an `i64`, a `u64`, or a float's shortest round trip, exponent within
    /// ±324) always parses; the failures are reachable only with `arbitrary_precision`, and
    /// the caller then breaks the condition ([`decide`]).
    fn from_text(text: &str) -> Option<Self> {
        let (negative, text) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (mantissa, exponent) = match text.split_once(['e', 'E']) {
            Some((m, e)) => (m, e.parse::<i64>().ok()?),
            None => (text, 0),
        };
        let (int, frac) = match mantissa.split_once('.') {
            Some((_, "")) => return None,
            Some(parts) => parts,
            None => (mantissa, ""),
        };
        let leading_zero = int.len() > 1 && int.starts_with('0');
        if int.is_empty()
            || leading_zero
            || !(int.bytes().chain(frac.bytes())).all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let digits = format!("{int}{frac}");
        let kept = digits.trim_end_matches('0');
        let significant = kept.trim_start_matches('0');
        if significant.is_empty() {
            return Some(Self::zero());
        }
        // In `i128` (lengths are far below 2^64), checked once: only the final exponent must
        // fit an `i64`, not a step (`1.0e-9223372036854775808` is `1e-9223372036854775808`).
        let shift = i128::try_from(digits.len() - kept.len()).ok()?;
        let frac_len = i128::try_from(frac.len()).ok()?;
        let exponent = i128::from(exponent) - frac_len + shift;
        if i64::try_from(exponent).is_err() {
            return None;
        }
        Some(Self {
            negative,
            digits: significant.to_owned(),
            exponent,
        })
    }

    fn zero() -> Self {
        Self {
            negative: false,
            digits: String::new(),
            exponent: 0,
        }
    }

    /// The same divided by 100 when `percent` (a zero too: its exponent is then -2, which the
    /// integral relations' powers of ten see, as before D74; the order ignores it). In the
    /// `i128` exponent, so a percent at `i64::MIN` still reads (Codex r2 B1).
    fn over_100(mut self, percent: bool) -> Self {
        if percent {
            self.exponent -= 2;
        }
        self
    }

    /// As `mantissa × 10^exponent` in `i128` and `i32`; `None` beyond [`MAX_DIGITS`]
    /// significant digits or an `i32` exponent.
    fn bounded(&self) -> Option<(i128, i32)> {
        if self.digits.is_empty() {
            return Some((0, i32::try_from(self.exponent).ok()?));
        }
        if self.digits.len() > MAX_DIGITS {
            return None;
        }
        let m: i128 = self.digits.parse().ok()?;
        let e = i32::try_from(self.exponent).ok()?;
        Some((if self.negative { -m } else { m }, e))
    }

    /// The exact order of the two values, at any number of digits and any exponent gap.
    fn order(&self, other: &Self) -> Ordering {
        let sign = |d: &Self| match (d.digits.is_empty(), d.negative) {
            (true, _) => 0_i8,
            (false, true) => -1,
            (false, false) => 1,
        };
        let (sa, sb) = (sign(self), sign(other));
        if sa != sb || sa == 0 {
            return sa.cmp(&sb);
        }
        // Same sign, both non-zero: the place of the leading digit, then the digits from it
        // (no trailing zeros, so a longer run that starts with the shorter one is larger).
        // The exponent is within `i64` (less 2) and `len` at most a JSON number's length, so
        // `i128` holds the sum.
        let lead = |d: &Self| d.exponent + d.digits.len() as i128;
        let magnitude = lead(self)
            .cmp(&lead(other))
            .then_with(|| self.digits.cmp(&other.digits));
        if sa < 0 {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
}

/// 10^k as an `i128`, if it fits.
fn pow10(k: i32) -> Option<i128> {
    10_i128.checked_pow(u32::try_from(k).ok()?)
}

/// Whether `relation(a, b)` holds, decided exactly. `at_most` compares the decimals JSON
/// writes (a percent as value / 100) at any number of digits (D74 c, amending D67 a's
/// `f64` products). A product or quotient is whole when its decimal fraction divides out
/// ([`Decimal::bounded`]); more than [`MAX_DIGITS`] significant digits in an operand, or an
/// overflow, breaks the condition, as does a zero divisor.
fn holds(relation: Relation, a: &Operand, b: &Operand) -> bool {
    if relation == Relation::AtMost {
        return a.exact.order(&b.exact) != Ordering::Greater;
    }
    let (Some((ma, ea)), Some((mb, eb))) = (a.decimal, b.decimal) else {
        return false;
    };
    let divides = |n: Option<i128>, d: Option<i128>| matches!((n, d), (Some(n), Some(d)) if n.checked_rem(d) == Some(0));
    if relation == Relation::IntegralQuotient {
        if mb == 0 {
            return false;
        }
        // a / b = (ma / mb) × 10^k.
        let Some(k) = ea.checked_sub(eb) else {
            return false;
        };
        return if k >= 0 {
            divides(pow10(k).and_then(|p| ma.checked_mul(p)), Some(mb))
        } else {
            ma == 0 || divides(Some(ma), pow10(-k).and_then(|p| mb.checked_mul(p)))
        };
    }
    // a × b = ma × mb × 10^(ea + eb).
    let (Some(m), Some(e)) = (ma.checked_mul(mb), ea.checked_add(eb)) else {
        return false;
    };
    m == 0 || e >= 0 || divides(Some(m), e.checked_neg().and_then(pow10))
}

/// How a problem names condition `i` (from 0): `condition 1 integral_product({{1}}, {{2}})`.
fn condition_name(i: usize, condition: &Condition) -> String {
    let (number, relation) = (i + 1, condition.relation.name());
    let (first, second) = (condition.first, condition.second);
    format!("condition {number} {relation}({{{{{first}}}}}, {{{{{second}}}}})")
}

/// Why `condition` cannot be evaluated on `contracts`: a slot outside `1..=n`, or one that is
/// not a numeric scalar.
fn slot_problem(contracts: &Contracts, condition: &Condition) -> Option<String> {
    let n = contracts.parameters.len();
    [condition.first, condition.second]
        .into_iter()
        .find_map(
            |k| match k.checked_sub(1).and_then(|at| contracts.parameters.get(at)) {
                None => Some(format!("names slot {{{{{k}}}}}, outside 1..={n}")),
                Some(c) if !c.kind.is_numeric() || c.shape != Shape::Scalar => Some(format!(
                    "names slot {{{{{k}}}}}, which is not a numeric scalar"
                )),
                Some(_) => None,
            },
        )
}

impl Contracts {
    /// The rules on the contracts alone (D67 a, B2, B4): bounds only on numeric kinds and
    /// `min ≤ max` (exact), `mixed` only for a list, table or record, at most
    /// [`MAX_CONDITIONS`] conditions, each on two numeric scalar slots in `1..=n`; the answer's
    /// contract too. What a loader can re-check with no seed values and no Phase 1.
    #[must_use]
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for (i, contract) in self.parameters.iter().enumerate() {
            let what = format!("parameter {{{{{}}}}}", i + 1);
            problems.extend(contract_problems(contract, &what));
        }
        let n = self.conditions.len();
        if n > MAX_CONDITIONS {
            problems.push(format!(
                "there are {n} conditions, more than the cap of {MAX_CONDITIONS}"
            ));
        }
        for (i, condition) in self.conditions.iter().enumerate() {
            if let Some(problem) = slot_problem(self, condition) {
                problems.push(format!("{} {problem}", condition_name(i, condition)));
            }
        }
        problems.extend(contract_problems(&self.answer, "the answer"));
        problems
    }
}

/// One contract's own rules: bounds only on numeric kinds, `min ≤ max`, `mixed` not scalar.
fn contract_problems(c: &Contract, what: &str) -> Vec<String> {
    let mut problems = Vec::new();
    if c.kind == Kind::Mixed && c.shape == Shape::Scalar {
        problems.push(format!(
            "{what} has kind mixed, which is only for a list, table or record"
        ));
    }
    if !c.kind.is_numeric() {
        let set: Vec<&str> = [("min", &c.min), ("max", &c.max)]
            .into_iter()
            .filter_map(|(name, b)| b.is_some().then_some(name))
            .collect();
        if !set.is_empty() {
            let (k, set) = (c.kind.name(), set.join(" and "));
            problems.push(format!(
                "{what} has {set}, but kind {k} has no bounds: write null"
            ));
        }
    } else if let (Some(min), Some(max)) = (&c.min, &c.max)
        && cmp(num(min), num(max)) == Some(Ordering::Greater)
    {
        problems.push(format!("{what} min {min} is greater than its max {max}"));
    }
    problems
}

/// Phase 3's rules for `contracts` (D67 a, B2), given the parameters they describe and Phase
/// 1's `isolation`: one contract per parameter and [`Contracts::problems`]; then the seed values
/// pass [`check`] (so a seed outside its own bounds, or one breaking a condition, is a problem);
/// and a numeric answer contract fits Phase 1's expected output read by D37's numeral rules
/// ([`expected_output_problem`]).
pub fn contracts(c: &Contracts, p: &Parameters, isolation: &Isolation) -> Vec<String> {
    let n = p.parameters.len();
    if c.parameters.len() != n {
        let m = c.parameters.len();
        return vec![format!(
            "there are {m} parameter contracts for {n} parameters"
        )];
    }
    let mut problems = c.problems();
    if problems.is_empty() {
        let seeds: Vec<&Value> = p.parameters.iter().map(|p| &p.value).collect();
        let seed = |v: Violation| format!("seed value: {v}; a seed value must fit its contract");
        let broken = check(c, &seeds);
        let fits = broken.is_empty();
        problems.extend(broken.into_iter().map(seed));
        if fits {
            problems.extend(mixed_seed_problems(c, &seeds));
        }
        if c.answer.kind.is_numeric() {
            problems.extend(expected_output_problem(
                &c.answer,
                &isolation.expected_output,
            ));
        }
    }
    problems
}

/// A `mixed` contract whose seed (`seeds`, slot order) holds no number leaf or no text leaf (then
/// one kind would do): a Phase 3 problem (B1 amended; security R2-N2), and the loader's rule for
/// a saved entry's Stage 1 tuple (D67 b).
pub(crate) fn mixed_seed_problems(c: &Contracts, seeds: &[&Value]) -> Vec<String> {
    fn leaves(v: &Value) -> Vec<&Value> {
        match v {
            Value::Array(items) => items.iter().flat_map(leaves).collect(),
            Value::Object(fields) => fields.values().collect(),
            leaf => vec![leaf],
        }
    }
    (c.parameters.iter().zip(seeds).enumerate())
        .filter(|(_, (contract, _))| contract.kind == Kind::Mixed)
        .filter_map(|(i, (_, seed))| {
            let leaves = leaves(seed);
            let number = leaves.iter().any(|v| v.is_number());
            let text = leaves.iter().any(|v| v.is_string());
            (!(number && text)).then(|| {
                format!(
                    "parameter {{{{{}}}}} has kind mixed, but its value does not hold both a \
                     number and a text: use the one kind its elements share",
                    i + 1
                )
            })
        })
        .collect()
}

/// A numeric answer contract against Phase 1's expected output (D37's numerals): it must hold a
/// numeral, every numeral must be finite and within the answer's bounds (exact), and an integer
/// answer must read as whole numerals within ±2^53, not as a fraction (`3/4`, `½`).
fn expected_output_problem(answer: &Contract, expected: &str) -> Option<String> {
    let found = numerals(expected);
    let shown = quote(expected);
    let k = answer.kind.name();
    if answer.kind == Kind::Integer && has_fraction(expected) {
        return Some(format!(
            "the answer has kind integer, but Phase 1's expected output {shown} reads as a \
             fraction"
        ));
    }
    if found.is_empty() {
        return Some(format!(
            "the answer has kind {k}, but Phase 1's expected output {shown} holds no number"
        ));
    }
    let breaks = found.iter().find(|n| {
        let whole = (n.exact).is_some_and(|i| i.unsigned_abs() <= u128::from(MAX_INTEGER));
        let x = n.exact.map_or(Num::Float(n.value), Num::Int);
        let below = (answer.min.as_ref()).is_some_and(|m| cmp(x, num(m)) == Some(Ordering::Less));
        let above =
            (answer.max.as_ref()).is_some_and(|m| cmp(x, num(m)) == Some(Ordering::Greater));
        !n.value.is_finite() || (answer.kind == Kind::Integer && !whole) || below || above
    })?;
    let v = breaks.value;
    Some(format!(
        "the answer contract does not fit Phase 1's expected output {shown}: its number {v} \
         breaks the answer's kind or bounds"
    ))
}

/// Whether `text` writes a fraction: a `/` or `⁄` between digits (spaces allowed), or a
/// vulgar fraction character (`½`).
fn has_fraction(text: &str) -> bool {
    let vulgar = |c: char| matches!(c, '\u{BC}'..='\u{BE}' | '\u{2150}'..='\u{215E}');
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let solid = |c: &char| !c.is_whitespace();
    text.chars().any(vulgar)
        || text.char_indices().any(|(i, c)| {
            matches!(c, '/' | '\u{2044}')
                && digit(text[..i].chars().rev().find(solid))
                && digit(text[i + c.len_utf8()..].chars().find(solid))
        })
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

/// A [`ConditionReply`]'s name and slot numbers, checked (their range is
/// [`Contracts::problems`]'). A slot number may be spelled `1.0`.
fn condition(i: usize, c: &ConditionReply, problems: &mut Vec<String>) -> Option<Condition> {
    let what = format!("condition {}", i + 1);
    let name = format!("{what} name");
    let relation = named(&Relation::ALL, Relation::name, &c.name, &name, problems);
    let mut slot = |n: &Number| {
        let whole = integer(n).and_then(|k| usize::try_from(k).ok());
        if whole.is_none() {
            problems.push(format!("{what} slot {n} is not a slot number (1, 2, …)"));
        }
        whole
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
mod reviewer_tests;
#[cfg(test)]
mod tests;

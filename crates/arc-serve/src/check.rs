//! The checks between IS2 and serving (D67 c): T's values against the entry's contracts (D3),
//! the coverage label (D6), the render cap (D5), value accounting (D4), then the answer and the
//! acceptance. The typestates [`Checked`] → [`Answered`] → [`ServedAnswer`] have private fields
//! and are made only here, so no code path can serve an answer that skipped a check (D7):
//!
//! ```compile_fail,E0451
//! fn forge(answer: serde_json::Value, checked: arc_serve::Checked) -> arc_serve::ServedAnswer {
//!     arc_serve::ServedAnswer { answer, checked }
//! }
//! ```

use std::sync::Arc;

use arc_build::validate::contract::{self, ViolationKind, same_tuple};
use arc_build::{Contract, EntryRecord, Shape};
use arc_core::{Outputs, Value};

use crate::Reason;
use crate::account::{account, text_leaf_refused};
use crate::error::escaped;
use crate::render::{render, same_text};

/// Most bytes of the answer value's JSON (E3); the build checks the root's seed answer with the
/// same rule ([`contract::check_answer`], D72 a).
pub use arc_build::validate::contract::MAX_ANSWER_BYTES;

/// Whether the value tuple was tested at build (D6). Reported and logged; never a miss by
/// itself, except on an entry with `other_conditions` (D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Equal (numbers by value) to one of the entry's tested tuples.
    Witnessed,
    /// Not one of them (user E4: served, labelled).
    Extrapolated,
}

/// D4's counts: how many numbers the question holds and how many of them were words, and the
/// partnerless numbers on each side (text leaves missing from the question count as
/// `not_in_question`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Accounting {
    /// Numbers of the question (numerals, number words, unread numeric tokens).
    pub question_numbers: usize,
    /// How many of them were number words (in the table or not).
    pub number_words: usize,
    /// Question numbers with no partner in the rendering.
    pub unexplained: usize,
    /// Rendering numbers with no partner in the question, plus missing text leaves.
    pub not_in_question: usize,
}

/// One value's results, for the log (spec F1): D3 (its own contract and D4/D5's text and
/// table rules; a broken condition shows only in the reason) and D4 (all its leaves partnered
/// in the question; `None` when D4 did not run).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueCheck {
    /// Whether the value passed D3.
    pub d3: bool,
    /// Whether the value passed D4, when D4 ran.
    pub d4: Option<bool>,
}

/// A refusal: the reason, D4's counts when accounting ran, and per value its results (slot
/// order; filled by every refusal of [`check`], empty only for the answer and acceptance
/// refusals of [`Checked::answer`] and [`crate::equivalence`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    /// Why the question goes to S.
    pub reason: Reason,
    /// D4's counts, when D4 ran.
    pub accounting: Option<Accounting>,
    /// Per value, what passed.
    pub values: Vec<ValueCheck>,
    /// For `cache-fault`, the cause for the serve's log (08f): the host fault's text, escaped
    /// and at most [`MAX_FAULT_DETAIL`] bytes. `None` for every other reason. It can carry
    /// question values through the guest, so the log writes it only as raw text (F2).
    pub detail: Option<String>,
    /// For `cache-fault`, the fault's class (`trap`, `fuel`, `time`, ...): fixed text the
    /// non-raw record names instead of [`Fallback::detail`] (M5/08f2). `None` otherwise.
    pub fault: Option<FaultClass>,
    /// For `not-equivalent` and `equivalence-uncertain`, the differences T listed (E4; at
    /// most a 4 KiB reply): raw text, logged only with the setting (F2).
    pub differences: Vec<String>,
    /// D6's label, when [`check`] settled it before refusing (the conditions, the render cap
    /// or value accounting refused); `None` otherwise (M5/08f2, the serve record).
    pub coverage: Option<Coverage>,
}

/// A `cache-fault`'s class (M5/08f2): what the non-raw serve record names instead of the
/// fault's text, which can carry question values through the guest (F2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FaultClass {
    /// The guest trapped.
    Trap,
    /// Out of fuel.
    Fuel,
    /// The guest time budget ran out.
    Time,
    /// A memory or table limit.
    ResourceLimit,
    /// Instantiation failed.
    Instantiate,
    /// Another dispatch failure.
    Exec,
    /// A build or load failure.
    Build,
    /// The registry (embedding) failed.
    Registry,
    /// The narration check could not run.
    Narration,
    /// The dispatch `Context` could not be made.
    Context,
    /// A blocking host task failed.
    Task,
    /// The root's outputs are not an object.
    Outputs,
    /// Any other host fault.
    Host,
}

impl FaultClass {
    /// The class's kebab-case code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Trap => "trap",
            Self::Fuel => "fuel",
            Self::Time => "time",
            Self::ResourceLimit => "resource-limit",
            Self::Instantiate => "instantiate",
            Self::Exec => "exec",
            Self::Build => "build",
            Self::Registry => "registry",
            Self::Narration => "narration",
            Self::Context => "context",
            Self::Task => "task",
            Self::Outputs => "outputs",
            Self::Host => "host",
        }
    }
}

/// Most bytes of [`Fallback::detail`].
pub const MAX_FAULT_DETAIL: usize = 1024;

impl Fallback {
    /// `cache-fault` of class `class` with its cause `fault` kept, escaped and bounded, as
    /// [`Fallback::detail`].
    pub(crate) fn cache_fault(class: FaultClass, fault: &dyn std::fmt::Display) -> Self {
        Self {
            detail: Some(escaped(&fault.to_string(), MAX_FAULT_DETAIL)),
            fault: Some(class),
            ..Reason::CacheFault.into()
        }
    }
}

impl From<Reason> for Fallback {
    fn from(reason: Reason) -> Self {
        Self {
            reason,
            accounting: None,
            values: Vec::new(),
            detail: None,
            fault: None,
            differences: Vec::new(),
            coverage: None,
        }
    }
}

/// T's equivalence verdict on the question and the rendering (E4). Crate-private: only
/// [`crate::equivalence`] makes one, from T's parsed reply on an [`Answered`]'s own question,
/// and applies it to that same [`Answered`] (r3, item 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Equivalence(Verdict);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// `{"same_question": true, "differences": []}`.
    Same,
    /// `same_question: false`.
    Different,
    /// Anything else (differences listed, invalid, truncated or refused).
    Uncertain,
}

impl Equivalence {
    pub(crate) const SAME: Self = Self(Verdict::Same);
    pub(crate) const DIFFERENT: Self = Self(Verdict::Different);
    pub(crate) const UNCERTAIN: Self = Self(Verdict::Uncertain);
}

/// Values that passed D3–D5 and D4 for one entry and one question: what IS3 may dispatch.
#[derive(Debug, Clone)]
pub struct Checked {
    entry: Arc<EntryRecord>,
    /// The question the values were extracted from and checked against (D4): the one T's
    /// equivalence call judges.
    question: String,
    values: Vec<Value>,
    coverage: Coverage,
    rendered: String,
    fast_accept: bool,
    accounting: Accounting,
}

fn reason_of(kind: ViolationKind) -> Reason {
    match kind {
        ViolationKind::Type => Reason::ValueType,
        ViolationKind::Range => Reason::ValueRange,
        ViolationKind::Condition => Reason::Condition,
    }
}

/// Whether `f` holds for a text leaf of `value` (at most two levels after the contract check).
fn any_text(value: &Value, f: fn(&str) -> bool) -> bool {
    match value {
        Value::String(s) => f(s),
        Value::Array(items) => items.iter().any(|v| any_text(v, f)),
        Value::Object(fields) => fields.values().any(|v| any_text(v, f)),
        _ => false,
    }
}

/// The first rule one value breaks: its contract (B4), a text leaf that could carry part of
/// the question (D4), a table that is not rectangular with the seed's column count (D5).
fn value_problem(contract: &Contract, value: &Value, seed: Option<&Value>) -> Option<Reason> {
    if let Some(v) = contract::check_value(contract, value, "the value") {
        return Some(reason_of(v.kind));
    }
    let width = |table: &Value| Some(table.as_array()?.first()?.as_array()?.len());
    let own = width(value);
    let mut rows = value.as_array().into_iter().flatten();
    let ragged = contract.shape == Shape::Table
        && (rows.any(|row| row.as_array().map(Vec::len) != own)
            || seed.and_then(width).is_some_and(|w| Some(w) != own));
    (any_text(value, text_leaf_refused) || ragged).then_some(Reason::ValueType)
}

/// Whether one tested tuple holds, at every slot where `values` holds text, the same text
/// (by value; D5 amended in round 3). One tuple for all text slots, so two text slots cannot
/// combine values witnessed by different tuples; with no text slot, true. No lexical test of
/// a text value decides the fast accept: a text slot can absorb any clause of the question
/// (`Tom-who-ate-them`, a clause in a script written without spaces, two slots joined by `-`),
/// and then the rendering equals the question by construction. Only values the build ran the
/// root on skip T's equivalence call; a new name costs one call.
fn texts_witnessed(entry: &EntryRecord, values: &[Value]) -> bool {
    let texts: Vec<(usize, &Value)> = (values.iter().enumerate())
        .filter(|(_, v)| v.is_string())
        .collect();
    texts.is_empty()
        || (entry.tested.iter()).any(|t| texts.iter().all(|&(k, v)| t.get(k) == Some(v)))
}

/// The checks after IS2 (D67 c), in order, each failure a [`Fallback`]: `outputs` (T's payload,
/// keyed by parameter description) value by value through arc-build's contract check, D4's
/// text rule and D5's table rule, then the entry's conditions (D3: `value-type`, `value-range`,
/// `condition`; integer leaves canonicalised); the coverage label (D6); an entry with
/// `other_conditions` serves only witnessed tuples (`unchecked-condition`); the render cap
/// `max_query_bytes` (D5, `render-too-large`); value accounting (D4: `value-not-in-question`
/// first, then `unexplained-number`). The fast accept is taken only when every slot is a
/// scalar, the text values taken together equal the text values at the same slots of one
/// tested tuple (no text slot: always), and the rendering equals the question exactly apart from
/// leading and trailing whitespace (D5 amended in round 3; D68 e). T is never re-asked.
pub fn check(
    entry: &Arc<EntryRecord>,
    question: &str,
    mut outputs: Outputs,
    max_query_bytes: usize,
) -> Result<Checked, Fallback> {
    let contracts = &entry.contracts;
    let mut values: Vec<Value> = (entry.parameters.iter())
        .map(|p| outputs.remove(&p.description).unwrap_or(Value::Null))
        .collect();
    let seed = entry.tested.first();
    let problems: Vec<Option<Reason>> = (contracts.parameters.iter().zip(&values).enumerate())
        .map(|(k, (c, v))| value_problem(c, v, seed.and_then(|t| t.get(k))))
        .collect();
    let refuse = |reason, accounting, d4: Option<&[bool]>| Fallback {
        reason,
        accounting,
        detail: None,
        fault: None,
        differences: Vec::new(),
        coverage: None,
        values: (problems.iter().enumerate())
            .map(|(k, p)| ValueCheck {
                d3: p.is_none(),
                d4: d4.and_then(|d| d.get(k).copied()),
            })
            .collect(),
    };
    if let Some(&reason) = problems.iter().flatten().next() {
        return Err(refuse(reason, None, None));
    }
    // Arity and the conditions (each value already passed its own contract).
    let refs: Vec<&Value> = values.iter().collect();
    if let Some(v) = contract::check(contracts, &refs).first() {
        return Err(refuse(reason_of(v.kind), None, None));
    }
    for (c, v) in contracts.parameters.iter().zip(&mut values) {
        contract::canonicalize(c, v);
    }
    let coverage = if entry.tested.iter().any(|t| same_tuple(t, &values)) {
        Coverage::Witnessed
    } else {
        Coverage::Extrapolated
    };
    // Every refusal from here on keeps the label it was settled with.
    let refuse = |reason, accounting, d4: Option<&[bool]>| Fallback {
        coverage: Some(coverage),
        ..refuse(reason, accounting, d4)
    };
    if contracts.other_conditions && coverage == Coverage::Extrapolated {
        return Err(refuse(Reason::UncheckedCondition, None, None));
    }
    let rendering = render(&entry.template, &values, max_query_bytes)
        .map_err(|reason| refuse(reason, None, None))?;
    let (accounting, found) = account(question, &rendering, values.len());
    for (count, reason) in [
        (accounting.not_in_question, Reason::ValueNotInQuestion),
        (accounting.unexplained, Reason::UnexplainedNumber),
    ] {
        if count > 0 {
            return Err(refuse(reason, Some(accounting), Some(&found)));
        }
    }
    let scalars = contracts
        .parameters
        .iter()
        .all(|c| c.shape == Shape::Scalar);
    let fast_accept =
        scalars && texts_witnessed(entry, &values) && same_text(&rendering.text, question);
    let rendered = rendering.text;
    Ok(Checked {
        entry: Arc::clone(entry),
        question: question.to_owned(),
        values,
        coverage,
        rendered,
        fast_accept,
        accounting,
    })
}

/// Tests only: `values` as checked for `entry` and `question` without D3–D5 or D4 (a
/// dispatch test's raw guest input), extrapolated, no fast accept.
#[cfg(test)]
pub(crate) fn checked_for_tests(
    entry: &Arc<EntryRecord>,
    question: &str,
    values: Vec<Value>,
) -> Checked {
    Checked {
        entry: Arc::clone(entry),
        question: question.to_owned(),
        values,
        coverage: Coverage::Extrapolated,
        rendered: question.to_owned(),
        fast_accept: false,
        accounting: Accounting::default(),
    }
}

impl Checked {
    /// The matched entry.
    pub fn entry(&self) -> &Arc<EntryRecord> {
        &self.entry
    }

    /// The question the values were checked against (D4), what T's equivalence call judges.
    pub fn question(&self) -> &str {
        &self.question
    }

    /// The checked values, in slot order (integer leaves canonical): what IS3 dispatches.
    pub fn values(&self) -> &[Value] {
        &self.values
    }

    /// Witnessed or extrapolated (D6).
    pub fn coverage(&self) -> Coverage {
        self.coverage
    }

    /// The template rendered with the values (D5), what T's equivalence call compares.
    pub fn rendered(&self) -> &str {
        &self.rendered
    }

    /// Whether every slot is a scalar, the text values taken together are those of one tested
    /// tuple at the same slots, and the rendering equals the question exactly apart from leading
    /// and trailing whitespace (D5 amended in round 3; D68 e): no equivalence call.
    pub fn fast_accept(&self) -> bool {
        self.fast_accept
    }

    /// D4's counts.
    pub fn accounting(&self) -> Accounting {
        self.accounting
    }

    /// The answer check on the root's outputs (E3's answer part): the entry's single answer
    /// output must be among `outputs` (`answer-missing`), its JSON at most
    /// [`MAX_ANSWER_BYTES`] and its value within the entry's answer contract, kind and bounds
    /// (`answer-kind`: [`contract::check_answer`], the rule the build also applies to the
    /// root's seed answer, D72 a). An `integer` answer is kept canonical (`8.0` → `8`).
    pub fn answer(self, outputs: &Outputs) -> Result<Answered, Fallback> {
        let found = (self.entry.answer_output.as_deref()).and_then(|name| outputs.get(name));
        let Some(answer) = found else {
            return Err(Reason::AnswerMissing.into());
        };
        let answer_contract = &self.entry.contracts.answer;
        if contract::check_answer(answer_contract, answer).is_some() {
            return Err(Reason::AnswerKind.into());
        }
        let mut answer = answer.clone();
        contract::canonicalize(answer_contract, &mut answer);
        Ok(Answered {
            answer,
            checked: self,
        })
    }
}

/// A checked question whose root produced an answer that fits the answer contract; serving it
/// needs the fast accept or T's `Same` verdict on its own question ([`crate::equivalence`],
/// the only way to accept it outside this crate):
///
/// ```compile_fail,E0624
/// fn f(a: arc_serve::Answered) {
///     let _ = a.accept(None);
/// }
/// ```
#[derive(Debug, Clone)]
pub struct Answered {
    checked: Checked,
    answer: Value,
}

impl Answered {
    /// The checks it passed (`checked().fast_accept()` says whether a verdict is needed).
    pub fn checked(&self) -> &Checked {
        &self.checked
    }

    /// The acceptance (user E2): the fast accept, or else T's verdict `Same`; `Different` →
    /// `not-equivalent`, `Uncertain` or no verdict → `equivalence-uncertain`.
    pub(crate) fn accept(self, verdict: Option<Equivalence>) -> Result<ServedAnswer, Fallback> {
        match (self.checked.fast_accept, verdict.map(|v| v.0)) {
            (true, _) | (false, Some(Verdict::Same)) => Ok(ServedAnswer {
                answer: self.answer,
                checked: self.checked,
            }),
            (false, Some(Verdict::Different)) => Err(Reason::NotEquivalent.into()),
            (false, Some(Verdict::Uncertain) | None) => Err(Reason::EquivalenceUncertain.into()),
        }
    }
}

/// An answer that passed every check (D7): only the acceptance step ([`crate::equivalence`]) makes one.
#[derive(Debug, Clone)]
pub struct ServedAnswer {
    answer: Value,
    checked: Checked,
}

impl ServedAnswer {
    /// The answer output's value (canonical for an `integer` answer).
    pub fn answer(&self) -> &Value {
        &self.answer
    }

    /// The checks it passed (entry, values, coverage, rendering).
    pub fn checked(&self) -> &Checked {
        &self.checked
    }
}

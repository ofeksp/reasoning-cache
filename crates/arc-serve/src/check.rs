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
use arc_build::{Contracts, EntryRecord};
use arc_core::{Outputs, Value};

use crate::Reason;
use crate::account::account;
use crate::render::{fast_accept, render};

/// Most bytes of the answer value's JSON (E3).
pub const MAX_ANSWER_BYTES: usize = 1024;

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
    /// Numbers of the question (numerals and words).
    pub question_numbers: usize,
    /// How many of them were number words.
    pub number_words: usize,
    /// Question numbers with no partner in the rendering.
    pub unexplained: usize,
    /// Rendering numbers with no partner in the question, plus missing text leaves.
    pub not_in_question: usize,
}

/// A refusal: the reason, and D4's counts when accounting ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fallback {
    /// Why the question goes to S.
    pub reason: Reason,
    /// D4's counts, when D4 ran.
    pub accounting: Option<Accounting>,
}

impl From<Reason> for Fallback {
    fn from(reason: Reason) -> Self {
        Self {
            reason,
            accounting: None,
        }
    }
}

/// T's equivalence verdict on the question and the rendering (E4), as `serve()` read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Equivalence {
    /// `{"same_question": true, "differences": []}`.
    Same,
    /// `same_question: false`.
    Different,
    /// Anything else (differences listed, invalid, truncated or refused).
    Uncertain,
}

/// Values that passed D3–D5 and D4 for one entry and one question: what IS3 may dispatch.
#[derive(Debug, Clone)]
pub struct Checked {
    entry: Arc<EntryRecord>,
    values: Vec<Value>,
    coverage: Coverage,
    rendered: String,
    fast_accept: bool,
    accounting: Accounting,
}

/// The checks after IS2 (D67 c), in order, each failure a [`Fallback`]: `outputs` (T's payload,
/// keyed by parameter description) through arc-build's contract check (D3: `value-type`,
/// `value-range`, `condition`; integer leaves canonicalised); the coverage label (D6); an entry
/// with `other_conditions` serves only witnessed tuples (`unchecked-condition`); the render cap
/// `max_query_bytes` (D5, `render-too-large`); value accounting (D4: `value-not-in-question`
/// first, then `unexplained-number`). T is never re-asked.
pub fn check(
    entry: &Arc<EntryRecord>,
    question: &str,
    mut outputs: Outputs,
    max_query_bytes: usize,
) -> Result<Checked, Fallback> {
    let descriptions: Vec<&str> = (entry.parameters.iter())
        .map(|p| p.description.as_str())
        .collect();
    let violations = contract::check_outputs(&entry.contracts, &descriptions, &mut outputs);
    if let Some(v) = violations.first() {
        return Err(Fallback::from(match v.kind {
            ViolationKind::Type => Reason::ValueType,
            ViolationKind::Range => Reason::ValueRange,
            ViolationKind::Condition => Reason::Condition,
        }));
    }
    let values: Vec<Value> = (descriptions.iter())
        .map(|d| outputs.remove(*d).unwrap_or(Value::Null))
        .collect();
    let coverage = if entry.tested.iter().any(|t| same_tuple(t, &values)) {
        Coverage::Witnessed
    } else {
        Coverage::Extrapolated
    };
    if entry.contracts.other_conditions && coverage == Coverage::Extrapolated {
        return Err(Reason::UncheckedCondition.into());
    }
    let rendering = render(&entry.template, &values, max_query_bytes)?;
    let accounting = account(question, &rendering);
    let refuse = |reason| Fallback {
        reason,
        accounting: Some(accounting),
    };
    if accounting.not_in_question > 0 {
        return Err(refuse(Reason::ValueNotInQuestion));
    }
    if accounting.unexplained > 0 {
        return Err(refuse(Reason::UnexplainedNumber));
    }
    Ok(Checked {
        entry: Arc::clone(entry),
        fast_accept: fast_accept(&rendering.text, question),
        rendered: rendering.text,
        values,
        coverage,
        accounting,
    })
}

impl Checked {
    /// The matched entry.
    pub fn entry(&self) -> &Arc<EntryRecord> {
        &self.entry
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

    /// Whether the rendering equals the question up to whitespace (D5): no equivalence call.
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
    /// (`answer-kind`).
    pub fn answer(self, outputs: &Outputs) -> Result<Answered, Fallback> {
        let found = (self.entry.answer_output.as_deref()).and_then(|name| outputs.get(name));
        let Some(answer) = found else {
            return Err(Reason::AnswerMissing.into());
        };
        let answer_contract = &self.entry.contracts.answer;
        let alone = Contracts {
            parameters: vec![answer_contract.clone()],
            answer: answer_contract.clone(),
            conditions: Vec::new(),
            other_conditions: false,
        };
        if answer.to_string().len() > MAX_ANSWER_BYTES
            || !contract::check(&alone, &[answer]).is_empty()
        {
            return Err(Reason::AnswerKind.into());
        }
        Ok(Answered {
            answer: answer.clone(),
            checked: self,
        })
    }
}

/// A checked question whose root produced an answer that fits the answer contract; serving it
/// needs the fast accept or T's `Same` verdict.
#[derive(Debug, Clone)]
pub struct Answered {
    checked: Checked,
    answer: Value,
}

impl Answered {
    /// The checks it passed.
    pub fn checked(&self) -> &Checked {
        &self.checked
    }

    /// Whether the fast accept holds, so no equivalence call is needed.
    pub fn needs_equivalence(&self) -> bool {
        !self.checked.fast_accept
    }

    /// The acceptance (user E2): the fast accept, or else T's verdict `Same`; `Different` →
    /// `not-equivalent`, `Uncertain` or no verdict → `equivalence-uncertain`.
    pub fn accept(self, verdict: Option<Equivalence>) -> Result<ServedAnswer, Fallback> {
        match (self.checked.fast_accept, verdict) {
            (true, _) | (false, Some(Equivalence::Same)) => Ok(ServedAnswer {
                answer: self.answer,
                checked: self.checked,
            }),
            (false, Some(Equivalence::Different)) => Err(Reason::NotEquivalent.into()),
            (false, Some(Equivalence::Uncertain) | None) => {
                Err(Reason::EquivalenceUncertain.into())
            }
        }
    }
}

/// An answer that passed every check (D7): only [`Answered::accept`] makes one.
#[derive(Debug, Clone)]
pub struct ServedAnswer {
    answer: Value,
    checked: Checked,
}

impl ServedAnswer {
    /// The answer output's value.
    pub fn answer(&self) -> &Value {
        &self.answer
    }

    /// The checks it passed (entry, values, coverage, rendering).
    pub fn checked(&self) -> &Checked {
        &self.checked
    }
}

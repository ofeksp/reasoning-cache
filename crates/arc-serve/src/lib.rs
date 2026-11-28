//! Invocation of a built cache (paper §2.2.2 IS1–IS4, Figure 1's `serve`): the model-free core
//! that decides whether a cache answer may be served (D67 c).
//!
//! The paper's `serve` tries the cache first and falls back to the source model S on a miss or
//! a `CacheInvocationError`. It gives no threshold, margin, value check or answer check: all of
//! that is this project's policy (D67), and every refusal here is a [`Reason`] that sends the
//! question to S.
//!
//! - **IS1** ([`score_keys`], [`Scores::select`]): the question is scored against every entry
//!   key (the template and the seed query of each entry, §2.2.1 registration), keys are
//!   grouped by entry, and the best entry must meet the calibrated threshold and lead every
//!   other entry by the calibrated margin ([`Calibration`], bound to one embedder profile;
//!   D1, D2).
//! - **After IS2** ([`check`]): T's values must fit the entry's contracts (D3), the template
//!   rendered with them must fit `max_query_bytes` (D5) and account for every number of the
//!   question, and the reverse (D4); the tuple is labelled `witnessed` or `extrapolated` (D6).
//! - **After IS3** ([`Checked::answer`], [`equivalence`]): the answer output must exist and
//!   fit the entry's answer contract, and either the question equals the rendering with text
//!   values a tested tuple holds (the fast accept) or T judged them the same question. Only that path makes a
//!   [`ServedAnswer`] (D7).
//!
//! The model calls and the dispatch around that core (D67 d, part 1) are [`extract`] (IS2 at
//! round 0), [`dispatch`] (IS3, then E3's output check), [`equivalence`] (E4), S's call
//! (E5, sent by [`ServeBudget::send_source`]) and the per-serve cap [`ServeBudget`] (E6).
//! [`ServeSession::open`] loads a cache for serving (E1) and [`ServeSession::serve`] wires
//! them in E2's order, cheapest first (D67 d, part 2).

mod account;
pub mod calibration;
pub mod check;
mod error;
mod flow;
pub mod log;
pub(crate) mod model;
mod money;
mod record;
mod render;
pub(crate) mod run;
pub mod select;
mod session;

#[cfg(test)]
mod tests;

pub use calibration::{
    CALIBRATION_FORMAT, CALIBRATION_VERSION, Calibration, CalibrationError, MAX_CALIBRATION_BYTES,
};
pub use check::{
    Accounting, Answered, Checked, Coverage, Fallback, FaultClass, MAX_ANSWER_BYTES,
    MAX_FAULT_DETAIL, ServedAnswer, ValueCheck, check,
};
pub use error::{BoxError, Call, MAX_STOP_REASON, ServeError, SourceProblem, WITHHELD_STOP_REASON};
pub use flow::{
    AnswerCheck, EquivalenceVerdict, Hit, Logged, Matching, Outcome, RoleCost, Served, Serving,
    SourceFallback, Trace,
};
pub use log::{
    LogError, LogProblem, LogRecord, SecretDropped, ServeLog, StorePathError, Written,
    check_store_path,
};
pub use model::{
    MAX_DIFFERENCE_BYTES, MAX_DIFFERENCES, MAX_SOURCE_TEXT, SourceAnswer, answer_line, equivalence,
    extract,
};
pub use money::{MaxServeCost, ServeBudget};
pub use record::error_record;
pub use run::{Dispatched, dispatch};
pub use select::{InspectedKeys, Score, Scores, Selection, score_keys};
pub use session::{LogSetting, OpenError, ServeEnv, ServeSession};

use std::fmt;

/// Why a question was not served from the cache, as the kebab-case code the CLI and the log
/// print (D67). Every one sends the question to S; errors (transport, guard, load) are not
/// reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    /// IS1: the cache has no entry.
    NoEntry,
    /// IS1: the best entry's score is below `min_score` (D49).
    BelowThreshold,
    /// IS1: another entry is within `min_margin` of the best, or tied with it.
    AmbiguousMatch,
    /// IS2: T's reply is not a valid extraction.
    ExtractionInvalid,
    /// IS2: T's recorded reply was truncated, refused or failed its schema.
    ExtractionError,
    /// D3: a value has the wrong kind, shape or size.
    ValueType,
    /// D3: a numeric leaf is outside its bounds.
    ValueRange,
    /// D3: the values break one of the entry's listed conditions.
    Condition,
    /// D3: the entry has conditions the host cannot check, and the tuple was never tested.
    UncheckedCondition,
    /// D5: the rendering passed `max_query_bytes`.
    RenderTooLarge,
    /// D4: a number of the question has no partner in the rendering.
    UnexplainedNumber,
    /// D4: a value (or literal number) of the rendering is not in the question.
    ValueNotInQuestion,
    /// IS3: the root failed (a guest error or a failed Phase 5 check).
    RunFailed,
    /// IS3: a host fault or a trap.
    CacheFault,
    /// The entry has no single answer output, or the root did not produce it.
    AnswerMissing,
    /// The answer breaks the entry's answer contract or is over [`MAX_ANSWER_BYTES`].
    AnswerKind,
    /// T judged the question and the rendering different questions.
    NotEquivalent,
    /// T's equivalence verdict was missing, invalid, truncated, refused or had differences.
    EquivalenceUncertain,
    /// The cache path's share of the per-serve cap ran out.
    CacheCap,
}

impl Reason {
    /// The kebab-case code (spec D67).
    pub fn code(self) -> &'static str {
        match self {
            Self::NoEntry => "no-entry",
            Self::BelowThreshold => "below-threshold",
            Self::AmbiguousMatch => "ambiguous-match",
            Self::ExtractionInvalid => "extraction-invalid",
            Self::ExtractionError => "extraction-error",
            Self::ValueType => "value-type",
            Self::ValueRange => "value-range",
            Self::Condition => "condition",
            Self::UncheckedCondition => "unchecked-condition",
            Self::RenderTooLarge => "render-too-large",
            Self::UnexplainedNumber => "unexplained-number",
            Self::ValueNotInQuestion => "value-not-in-question",
            Self::RunFailed => "run-failed",
            Self::CacheFault => "cache-fault",
            Self::AnswerMissing => "answer-missing",
            Self::AnswerKind => "answer-kind",
            Self::NotEquivalent => "not-equivalent",
            Self::EquivalenceUncertain => "equivalence-uncertain",
            Self::CacheCap => "cache-cap",
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

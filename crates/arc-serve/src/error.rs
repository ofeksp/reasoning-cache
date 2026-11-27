//! Serve errors (D67 d): what ends a serve with no answer at all, as opposed to a
//! [`crate::Reason`], which sends the question to S. A transport or API error, a replay miss or
//! a guard refusal of T or S is never a fallback (E2: "not fallbacks").

use std::fmt;

use arc_build::{BuildBudgetError, ConfigError, DispatchError};
use arc_llm::MicroUsd;

/// Most bytes of an escaped stop reason in [`SourceProblem::NotEndTurn`].
pub const MAX_STOP_REASON: usize = 64;

/// What [`SourceProblem::NotEndTurn`] says instead of a stop reason that may hold a
/// credential.
pub const WITHHELD_STOP_REASON: &str = "a stop reason that may hold a credential (withheld)";

/// `text` with every control, format or non-printing character escaped (`char::escape_debug`),
/// cut before the first character whose escape would pass `cap` bytes (never inside an
/// escape; the UTF-8 bytes of the whole escape are counted, not its characters): outside text
/// made safe for an error message or a log line.
pub(crate) fn escaped(text: &str, cap: usize) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let e = c.escape_debug();
        let bytes: usize = e.clone().map(char::len_utf8).sum();
        if out.len().saturating_add(bytes) > cap {
            break;
        }
        out.extend(e);
    }
    out
}

/// Any error a model call returned, boxed.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Whose call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    /// T's extraction (IS2).
    Extraction,
    /// T's equivalence call (E4).
    Equivalence,
    /// S, the fallback (E5).
    Source,
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Extraction => "T's extraction",
            Self::Equivalence => "T's equivalence call",
            Self::Source => "S",
        })
    }
}

/// Why S's reply is not served (E5, Validation rules for model output): an error, nothing
/// served.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SourceProblem {
    /// The reply stopped at `max_tokens`.
    #[error("the reply was truncated at max_tokens")]
    Truncated,
    /// The model refused.
    #[error("the model refused")]
    Refused,
    /// The reply stopped for another reason than the end of its turn.
    #[error("the reply stopped with {stop}, not end_turn")]
    NotEndTurn {
        /// The stop reason's API name, escaped and at most [`MAX_STOP_REASON`] bytes (it is
        /// the API's text: no control character reaches a terminal or a log), or
        /// [`WITHHELD_STOP_REASON`] when the client's secret scan flags the full stop reason.
        stop: String,
    },
    /// No visible text.
    #[error("the reply has no visible text")]
    Empty,
    /// The visible text is over the cap.
    #[error("the reply's text is {len} bytes, over the cap of {cap}")]
    TooLarge {
        /// Its length in bytes.
        len: usize,
        /// The cap.
        cap: usize,
    },
}

/// A serve that ended with no answer (exit 1 in the CLI).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServeError {
    /// `max_serve_cost` is not a positive, finite amount of at least one micro-dollar (E6).
    #[error("max_serve_cost: {reason}")]
    InvalidCap {
        /// What is wrong.
        reason: &'static str,
    },
    /// S's worst case for this question is over the per-serve cap: refused before any call
    /// (E6).
    #[error("S may cost up to {worst} for this question, over the per-serve cap of {cap}")]
    CapTooSmall {
        /// S's worst case.
        worst: MicroUsd,
        /// The cap.
        cap: MicroUsd,
    },
    /// S's worst case cannot be priced (D43 b): refused before any call. Names the role,
    /// never the model id (configuration text that could be a pasted credential).
    #[error("{call}'s worst case cannot be priced: {problem}")]
    Unpriced {
        /// Whose call.
        call: Call,
        /// What is wrong, as fixed text.
        problem: &'static str,
    },
    /// The question cannot be asked (blank, or over `max_query_bytes`): nothing was sent.
    #[error("the question: {}", problems.join("; "))]
    Input {
        /// What is wrong.
        problems: Vec<String>,
    },
    /// The cache path's budget could not be set up.
    #[error("the cache path's budget: {0}")]
    BudgetSetup(#[from] BuildBudgetError),
    /// The cache path's builder config is invalid.
    #[error("the cache path's config: {0}")]
    Config(#[from] ConfigError),
    /// The M2 guard refused a call (run cap or month spent): nothing was sent.
    #[error("{call}: budget: {source}")]
    Budget {
        /// Whose call.
        call: Call,
        /// The guard's refusal.
        #[source]
        source: BoxError,
    },
    /// A transport or API error, a replay miss or another client error of a call.
    #[error("{call}: {source}")]
    Model {
        /// Whose call.
        call: Call,
        /// The error.
        #[source]
        source: BoxError,
    },
    /// S answered, but its reply cannot be served.
    #[error("S: {0}")]
    Source(SourceProblem),
    /// The dispatch could not run as asked (wiring or caller error: the root is not loaded or
    /// not the signed component, the executor is not metered by the session's meter, another
    /// serve is metering, the host refused the call), or a primitive call failed in the
    /// client (E2: a T failure is an error, and a primitive is T): never a fallback.
    #[error("IS3: {0}")]
    Dispatch(#[from] DispatchError),
    /// The session's meter is still metering an earlier serve: its dispatch, or the guest run
    /// of a cancelled serve, has not ended. Nothing ran; try again once it has.
    #[error(
        "IS3: an earlier serve's guest is still running (a cancelled serve's run ends on its \
         own); nothing ran"
    )]
    Busy,
    /// No async runtime, or a blocking task of the serve stopped (panicked or cancelled).
    #[error("the serve's runtime: {0}")]
    Runtime(#[source] BoxError),
    /// IS1 could not embed the question.
    #[error("IS1: embedding the question: {0}")]
    Embed(#[source] BoxError),
}

impl Call {
    /// The call's kebab-case code in the serve log (D67 e).
    pub fn code(self) -> &'static str {
        match self {
            Self::Extraction => "extraction",
            Self::Equivalence => "equivalence",
            Self::Source => "source",
        }
    }
}

impl SourceProblem {
    /// The problem's kebab-case code in the serve log (D67 e): never the stop reason's text.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Truncated => "truncated",
            Self::Refused => "refused",
            Self::NotEndTurn { .. } => "not-end-turn",
            Self::Empty => "empty",
            Self::TooLarge { .. } => "too-large",
        }
    }
}

impl ServeError {
    /// The error's kebab-case code: the serve log's `reason` for outcome `error` (D67 e, F1).
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidCap { .. } => "invalid-cap",
            Self::CapTooSmall { .. } => "cap-too-small",
            Self::Unpriced { .. } => "unpriced",
            Self::Input { .. } => "input",
            Self::BudgetSetup(_) => "budget-setup",
            Self::Config(_) => "config",
            Self::Budget { .. } => "budget",
            Self::Model { .. } => "model",
            Self::Source(_) => "source",
            Self::Dispatch(_) => "dispatch",
            Self::Busy => "busy",
            Self::Runtime(_) => "runtime",
            Self::Embed(_) => "embed",
        }
    }

    /// Whose call failed, for the errors that name one.
    pub fn call(&self) -> Option<Call> {
        match self {
            Self::Unpriced { call, .. } | Self::Budget { call, .. } | Self::Model { call, .. } => {
                Some(*call)
            }
            Self::Source(_) => Some(Call::Source),
            _ => None,
        }
    }
}

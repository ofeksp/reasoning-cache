//! [`PhaseError`]: why one of B's analysis phases, or a judge J call (D38), failed.

use std::fmt;

use arc_llm::LlmError;

use crate::cost::CostCapError;
use crate::root::RootStage;

/// One of the four analysis phases of §2.2.1, or the judge J of Phase 5 (D38).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Phase 1, input–output isolation.
    Isolation,
    /// Phase 2, decomposition.
    Decomposition,
    /// Phase 3, parameter recognition.
    Parameters,
    /// Phase 4, planning.
    Planning,
    /// Phase 5, the judge committee (§2.2.1 Phase 5, §3.4, D38): `member` is the 0-based
    /// index of the member whose call failed, `None` when the case was refused before any call.
    Judge {
        /// The committee member.
        member: Option<u8>,
    },
    /// Phase 5, B writing one function's candidate (§2.2.1 Phase 5, D39).
    Implementation,
    /// Root-level validation Stage 2, T extracting the parameters from the raw query
    /// (§2.2.1 end of Phase 5, §2.2.2 IS2, D44): `round` is the 0-based round trip.
    Extraction {
        /// The round trip.
        round: u8,
    },
    /// Serving a built cache (§2.2.2, Figure 1's `serve`; D67 d, E4): T's equivalence call,
    /// which judges whether the question and the template rendered with its values ask the
    /// same thing. One call per serve, no re-ask.
    Equivalence,
    /// A model call a dispatched function made through `Primitives` (`lm`, `extract`, the model
    /// half of `smart-convert`; §2.1) during a build (D46 f): in a Phase 5 run (`stage: None`)
    /// or in a root-validation run.
    Primitive {
        /// The root-validation stage, `None` in Phase 5.
        stage: Option<RootStage>,
    },
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Phase::Isolation => "phase 1 (isolation)",
            Phase::Decomposition => "phase 2 (decomposition)",
            Phase::Parameters => "phase 3 (parameters)",
            Phase::Planning => "phase 4 (planning)",
            Phase::Judge { member: None } => "judge J",
            Phase::Implementation => "phase 5 (implementation)",
            Phase::Judge { member: Some(m) } => return write!(f, "judge J (member {m})"),
            Phase::Extraction { round } => {
                return write!(f, "root validation, T extraction (round {round})");
            }
            Phase::Equivalence => "serve, T's equivalence call",
            Phase::Primitive { stage: None } => "phase 5 (implementation), a primitive call",
            Phase::Primitive {
                stage: Some(RootStage::Correctness),
            } => "root validation stage 1 (correctness), a primitive call",
            Phase::Primitive {
                stage: Some(RootStage::Extraction { round }),
            } => {
                return write!(
                    f,
                    "root validation stage 2 (round {round}), a primitive call"
                );
            }
        })
    }
}

impl PhaseError {
    /// The phase (or J member, or T round) whose call or input failed.
    pub fn phase(&self) -> Phase {
        match self {
            PhaseError::Llm { phase, .. }
            | PhaseError::CostCap { phase, .. }
            | PhaseError::Request { phase, .. }
            | PhaseError::Truncated { phase }
            | PhaseError::ReplyTooLarge { phase, .. }
            | PhaseError::InputTooLarge { phase, .. }
            | PhaseError::InvalidInput { phase, .. }
            | PhaseError::Invalid { phase, .. }
            | PhaseError::Schema { phase, .. }
            | PhaseError::StructuredUnsupported { phase, .. } => *phase,
        }
    }
}

/// Why a phase (or J, [`Phase::Judge`]) failed; "B" below reads "J" for the judge. Never contains the API key (see [`LlmError`]).
#[derive(Debug, thiserror::Error)]
pub enum PhaseError {
    /// The B call failed: budget refusal, run stopped, transport, refusal. Not retried by
    /// the phase (the client already retries transport errors).
    #[error("{phase}: model call failed: {source}")]
    Llm {
        /// The phase.
        phase: Phase,
        /// The client error.
        #[source]
        source: LlmError,
    },
    /// The build budget refused the call; nothing was sent (D43). Distinct from the budget
    /// guard's refusals, which come back as [`PhaseError::Llm`].
    #[error("{phase}: {source}")]
    CostCap {
        /// The phase.
        phase: Phase,
        /// The refusal.
        #[source]
        source: CostCapError,
    },
    /// The request could not be built from the role's config.
    #[error("{phase}: building the request: {source}")]
    Request {
        /// The phase.
        phase: Phase,
        /// The role-config error.
        #[source]
        source: arc_llm::ConfigError,
    },
    /// B's reply was cut off at `max_tokens`; not re-asked (it would be cut again).
    #[error("{phase}: the reply was truncated at max_tokens")]
    Truncated {
        /// The phase.
        phase: Phase,
    },
    /// B's reply text is over [`crate::BuilderConfig::max_reply_bytes`]; not parsed.
    #[error("{phase}: the reply is {len} bytes, over the cap of {cap}")]
    ReplyTooLarge {
        /// The phase.
        phase: Phase,
        /// Reply text length in bytes.
        len: usize,
        /// The cap.
        cap: usize,
    },
    /// An input is over its cap; nothing was sent. A query, transcript or expected answer is
    /// measured as sent (escaped, D52 g); when its raw length alone is over the cap, `len` is
    /// that raw length (a lower bound, [`crate::prompts::over_cap`]).
    #[error("{phase}: the {what} is at least {len} bytes, over the cap of {cap}")]
    InputTooLarge {
        /// The phase.
        phase: Phase,
        /// Which input.
        what: &'static str,
        /// Its length in bytes.
        len: usize,
        /// The cap.
        cap: usize,
    },
    /// An input (empty query or transcript, or an earlier artifact that fails validation) is
    /// invalid; nothing was sent.
    #[error("{phase}: invalid input: {}", problems.join("; "))]
    InvalidInput {
        /// The phase.
        phase: Phase,
        /// What is wrong.
        problems: Vec<String>,
    },
    /// A structured reply (B Phases 1–4, J, T) does not match its schema (D61 f 2): a stop
    /// reason other than `end_turn`, not exactly one non-empty text block, text that is not
    /// exactly one JSON object, a repeated member name, or a shape the schema does not allow.
    /// Not re-asked: no further model request follows the reply, whatever
    /// `max_format_retries` says. `problem` is display-safe (model text only through
    /// [`crate::validate::quote`]).
    #[error("{phase}: the reply does not match its schema (D61): {problem}")]
    Schema {
        /// The phase (J's member, T's round).
        phase: Phase,
        /// What is wrong.
        problem: String,
    },
    /// The role's model, or one of its D17 fallbacks, is not known to support structured
    /// outputs (D61 c); nothing was reserved or sent. The model name is not echoed: a
    /// misconfigured model string could hold a secret (D61, B10).
    #[error(
        "{phase}: the model configured for role {role:?} (or a fallback) does not support structured outputs (D61 c)"
    )]
    StructuredUnsupported {
        /// The phase.
        phase: Phase,
        /// The role whose configuration is refused.
        role: arc_llm::Role,
    },
    /// Every reply was invalid (`1 + max_format_retries` of them).
    #[error("{phase}: no valid reply after {attempts} replies: {}", problems.join("; "))]
    Invalid {
        /// The phase.
        phase: Phase,
        /// B calls made.
        attempts: u32,
        /// The problems of the last reply.
        problems: Vec<String>,
    },
}

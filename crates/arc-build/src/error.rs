//! [`PhaseError`]: why one of B's analysis phases failed.

use std::fmt;

use arc_llm::LlmError;

/// One of the four analysis phases of §2.2.1.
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
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Phase::Isolation => "phase 1 (isolation)",
            Phase::Decomposition => "phase 2 (decomposition)",
            Phase::Parameters => "phase 3 (parameters)",
            Phase::Planning => "phase 4 (planning)",
        })
    }
}

/// Why a phase failed. Never contains the API key (see [`LlmError`]).
#[derive(Debug, thiserror::Error)]
pub enum PhaseError {
    /// The B call failed: budget refusal, run stopped, transport, refusal. Not retried by
    /// the phase (the client already retries transport errors).
    #[error("{phase}: B call failed: {source}")]
    Llm {
        /// The phase.
        phase: Phase,
        /// The client error.
        #[source]
        source: LlmError,
    },
    /// B's request could not be built from the `Builder` role config.
    #[error("{phase}: building B's request: {source}")]
    Request {
        /// The phase.
        phase: Phase,
        /// The role-config error.
        #[source]
        source: arc_llm::ConfigError,
    },
    /// B's reply was cut off at `max_tokens`; not re-asked (it would be cut again).
    #[error("{phase}: B's reply was truncated at max_tokens")]
    Truncated {
        /// The phase.
        phase: Phase,
    },
    /// B's reply text is over [`crate::BuilderConfig::max_reply_bytes`]; not parsed.
    #[error("{phase}: B's reply is {len} bytes, over the cap of {cap}")]
    ReplyTooLarge {
        /// The phase.
        phase: Phase,
        /// Reply text length in bytes.
        len: usize,
        /// The cap.
        cap: usize,
    },
    /// An input is over its cap; nothing was sent.
    #[error("{phase}: the {what} is {len} bytes, over the cap of {cap}")]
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
    /// Every reply was invalid (`1 + max_format_retries` of them).
    #[error("{phase}: no valid artifact after {attempts} replies: {}", problems.join("; "))]
    Invalid {
        /// The phase.
        phase: Phase,
        /// B calls made.
        attempts: u32,
        /// The problems of the last reply.
        problems: Vec<String>,
    },
}

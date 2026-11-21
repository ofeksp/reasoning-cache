//! The model- and tool-backed primitives behind a host trait (§2.1; D25, D26).
//!
//! §2.1 lists `lm`, `extract`, `convert`/`smart_convert` and `invoke_tool` among the primitives
//! a semantic function may call. Our reading of their semantics (D26; the paper's text is not
//! quoted in the repo yet):
//!
//! - `lm(prompt) -> text`: one model call;
//! - `extract(text, description) -> json`: the model pulls one value matching `description` out
//!   of `text`;
//! - `convert(value, target)`: deterministic, no model, done by the host itself
//!   ([`crate::convert`]), never through this trait;
//! - `smart-convert(value, target)`: `convert`, and only if that fails
//!   [`Primitives::smart_convert_fallback`];
//! - `invoke-tool(name, args) -> json`: a host-registered tool (none by default).
//!
//! [`Primitives`] is the **only** path from a guest to a model. This crate ships no real
//! implementation: [`NoPrimitives`] (the default) and [`FakePrimitives`]. The real one is the
//! M3/06 adapter over `arc_llm::LlmClient`, which goes through the budget guard (M2). The host
//! never retries a call and has no fallback logic: each error is returned to the guest once,
//! as is (D17, D31).

use std::collections::VecDeque;
use std::fmt::Debug;
use std::sync::Mutex;
use std::time::Duration;

use arc_core::Value;

use crate::imports::{WitError, truncate_text};

/// Why a [`Primitives`] call failed. Every variant reaches the guest as a recoverable
/// `host-error` (D31), never a trap, so a cache function can degrade.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PrimitiveError {
    /// The model refused to answer: the guest gets `llm("refused")`.
    ///
    /// Server-side refusal fallbacks are off (D17): the M3/06 adapter must build its client
    /// with fallbacks off, so a refusal is final and the host returns it once, without retry.
    #[error("the model refused")]
    Refused,
    /// The budget guard (M2) refused the call: the guest gets `llm("budget")`.
    #[error("the budget guard refused the call")]
    Budget,
    /// Any other model failure: the guest gets `llm(msg)`.
    #[error("model call failed: {0}")]
    Llm(String),
    /// The primitive or tool is not available: the guest gets `unsupported(msg)`.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// The implementation could not produce valid JSON: the guest gets `invalid-json(msg)`.
    #[error("invalid JSON: {0}")]
    InvalidJson(String),
}

impl PrimitiveError {
    /// The guest-facing `host-error`, its message cut to `max_text_bytes` (D29).
    pub(crate) fn into_wit(self, max_text_bytes: usize) -> WitError {
        let cut = |m: String| truncate_text(m, max_text_bytes);
        match self {
            Self::Refused => WitError::Llm("refused".into()),
            Self::Budget => WitError::Llm("budget".into()),
            Self::Llm(m) => WitError::Llm(cut(m)),
            Self::Unsupported(m) => WitError::Unsupported(cut(m)),
            Self::InvalidJson(m) => WitError::InvalidJson(cut(m)),
        }
    }
}

/// The host side of the model- and tool-backed §2.1 primitives (D25, D26).
///
/// Synchronous (D25): the host calls it on the guest's thread, inside a host import, so its
/// time is host time, excluded from the guest-time budget and bounded instead by
/// `HostConfig::max_primitive_calls` and `HostConfig::max_primitive_time` (D29). A call in
/// flight cannot be pre-empted, so **an implementation must bound each call itself** (M3/06:
/// the client's timeouts); the worst case per invocation is `max_primitive_time` plus one call.
///
/// The host checks every guest input against its limits before calling, and validates every
/// output: `lm` text is cut to `max_text_bytes`; JSON results must parse within
/// `max_json_bytes`/`max_json_depth`, else the guest gets `invalid-json`.
pub trait Primitives: Send + Sync + Debug {
    /// §2.1 `lm(prompt)`: one model call; returns its text.
    ///
    /// # Errors
    /// Any [`PrimitiveError`]; it reaches the guest as a `host-error`.
    fn lm(&self, prompt: &str) -> Result<String, PrimitiveError>;

    /// §2.1 `extract(text, description)`: one value matching `description` pulled out of
    /// `text`, as JSON text (D26).
    ///
    /// # Errors
    /// Any [`PrimitiveError`]; it reaches the guest as a `host-error`.
    fn extract(&self, text: &str, description: &str) -> Result<String, PrimitiveError>;

    /// The model half of §2.1 `smart_convert(value, target)`: called only after the
    /// deterministic `convert` failed (D26). Returns JSON text.
    ///
    /// # Errors
    /// Any [`PrimitiveError`]; it reaches the guest as a `host-error`.
    fn smart_convert_fallback(&self, value: &Value, target: &str)
    -> Result<String, PrimitiveError>;

    /// §2.1 `invoke_tool(name, args)`: dispatches to a host-registered tool (D26). Returns JSON
    /// text.
    ///
    /// # Errors
    /// Any [`PrimitiveError`]; an unknown tool should be [`PrimitiveError::Unsupported`].
    fn invoke_tool(&self, name: &str, args: &Value) -> Result<String, PrimitiveError>;
}

/// The default [`Primitives`]: no model and no tools, so every call is `unsupported`.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPrimitives;

fn not_available<T>(name: &str) -> Result<T, PrimitiveError> {
    Err(PrimitiveError::Unsupported(format!(
        "{name} not available in this host"
    )))
}

impl Primitives for NoPrimitives {
    fn lm(&self, _prompt: &str) -> Result<String, PrimitiveError> {
        not_available("lm")
    }

    fn extract(&self, _text: &str, _description: &str) -> Result<String, PrimitiveError> {
        not_available("extract")
    }

    fn smart_convert_fallback(
        &self,
        _value: &Value,
        _target: &str,
    ) -> Result<String, PrimitiveError> {
        not_available("smart-convert")
    }

    fn invoke_tool(&self, _name: &str, _args: &Value) -> Result<String, PrimitiveError> {
        not_available("invoke-tool")
    }
}

/// One call [`FakePrimitives`] received, with its exact arguments.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PrimitiveCall {
    /// [`Primitives::lm`].
    Lm {
        /// The prompt.
        prompt: String,
    },
    /// [`Primitives::extract`].
    Extract {
        /// The text to extract from.
        text: String,
        /// What to extract.
        description: String,
    },
    /// [`Primitives::smart_convert_fallback`].
    SmartConvert {
        /// The value `convert` could not convert.
        value: Value,
        /// The target.
        target: String,
    },
    /// [`Primitives::invoke_tool`].
    InvokeTool {
        /// The tool name.
        name: String,
        /// The arguments.
        args: Value,
    },
}

/// Scripted responses of a [`FakePrimitives`], one queue per method.
#[derive(Debug, Default)]
struct Script {
    lm: VecDeque<Result<String, PrimitiveError>>,
    extract: VecDeque<Result<String, PrimitiveError>>,
    smart_convert: VecDeque<Result<String, PrimitiveError>>,
    invoke_tool: VecDeque<Result<String, PrimitiveError>>,
    calls: Vec<PrimitiveCall>,
}

/// A scripted [`Primitives`] for tests (and later M4/M5 fakes): each method answers from its
/// own queue, in order, and every call is recorded with its exact arguments. A call whose
/// queue is empty is [`PrimitiveError::Llm`] (`"no scripted response"`). No network.
#[derive(Debug, Default)]
pub struct FakePrimitives {
    script: Mutex<Script>,
    delay: Duration,
}

impl FakePrimitives {
    /// A fake with empty queues.
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes every call sleep `delay` before answering (a slow model).
    #[must_use]
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        // A panic while holding the lock leaves the queues usable.
        self.script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queues the next [`Primitives::lm`] response.
    pub fn push_lm(&self, response: Result<String, PrimitiveError>) -> &Self {
        self.script().lm.push_back(response);
        self
    }

    /// Queues the next [`Primitives::extract`] response.
    pub fn push_extract(&self, response: Result<String, PrimitiveError>) -> &Self {
        self.script().extract.push_back(response);
        self
    }

    /// Queues the next [`Primitives::smart_convert_fallback`] response.
    pub fn push_smart_convert(&self, response: Result<String, PrimitiveError>) -> &Self {
        self.script().smart_convert.push_back(response);
        self
    }

    /// Queues the next [`Primitives::invoke_tool`] response.
    pub fn push_invoke_tool(&self, response: Result<String, PrimitiveError>) -> &Self {
        self.script().invoke_tool.push_back(response);
        self
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<PrimitiveCall> {
        self.script().calls.clone()
    }

    fn answer(
        &self,
        call: PrimitiveCall,
        queue: impl FnOnce(&mut Script) -> &mut VecDeque<Result<String, PrimitiveError>>,
    ) -> Result<String, PrimitiveError> {
        let response = {
            let mut script = self.script();
            script.calls.push(call);
            queue(&mut script).pop_front()
        };
        std::thread::sleep(self.delay);
        response.unwrap_or_else(|| Err(PrimitiveError::Llm("no scripted response".into())))
    }
}

impl Primitives for FakePrimitives {
    fn lm(&self, prompt: &str) -> Result<String, PrimitiveError> {
        let call = PrimitiveCall::Lm {
            prompt: prompt.to_owned(),
        };
        self.answer(call, |s| &mut s.lm)
    }

    fn extract(&self, text: &str, description: &str) -> Result<String, PrimitiveError> {
        let call = PrimitiveCall::Extract {
            text: text.to_owned(),
            description: description.to_owned(),
        };
        self.answer(call, |s| &mut s.extract)
    }

    fn smart_convert_fallback(
        &self,
        value: &Value,
        target: &str,
    ) -> Result<String, PrimitiveError> {
        let call = PrimitiveCall::SmartConvert {
            value: value.clone(),
            target: target.to_owned(),
        };
        self.answer(call, |s| &mut s.smart_convert)
    }

    fn invoke_tool(&self, name: &str, args: &Value) -> Result<String, PrimitiveError> {
        let call = PrimitiveCall::InvokeTool {
            name: name.to_owned(),
            args: args.clone(),
        };
        self.answer(call, |s| &mut s.invoke_tool)
    }
}

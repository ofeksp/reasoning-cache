//! [`FakePrimitives`], a scripted [`Primitives`] for tests, behind the `test-support` cargo
//! feature (D26): a build of `arc-host` without that feature does not export it.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use arc_core::Value;

use super::{PrimitiveError, Primitives};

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

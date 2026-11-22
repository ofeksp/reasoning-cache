//! [`LlmPrimitives`]: the §2.1 model-backed primitives over [`arc_llm::LlmClient`] (D25, M3/06).
//!
//! Behind the `arc-host` cargo feature `llm` (off by default). It is built only from an
//! existing [`LlmClient`]: this crate builds no API key, transport or budget guard, so a paid
//! call goes through the M2 budget guard exactly as [`LlmClient::complete`] sends it (a paid
//! transport always carries a guard). The adapter adds no other way to send a request.
//!
//! - `lm`, `extract` and the model half of `smart-convert` each send **one** request for their
//!   role (T by default, §3.4; configurable per primitive) with their own `max_tokens`. A role
//!   with server-side fallbacks is rejected by [`LlmPrimitives::new`] (D17).
//! - `invoke-tool` has no tools here: [`PrimitiveError::Unsupported`], nothing sent.
//! - Every assembled prompt must fit [`LlmPrimitivesConfig::max_prompt_bytes`] and every reply
//!   [`LlmPrimitivesConfig::max_response_bytes`] (D36); each call is bounded by
//!   [`LlmPrimitivesConfig::call_timeout`], retries and backoff included (D29).
//! - With a [`CallMeter`] ([`LlmPrimitives::with_meter`]), every request is reserved against it
//!   after the prompt cap and before it is sent, and settled with the reply (D46 f): a refusal is
//!   [`PrimitiveError::Budget`] with nothing sent. The meter only ever refuses more; the request
//!   still goes only through [`LlmClient::complete`] and the guard.
//! - Errors are fixed strings (an HTTP status number at most): never the inner error's text,
//!   the prompt or the key. Guard refusals and a stopped run are [`PrimitiveError::Budget`],
//!   model refusals [`PrimitiveError::Refused`] (D17, D26).
//!
//! # Sync over async (D25)
//! [`Primitives`] is synchronous and runs on the executor's thread. Each call spawns the
//! request (inside `tokio::time::timeout(call_timeout)`) on the captured runtime [`Handle`]
//! and waits for its result on a std channel, at most `call_timeout` + [`CALL_GRACE`]; past
//! that the task is aborted and the guest gets `llm("timed out")`. So it works from a plain
//! thread and from `spawn_blocking` (the intended use: run [`crate::Executor::invoke`] there).
//! The handle must belong to a **multi-thread** runtime (a current-thread runtime runs tasks
//! only while someone drives it, so [`LlmPrimitives::new`] rejects one). If the task cannot run
//! to completion (the runtime has shut down, or it has no timer), the guest gets a fixed `llm`
//! error, never a panic.
//!
//! Calling a primitive on a runtime worker thread (inside a task) is misuse: the request task
//! lands in that worker's non-stealable LIFO slot, so it never runs. The call always blocks the
//! worker for `call_timeout` + [`CALL_GRACE`] and then returns `llm("timed out")`. Calling from
//! `Runtime::block_on`'s own thread works (it is not a worker).

use std::fmt;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use arc_core::Value;
use arc_llm::wire::{Message, MessagesRequest, MessagesResponse, StopReason};
use arc_llm::{LlmClient, LlmError, Role, TransportError};
use tokio::runtime::{Handle, RuntimeFlavor};

use crate::primitives::{PrimitiveError, Primitives};

/// Instructions in front of every `extract` prompt (§2.1; D26: one JSON value). The host
/// validates the reply as JSON (slice 04); the adapter returns the raw text.
pub const EXTRACT_PROMPT: &str = "Extract the one value that matches the description from the \
     text below. Reply with that value as a single JSON value (an object, array, string, \
     number, boolean or null) and nothing else: no prose, no code fence. If the text holds no \
     such value, reply null.";

/// Instructions in front of every `smart-convert` prompt (§2.1; D26). Called only after the
/// deterministic `convert` failed; an unknown target is allowed (D36).
pub const SMART_CONVERT_PROMPT: &str = "Convert the JSON value below to the target type. Reply \
     with the converted value as a single JSON value and nothing else: no prose, no code \
     fence. Targets: integer is a JSON integer, number a JSON number, string a JSON string, \
     boolean true or false; for any other target, the JSON value that best represents the \
     value as that target.";

/// How much longer than `call_timeout` the calling thread waits for the spawned request before
/// aborting it (D25, D29): the in-task timeout normally answers first.
pub const CALL_GRACE: Duration = Duration::from_secs(1);

/// A per-call cost meter in front of [`LlmClient::complete`] (D46 f): `arc-build` meters a
/// build's primitive calls against its per-build cap through it (arc-host cannot depend on
/// arc-build). It can only refuse a call or account for it; it never sends anything.
pub trait CallMeter: Send + Sync + fmt::Debug {
    /// Reserves `request` (exactly as it will be sent), or refuses it (`None`): the request is
    /// then not sent and the guest gets `llm("budget")`.
    fn reserve(&self, request: &MessagesRequest) -> Option<Box<dyn MeterTicket>>;
}

/// One reserved call of a [`CallMeter`]. Dropped without [`MeterTicket::settle`] (a timed-out,
/// aborted or never-run call), the meter keeps its reservation's estimate.
pub trait MeterTicket: Send {
    /// The call finished: the reply, or `None` when the client returned an error.
    fn settle(self: Box<Self>, reply: Option<&MessagesResponse>);
}

/// Which role answers a primitive, and its output token cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimitiveSettings {
    /// The role whose [`arc_llm::RoleConfig`] builds the request (default T, §3.4).
    pub role: Role,
    /// The request's `max_tokens` (replaces the role's own cap for this primitive).
    pub max_tokens: NonZeroU32,
}

impl PrimitiveSettings {
    const fn target(max_tokens: NonZeroU32) -> Self {
        Self {
            role: Role::Target,
            max_tokens,
        }
    }
}

/// Settings of [`LlmPrimitives`]. Every field is public; [`Default`] gives the D29/D36 values.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LlmPrimitivesConfig {
    /// `lm` (default: T, 2048 tokens, T's own D19 cap).
    pub lm: PrimitiveSettings,
    /// `extract` (default: T, 2048 tokens).
    pub extract: PrimitiveSettings,
    /// The model half of `smart-convert` (default: T, 2048 tokens).
    pub smart_convert: PrimitiveSettings,
    /// Longest wall-clock time of one call, retries and backoff included (D29, default 60 s,
    /// below the host's 120 s `max_primitive_time`). On expiry the guest gets
    /// `llm("timed out")`; a paid reservation stays open at its estimate (D34).
    pub call_timeout: Duration,
    /// Largest assembled prompt (template plus inputs) in bytes (D36, default 64 KiB, the
    /// host's `max_text_bytes`). Over it, `llm("prompt too large")` and nothing is sent.
    pub max_prompt_bytes: usize,
    /// Largest reply text in bytes (D36, default 1 MiB, the host's `max_json_bytes`). Over it,
    /// `llm("response too large")`, before the host sees the text.
    pub max_response_bytes: usize,
}

const DEFAULT_MAX_TOKENS: NonZeroU32 = NonZeroU32::MIN.saturating_add(2047);

impl Default for LlmPrimitivesConfig {
    fn default() -> Self {
        Self {
            lm: PrimitiveSettings::target(DEFAULT_MAX_TOKENS),
            extract: PrimitiveSettings::target(DEFAULT_MAX_TOKENS),
            smart_convert: PrimitiveSettings::target(DEFAULT_MAX_TOKENS),
            call_timeout: Duration::from_secs(60),
            max_prompt_bytes: 64 * 1024,
            max_response_bytes: 1024 * 1024,
        }
    }
}

/// Why [`LlmPrimitives::new`] refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LlmPrimitivesError {
    /// A role the adapter uses has server-side fallbacks configured; they must be off (D17).
    #[error("role {role} has server-side fallbacks; the llm primitives need them off (D17)")]
    Fallbacks {
        /// The role.
        role: Role,
    },
    /// A setting is invalid.
    #[error("{field} {problem}")]
    InvalidConfig {
        /// The field.
        field: &'static str,
        /// What is wrong.
        problem: &'static str,
    },
    /// The handle belongs to a current-thread runtime, whose timers do not advance while the
    /// adapter blocks on it from another thread.
    #[error("the runtime handle must belong to a multi-thread tokio runtime")]
    CurrentThreadRuntime,
}

/// The [`Primitives`] over an [`LlmClient`] (D25, M3/06). See the [module docs](self).
///
/// There is no constructor without an [`LlmClient`]:
/// ```compile_fail,E0599
/// let p = arc_host::LlmPrimitives::default();
/// ```
pub struct LlmPrimitives {
    client: Arc<LlmClient>,
    handle: Handle,
    config: LlmPrimitivesConfig,
    meter: Option<Arc<dyn CallMeter>>,
}

impl fmt::Debug for LlmPrimitives {
    /// Never the client's transport (a fake keeps every prompt it saw) or guard.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlmPrimitives")
            .field("paid", &self.client.is_paid())
            .field("config", &self.config)
            .field("metered", &self.meter.is_some())
            .finish_non_exhaustive()
    }
}

fn llm(message: &str) -> PrimitiveError {
    PrimitiveError::Llm(message.to_owned())
}

impl LlmPrimitives {
    /// The adapter over `client`, blocking on `handle` (a multi-thread runtime).
    ///
    /// # Errors
    /// [`LlmPrimitivesError::Fallbacks`] if a role in `config` has fallbacks;
    /// [`LlmPrimitivesError::InvalidConfig`] for a zero timeout or cap;
    /// [`LlmPrimitivesError::CurrentThreadRuntime`] for a current-thread runtime's handle.
    pub fn new(
        client: Arc<LlmClient>,
        handle: Handle,
        config: LlmPrimitivesConfig,
    ) -> Result<Self, LlmPrimitivesError> {
        let invalid = |field, problem| Err(LlmPrimitivesError::InvalidConfig { field, problem });
        if config.call_timeout.is_zero() {
            return invalid("call_timeout", "must not be zero");
        }
        if config.max_prompt_bytes == 0 {
            return invalid("max_prompt_bytes", "must not be zero");
        }
        if config.max_response_bytes == 0 {
            return invalid("max_response_bytes", "must not be zero");
        }
        if handle.runtime_flavor() == RuntimeFlavor::CurrentThread {
            return Err(LlmPrimitivesError::CurrentThreadRuntime);
        }
        for settings in [config.lm, config.extract, config.smart_convert] {
            if !client.roles().get(settings.role).fallbacks.is_empty() {
                let role = settings.role;
                return Err(LlmPrimitivesError::Fallbacks { role });
            }
        }
        Ok(Self {
            client,
            handle,
            config,
            meter: None,
        })
    }

    /// The same, with every request reserved against `meter` before it is sent (D46 f).
    #[must_use]
    pub fn with_meter(mut self, meter: Arc<dyn CallMeter>) -> Self {
        self.meter = Some(meter);
        self
    }

    /// The settings in use.
    pub fn config(&self) -> &LlmPrimitivesConfig {
        &self.config
    }

    /// One request for `settings.role` with `prompt` as the user turn; returns the reply text.
    ///
    /// The prompt cap comes first, so it refuses with nothing sent. The timeout covers the
    /// whole [`LlmClient::complete`] (guard, retries, backoff); see the module docs (D25).
    fn call(&self, settings: PrimitiveSettings, prompt: String) -> Result<String, PrimitiveError> {
        if prompt.len() > self.config.max_prompt_bytes {
            return Err(llm("prompt too large"));
        }
        let role = settings.role;
        let mut request = self
            .client
            .roles()
            .get(role)
            .request(Vec::new(), vec![Message::user(prompt)])
            .map_err(|_| llm("invalid role configuration"))?;
        request.max_tokens = settings.max_tokens;
        let ticket = match &self.meter {
            Some(meter) => Some(meter.reserve(&request).ok_or(PrimitiveError::Budget)?),
            None => None,
        };
        let timeout = self.config.call_timeout;
        let client = Arc::clone(&self.client);
        let (tx, rx) = mpsc::sync_channel(1);
        // A panic inside the task (no timer, runtime shutting down) drops `tx`: `Disconnected`.
        let task = self.handle.spawn(async move {
            let outcome = tokio::time::timeout(timeout, client.complete(role, request)).await;
            // A timeout drops the ticket unsettled: the meter keeps the estimate.
            if let (Some(ticket), Ok(result)) = (ticket, &outcome) {
                ticket.settle(result.as_ref().ok());
            }
            // The caller may have given up already; nothing to do then.
            let _ = tx.send(outcome);
        });
        let reply = match rx.recv_timeout(timeout.saturating_add(CALL_GRACE)) {
            Ok(Ok(result)) => result.map_err(|e| map_error(&e))?,
            Ok(Err(_elapsed)) => return Err(llm("timed out")),
            Err(RecvTimeoutError::Timeout) => {
                task.abort();
                return Err(llm("timed out"));
            }
            Err(RecvTimeoutError::Disconnected) => return Err(llm("runtime unavailable")),
        };
        if reply.stop_reason == StopReason::MaxTokens {
            return Err(llm("reply truncated"));
        }
        let text = reply.text();
        if text.is_empty() {
            return Err(llm("empty reply"));
        }
        if text.len() > self.config.max_response_bytes {
            return Err(llm("response too large"));
        }
        Ok(text)
    }
}

/// The guest-facing error for a client error: fixed strings (an HTTP status at most), never
/// the inner error's text, which may quote the prompt or a gateway's body.
pub(crate) fn map_error(error: &LlmError) -> PrimitiveError {
    match error {
        LlmError::Budget(_) | LlmError::RunStopped { .. } => PrimitiveError::Budget,
        LlmError::Refused { .. } => PrimitiveError::Refused,
        LlmError::Transport(TransportError::Api { status, .. }) => {
            PrimitiveError::Llm(format!("API error (HTTP {status})"))
        }
        LlmError::Transport(TransportError::Network { .. }) => llm("network error"),
        LlmError::Transport(TransportError::Decode { .. }) => llm("undecodable reply"),
        LlmError::Transport(TransportError::ReplayMiss { .. }) => llm("no recorded reply"),
        LlmError::Transport(TransportError::Io(_)) => llm("transport I/O error"),
        LlmError::Config(_) => llm("invalid role configuration"),
        LlmError::Setup(_) => llm("client setup error"),
        LlmError::Record { .. } => llm("fixture recording failed"),
    }
}

impl Primitives for LlmPrimitives {
    fn lm(&self, prompt: &str) -> Result<String, PrimitiveError> {
        self.call(self.config.lm, prompt.to_owned())
    }

    fn extract(&self, text: &str, description: &str) -> Result<String, PrimitiveError> {
        let prompt = format!(
            "{EXTRACT_PROMPT}\n\n<description>\n{description}\n</description>\n\n<text>\n{text}\n</text>"
        );
        self.call(self.config.extract, prompt)
    }

    fn smart_convert_fallback(
        &self,
        value: &Value,
        target: &str,
    ) -> Result<String, PrimitiveError> {
        let value = serde_json::to_string(value).map_err(|_| llm("cannot serialise the value"))?;
        let prompt = format!(
            "{SMART_CONVERT_PROMPT}\n\n<target>\n{target}\n</target>\n\n<value>\n{value}\n</value>"
        );
        self.call(self.config.smart_convert, prompt)
    }

    fn invoke_tool(&self, _name: &str, _args: &Value) -> Result<String, PrimitiveError> {
        Err(PrimitiveError::Unsupported(
            "invoke-tool: no tools in the llm primitives".to_owned(),
        ))
    }
}

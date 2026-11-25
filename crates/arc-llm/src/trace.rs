//! The `complete` span of every [`crate::LlmClient::complete`] call (D66): role, model and
//! whether the request is structured when it starts; outcome, tokens, retries, cost and
//! milliseconds when it ends, or `cancelled` with its retries and milliseconds when its future
//! is dropped. Next to the call log (D62), which it does not replace. Fields are fixed names,
//! counts, booleans and a checked model id only: never request or reply text, never an error's
//! `Display` (D66 A9). The `fmt` subscriber prints field values as they are, so the model
//! name is checked here, not escaped later.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use tracing::Span;
use tracing::field::Empty;

use crate::client::LlmError;
use crate::pricing::MicroUsd;
use crate::wire::{MessagesRequest, MessagesResponse, TokenUsage};
use crate::{LlmClient, Role};

/// The longest model id a span shows; a longer one is `(invalid)`.
const MAX_MODEL_LEN: usize = 64;

/// What one call observed for its span: the reply's token counts and its charge (when a reply
/// arrived and was settled) and the transport attempts made (the first one and its retries).
#[derive(Debug, Default)]
pub(crate) struct Observed {
    pub(crate) usage: Option<TokenUsage>,
    pub(crate) cost: Option<MicroUsd>,
    pub(crate) attempts: Arc<AtomicU32>,
}

/// The fixed name of a call's outcome: `ok`, or one per [`LlmError`] variant.
fn outcome(result: &Result<MessagesResponse, LlmError>) -> &'static str {
    match result {
        Ok(_) => "ok",
        Err(LlmError::Budget(_)) => "budget",
        Err(LlmError::Transport(_)) => "transport",
        Err(LlmError::Config(_)) => "config",
        Err(LlmError::Setup(_)) => "setup",
        Err(LlmError::Refused { .. }) => "refused",
        Err(LlmError::RunStopped { .. }) => "run_stopped",
        Err(LlmError::Record { .. }) => "record",
    }
}

/// The model a span shows: `role`'s configured model when the request uses it, with a live
/// client's key replaced (D50 d), if it is a plain id (`[A-Za-z0-9._:-]`, at most 64 bytes);
/// `(override)` for a request naming another model, `(invalid)` for anything else.
fn model_label(client: &LlmClient, role: Role, req: &MessagesRequest) -> String {
    let configured = &client.roles().get(role).model;
    if req.model != *configured {
        return "(override)".to_owned();
    }
    let mut model = configured.clone();
    client.scrub(&mut model);
    if plain_id(&model) {
        model
    } else {
        "(invalid)".to_owned()
    }
}

/// A non-empty `[A-Za-z0-9._:-]` id of at most [`MAX_MODEL_LEN`] bytes.
fn plain_id(model: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._:-".contains(c);
    !model.is_empty() && model.len() <= MAX_MODEL_LEN && model.chars().all(plain)
}

/// One call's span: its end fields are recorded by [`Self::finish`], or as `cancelled` when it
/// is dropped unfinished (the caller dropped the call's future).
pub(crate) struct Call {
    pub(crate) span: Span,
    started: Instant,
    attempts: Arc<AtomicU32>,
    done: bool,
}

impl Call {
    /// The span of a call about to be made, and what the call is to fill in.
    pub(crate) fn start(client: &LlmClient, role: Role, req: &MessagesRequest) -> (Self, Observed) {
        let span = tracing::info_span!(
            "complete",
            role = %role,
            model = %model_label(client, role, req),
            structured = req.format().is_some(),
            outcome = Empty,
            input_tokens = Empty,
            output_tokens = Empty,
            cache_read_tokens = Empty,
            cache_write_tokens = Empty,
            retries = Empty,
            cost_micro_usd = Empty,
            ms = Empty,
        );
        let observed = Observed::default();
        let attempts = Arc::clone(&observed.attempts);
        let call = Self {
            span,
            started: Instant::now(),
            attempts,
            done: false,
        };
        (call, observed)
    }

    fn timing(&self) {
        let retries = self.attempts.load(Ordering::Relaxed).saturating_sub(1);
        let ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.span.record("retries", retries);
        self.span.record("ms", ms);
    }

    /// Records the end fields: zero tokens and cost when no reply was settled (nothing sent, a
    /// transport error).
    pub(crate) fn finish(mut self, result: &Result<MessagesResponse, LlmError>, seen: &Observed) {
        let usage = seen.usage.unwrap_or_default();
        let span = &self.span;
        span.record("outcome", outcome(result));
        span.record("input_tokens", usage.input_tokens);
        span.record("output_tokens", usage.output_tokens);
        span.record("cache_read_tokens", usage.cache_read_tokens());
        span.record("cache_write_tokens", usage.cache_write_tokens());
        span.record("cost_micro_usd", seen.cost.unwrap_or(MicroUsd::ZERO).0);
        self.timing();
        self.done = true;
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if !self.done {
            self.span.record("outcome", "cancelled");
            self.timing();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The id check: empty and over 64 bytes are refused, 64 is shown.
    #[test]
    fn a_model_id_is_non_empty_plain_and_at_most_64_bytes() {
        assert!(!plain_id(""));
        assert!(plain_id(&"m".repeat(64)));
        assert!(!plain_id(&"m".repeat(65)));
        assert!(plain_id("claude-opus-5.5:x_1"));
        assert!(!plain_id("m\u{1b}[31m") && !plain_id("a b"));
    }
}

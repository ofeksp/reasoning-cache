//! The `complete` span of every [`crate::LlmClient::complete`] call (D66): role, model and
//! whether the request is structured when it starts; outcome, tokens, retries, cost and
//! milliseconds when it ends. Next to the call log (D62), which it does not replace. Fields are
//! enums, counts, booleans and the configured model name only: never request or reply text,
//! never an error's `Display` (D66 A9).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use tracing::Span;
use tracing::field::Empty;

use crate::client::LlmError;
use crate::pricing::MicroUsd;
use crate::wire::{MessagesRequest, MessagesResponse, TokenUsage};
use crate::{LlmClient, Role};

/// What one call observed for its span: the reply's token counts and charge (when a reply was
/// decoded) and the transport attempts made (the first one and its retries).
#[derive(Debug, Default)]
pub(crate) struct Observed {
    pub(crate) usage: Option<TokenUsage>,
    pub(crate) cost: Option<MicroUsd>,
    pub(crate) attempts: Arc<AtomicU32>,
}

impl Observed {
    /// A decoded reply and what it was charged (zero on a free client).
    pub(crate) fn reply(&mut self, resp: &MessagesResponse, cost: MicroUsd) {
        self.usage = Some(resp.usage.tokens);
        self.cost = Some(cost);
    }
}

/// The fixed name of a call's outcome: `ok`, or one per [`LlmError`] variant.
pub(crate) fn outcome(result: &Result<MessagesResponse, LlmError>) -> &'static str {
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

/// The span of one call, before it is sent: `role`, the configured `model` (a live client's key
/// replaced, D50 d) and `structured`; the end fields are recorded by [`finish`].
pub(crate) fn start(client: &LlmClient, role: Role, req: &MessagesRequest) -> Span {
    let mut model = req.model.clone();
    client.scrub(&mut model);
    tracing::info_span!(
        "complete",
        role = %role,
        model = %model,
        structured = req.format().is_some(),
        outcome = Empty,
        input_tokens = Empty,
        output_tokens = Empty,
        cache_read_tokens = Empty,
        cache_write_tokens = Empty,
        retries = Empty,
        cost_micro_usd = Empty,
        ms = Empty,
    )
}

/// Records the end fields of `span`: tokens are zero and the cost zero when no reply was
/// decoded (nothing sent, a transport error, an undecodable reply); a refusal's cost is its
/// settled charge.
pub(crate) fn finish(
    span: &Span,
    result: &Result<MessagesResponse, LlmError>,
    observed: &Observed,
    started: Instant,
) {
    let usage = observed.usage.unwrap_or_default();
    let cost = match result {
        Err(LlmError::Refused { cost, .. }) => cost.total(),
        _ => observed.cost.unwrap_or(MicroUsd::ZERO),
    };
    let retries = observed.attempts.load(Ordering::Relaxed).saturating_sub(1);
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    span.record("outcome", outcome(result));
    span.record("input_tokens", usage.input_tokens);
    span.record("output_tokens", usage.output_tokens);
    span.record("cache_read_tokens", usage.cache_read_tokens());
    span.record("cache_write_tokens", usage.cache_write_tokens());
    span.record("retries", retries);
    span.record("cost_micro_usd", cost.0);
    span.record("ms", ms);
}

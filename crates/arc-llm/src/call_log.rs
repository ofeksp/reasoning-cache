//! Per-call observations of an [`crate::LlmClient`] (D62, the `live-lite` report): opt-in
//! ([`crate::LlmClient::with_call_log`]), read-only, and never a way to send anything. Each
//! [`crate::LlmClient::complete`] that runs to an outcome appends one [`CallRecord`]; a call
//! whose future is dropped leaves none.

use crate::Role;
use crate::pricing::{MicroUsd, json_len};
use crate::wire::{MessagesRequest, MessagesResponse, OutputFormat, StopReason, Usage};

/// One [`crate::LlmClient::complete`] call as the client saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CallRecord {
    /// The role it was made for.
    pub role: Role,
    /// The requested model.
    pub model: String,
    /// The request's `max_tokens`.
    pub max_tokens: u32,
    /// The request's D17 fallback models.
    pub fallbacks: Vec<String>,
    /// Messages in the request (a re-ask has more than one).
    pub messages: usize,
    /// The request's serialised bytes ([`json_len`]), `None` if it does not serialise.
    pub request_bytes: Option<u64>,
    /// The reply schema the request carried (`output_config.format`), serialised.
    pub schema: Option<String>,
    /// What the budget guard reserved for it (paid clients; `None` when refused before
    /// reserving).
    pub reservation: Option<MicroUsd>,
    /// Whether the transport returned a 2xx body (decodable or not).
    pub replied: bool,
    /// The model that served it (a live client's key replaced, D50 d).
    pub served_model: Option<String>,
    /// The reply's usage, as the API reported it.
    pub usage: Option<Usage>,
    /// The reply's stop reason.
    pub stop_reason: Option<StopReason>,
    /// What it was charged (paid clients; settled replies, including one above its
    /// reservation).
    pub cost: Option<MicroUsd>,
}

impl CallRecord {
    /// The request half of a record.
    pub(crate) fn of(role: Role, req: &MessagesRequest) -> Self {
        let schema = req
            .format()
            .and_then(|OutputFormat::JsonSchema { schema }| serde_json::to_string(schema).ok());
        Self {
            role,
            model: req.model.clone(),
            max_tokens: req.max_tokens.get(),
            fallbacks: req
                .fallbacks
                .iter()
                .flatten()
                .map(|f| f.model.clone())
                .collect(),
            messages: req.messages.len(),
            request_bytes: json_len(req).ok(),
            schema,
            reservation: None,
            replied: false,
            served_model: None,
            usage: None,
            stop_reason: None,
            cost: None,
        }
    }

    /// The reply half, from a decoded reply.
    pub(crate) fn reply(&mut self, resp: &MessagesResponse) {
        self.replied = true;
        self.served_model = Some(resp.model.clone());
        self.usage = Some(resp.usage.clone());
        self.stop_reason = Some(resp.stop_reason.clone());
    }
}

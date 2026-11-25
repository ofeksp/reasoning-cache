//! Per-call observations of an [`crate::LlmClient`] (D62, the `live-lite` report): opt-in
//! ([`crate::LlmClient::with_call_log`]), read-only, and never a way to send anything. Each
//! [`crate::LlmClient::complete`] that runs to an outcome appends one [`CallRecord`] when it
//! finishes (so concurrent calls appear in the order they finished); a call whose future is
//! dropped leaves none. At most [`CALL_LOG_CAP`] records are kept; later ones are only counted
//! ([`crate::LlmClient::call_log_dropped`]), so a long-lived client cannot grow it without bound.

use serde_json::Value;

use crate::Role;
use crate::pricing::{MicroUsd, json_len};
use crate::wire::{
    IterationKind, MessagesRequest, MessagesResponse, OutputFormat, StopReason, Usage,
};

/// Most records a call log keeps.
pub const CALL_LOG_CAP: usize = 1024;

/// The records and the count of those over [`CALL_LOG_CAP`].
#[derive(Debug, Default)]
pub(crate) struct CallLog {
    pub(crate) records: Vec<CallRecord>,
    pub(crate) dropped: u64,
}

impl CallLog {
    /// Keep `record`, or count it when the log is full.
    pub(crate) fn push(&mut self, record: CallRecord) {
        if self.records.len() < CALL_LOG_CAP {
            self.records.push(record);
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }
}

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

    /// Apply `scrub` to every string the record holds: the requested model, fallbacks, the
    /// schema, the served model, an unknown stop reason, and usage's extra fields and
    /// iterations (their models, unknown kinds and extra fields). A live client passes its key
    /// redactor (D50 d).
    pub(crate) fn scrub(&mut self, scrub: &dyn Fn(&mut String)) {
        scrub(&mut self.model);
        if let Some(s) = self.schema.as_mut() {
            scrub(s);
        }
        self.fallbacks.iter_mut().for_each(scrub);
        if let Some(m) = self.served_model.as_mut() {
            scrub(m);
        }
        if let Some(StopReason::Other(s)) = self.stop_reason.as_mut() {
            scrub(s);
        }
        if let Some(u) = self.usage.as_mut() {
            u.extra.values_mut().for_each(|v| strings(v, scrub));
            for it in u.iterations.iter_mut().flatten() {
                scrub(&mut it.model);
                if let IterationKind::Other(k) = &mut it.kind {
                    scrub(k);
                }
                it.extra.values_mut().for_each(|v| strings(v, scrub));
            }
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

/// Apply `scrub` to every string in `v` (keys included).
fn strings(v: &mut Value, scrub: &dyn Fn(&mut String)) {
    match v {
        Value::String(s) => scrub(s),
        Value::Array(a) => a.iter_mut().for_each(|v| strings(v, scrub)),
        Value::Object(m) => {
            let old = std::mem::take(m);
            for (mut k, mut v) in old {
                scrub(&mut k);
                strings(&mut v, scrub);
                m.insert(k, v);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

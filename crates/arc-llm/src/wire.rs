//! Serde types for the Anthropic Messages API (non-streaming, D19).
//!
//! Shapes follow the Claude API docs (`anthropic-version: 2026-10-21`). Sampling knobs
//! (`temperature`, `top_p`, `top_k`) and `budget_tokens` are deliberately absent: they
//! return HTTP 400 on Opus 5.5 / Haiku 5.5, so the paper's §3.4 settings are replaced by
//! adaptive thinking + `effort` (D9).

use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

use serde_json::{Map, Value};

use crate::schema::JsonSchema;
use crate::transport::{RawReply, TransportError};

/// Request body for `POST /v1/messages`. Every optional field is omitted when `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MessagesRequest {
    /// Model ID, e.g. `claude-opus-5-5`.
    pub model: String,
    /// Output token cap (thinking included). Never 0; serialises as a plain number.
    pub max_tokens: NonZeroU32,
    /// Conversation turns.
    pub messages: Vec<Message>,
    /// System prompt as text blocks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<Vec<SystemBlock>>,
    /// Thinking mode. Only adaptive thinking is representable (§3.4 via D9).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<Thinking>,
    /// Output configuration carrying the per-role `effort` (§3.4 via D9).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_config: Option<OutputConfig>,
    /// Top-level automatic prompt caching.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
    /// Server-side refusal fallbacks (needs beta `server-side-fallback-2026-07-01`, D17).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallbacks: Option<Vec<FallbackEntry>>,
}

impl MessagesRequest {
    /// The structured-output format this request carries, if any (D61 a).
    pub fn format(&self) -> Option<&OutputFormat> {
        self.output_config.as_ref()?.format.as_ref()
    }
}

/// Thinking configuration. A one-variant enum so `{"type":"disabled"}` and
/// `budget_tokens` cannot be expressed (§3.4, D9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Thinking {
    /// `{"type":"adaptive","display":...}`: the model decides how much to think.
    Adaptive {
        /// Whether thinking text is returned summarized or omitted.
        display: ThinkingDisplay,
    },
}

/// How thinking content is returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingDisplay {
    /// Summarized thinking text.
    Summarized,
    /// Thinking text omitted (signature only).
    Omitted,
}

/// `output_config` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputConfig {
    /// Reasoning effort; replaces the paper's thinking budget (§3.4, D9).
    pub effort: Effort,
    /// Structured-output format (D61 a). `None` is omitted, so a request without a format
    /// serialises byte for byte as before M5/03. Build it with
    /// [`crate::RoleConfig::structured_request`], which also checks the model (D61 c).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<OutputFormat>,
}

impl OutputConfig {
    /// `{"effort": <effort>}`, no format.
    pub const fn effort(effort: Effort) -> Self {
        Self {
            effort,
            format: None,
        }
    }
}

/// `output_config.format`: `{"type":"json_schema","schema":{..}}` (GA structured outputs,
/// no beta header; D61 a). The schema is a [`JsonSchema`], so it passed the subset check
/// (D61 b) and keeps its property order on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutputFormat {
    /// A JSON schema the reply's text must match.
    JsonSchema {
        /// The checked schema.
        schema: JsonSchema,
    },
}

/// Reasoning effort level (§3.4 via D9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    /// `low`
    Low,
    /// `medium`
    Medium,
    /// `high`
    High,
    /// `xhigh`
    XHigh,
    /// `max`
    Max,
}

impl Effort {
    /// Parse the exact wire spelling (`low` … `max`); anything else is `None`.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "low" => Effort::Low,
            "medium" => Effort::Medium,
            "high" => Effort::High,
            "xhigh" => Effort::XHigh,
            "max" => Effort::Max,
            _ => return None,
        })
    }
}

/// `cache_control`: `{"type":"ephemeral"}` (5 min) or `{"type":"ephemeral","ttl":"1h"}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum CacheControl {
    /// Ephemeral cache entry.
    Ephemeral {
        /// `None` = default 5-minute TTL (field omitted).
        #[serde(skip_serializing_if = "Option::is_none")]
        ttl: Option<ExplicitTtl>,
    },
}

/// The only explicit TTL we send (`"1h"`); the 5-minute default is sent as no `ttl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ExplicitTtl {
    /// `"1h"`
    #[serde(rename = "1h")]
    OneHour,
}

impl CacheControl {
    /// `{"type":"ephemeral"}`
    pub const fn ephemeral() -> Self {
        CacheControl::Ephemeral { ttl: None }
    }
    /// `{"type":"ephemeral","ttl":"1h"}`
    pub const fn ephemeral_1h() -> Self {
        CacheControl::Ephemeral {
            ttl: Some(ExplicitTtl::OneHour),
        }
    }
}

/// Cache lifetime, as configured per role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheTtl {
    /// 5 minutes (API default).
    FiveMinutes,
    /// 1 hour.
    OneHour,
}

impl From<CacheTtl> for CacheControl {
    fn from(ttl: CacheTtl) -> Self {
        match ttl {
            CacheTtl::FiveMinutes => CacheControl::ephemeral(),
            CacheTtl::OneHour => CacheControl::ephemeral_1h(),
        }
    }
}

/// One entry of the `fallbacks` array: `{"model":"..."}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FallbackEntry {
    /// Fallback model ID.
    pub model: String,
}

/// A system prompt text block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename = "text")]
pub struct SystemBlock {
    /// Block text.
    pub text: String,
    /// Optional cache breakpoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
}

impl SystemBlock {
    /// A text block without a cache breakpoint.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            cache_control: None,
        }
    }
    /// Put a cache breakpoint on this block.
    #[must_use]
    pub fn with_cache_control(mut self, cc: CacheControl) -> Self {
        self.cache_control = Some(cc);
        self
    }
}

/// Speaker of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    /// `user`
    User,
    /// `assistant`
    Assistant,
}

/// One conversation turn in a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    /// Speaker.
    pub role: MessageRole,
    /// Content blocks.
    pub content: Vec<InputBlock>,
}

impl Message {
    /// A user turn with a single text block.
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: vec![InputBlock::Text {
                text: text.into(),
                cache_control: None,
            }],
        }
    }
}

/// A request content block. Thinking blocks are passed back unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputBlock {
    /// Text, with an optional cache breakpoint.
    Text {
        /// Text.
        text: String,
        /// Optional cache breakpoint.
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    /// A thinking block returned by the model.
    Thinking {
        /// Thinking text, sent back exactly as received: `Some("")` or `None` (absent)
        /// under `display: "omitted"` (D20).
        #[serde(skip_serializing_if = "Option::is_none")]
        thinking: Option<String>,
        /// Opaque signature.
        signature: String,
    },
    /// An encrypted thinking block.
    RedactedThinking {
        /// Opaque data.
        data: String,
    },
    /// A response block echoed verbatim (`fallback` markers, unknown types). It serialises
    /// through [`ContentBlock`]'s own `Serialize`, so it is exactly what was received
    /// (unmodelled fallback fields included). Build arbitrary JSON with
    /// `Raw(ContentBlock::Unknown(value))`.
    #[serde(untagged)]
    Raw(ContentBlock),
}

impl InputBlock {
    /// The `type` this block has on the wire, whichever variant built it; `None` if it
    /// serialises to a non-object or to an object without a string `type` (D48).
    pub(crate) fn wire_type(&self) -> Option<&str> {
        Some(match self {
            InputBlock::Text { .. } | InputBlock::Raw(ContentBlock::Text { .. }) => "text",
            InputBlock::Thinking { .. } | InputBlock::Raw(ContentBlock::Thinking { .. }) => {
                "thinking"
            }
            InputBlock::RedactedThinking { .. }
            | InputBlock::Raw(ContentBlock::RedactedThinking { .. }) => "redacted_thinking",
            InputBlock::Raw(ContentBlock::Fallback { .. }) => "fallback",
            InputBlock::Raw(ContentBlock::Unknown(v)) => return v.get("type")?.as_str(),
        })
    }
}

/// Response body of `POST /v1/messages`. Unmodelled top-level, `usage`, iteration and
/// fallback-block fields are kept in `extra` maps and re-serialise unchanged; unmodelled
/// fields of known `text` / `thinking` / `redacted_thinking` blocks are **dropped**. The
/// faithful record for replay is the raw [`RawReply::body`], not this type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagesResponse {
    /// Message ID.
    pub id: String,
    /// Model that **served** the call (differs from the request after a fallback).
    pub model: String,
    /// Always `assistant`.
    pub role: MessageRole,
    /// Content blocks.
    pub content: Vec<ContentBlock>,
    /// Why generation stopped.
    pub stop_reason: StopReason,
    /// Extra detail, e.g. for refusals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_details: Option<StopDetails>,
    /// Token usage.
    pub usage: Usage,
    /// Fields this crate does not model (e.g. `type`, `stop_sequence`).
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl MessagesResponse {
    /// Concatenation of all `text` blocks. Never includes thinking (D20).
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Whether the model refused (`stop_reason == "refusal"`).
    pub fn is_refusal(&self) -> bool {
        self.stop_reason == StopReason::Refusal
    }
}

/// Decode a 2xx body. Errors carry serde's message (with line/column) and the body,
/// truncated to [`MAX_DECODE_BODY`](crate::transport::MAX_DECODE_BODY) bytes.
pub fn decode_response(reply: &RawReply) -> Result<MessagesResponse, TransportError> {
    serde_json::from_str(&reply.body).map_err(|e| TransportError::decode(&e, &reply.body))
}

/// Usage and serving model of a call, for settling its cost.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ServedUsage {
    /// Model that served the call; prices top-level usage when there are no iterations.
    pub model: String,
    /// Token usage.
    pub usage: Usage,
}

/// Decode only `model` and `usage` from a 2xx body, ignoring everything else. Lets the
/// budget guard settle a paid call whose full [`decode_response`] failed.
///
/// Pass the full [`RawReply::body`], **never** [`TransportError::Decode`]'s `body`: that one
/// is truncated, and `usage` comes after `content`, so it is likely cut off.
pub fn usage_from_body(body: &str) -> Option<ServedUsage> {
    serde_json::from_str(body).ok()
}

/// Block types decoded into typed variants; anything else is kept as
/// [`ContentBlock::Unknown`].
const KNOWN_BLOCKS: [&str; 4] = ["text", "thinking", "redacted_thinking", "fallback"];

/// A response content block. Unknown types are kept whole in [`ContentBlock::Unknown`]; a
/// known type with bad fields is a decode error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// Text.
    Text {
        /// Text.
        text: String,
    },
    /// Thinking.
    Thinking {
        /// Thinking text. Opus 5.5 never returns raw thinking: `""` or absent under
        /// `display: "omitted"` (D20). Nothing may depend on it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thinking: Option<String>,
        /// Opaque signature.
        signature: String,
    },
    /// Encrypted thinking.
    RedactedThinking {
        /// Opaque data.
        data: String,
    },
    /// A server-side fallback happened (D17). Must be echoed back where it appeared.
    Fallback {
        /// Model that was replaced.
        from: ModelRef,
        /// Model that took over.
        to: ModelRef,
        /// What caused it.
        trigger: FallbackTrigger,
        /// Unmodelled outer fields (siblings of `from` / `to` / `trigger`), kept so the
        /// block is echoed exactly. Keys `type`, `from`, `to` and `trigger` here are never
        /// serialised (the modelled fields win).
        #[serde(flatten)]
        extra: Map<String, Value>,
    },
    /// Any block type this crate does not know yet, kept whole. Handled by the manual
    /// impls below, so the derived (tagged) code reports precise field errors.
    #[serde(skip)]
    Unknown(Value),
}

/// Keys a fallback block models itself; its `extra` never emits them (D48).
const FALLBACK_KEYS: [&str; 4] = ["type", "from", "to", "trigger"];

impl Serialize for ContentBlock {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            ContentBlock::Unknown(v) => v.serialize(s),
            // Decoding never puts these keys in `extra`; a hand-built block could, and a
            // second `type` would make the wire type differ from what the guard classifies.
            ContentBlock::Fallback {
                from,
                to,
                trigger,
                extra,
            } if FALLBACK_KEYS.iter().any(|k| extra.contains_key(*k)) => {
                let mut extra = extra.clone();
                extra.retain(|k, _| !FALLBACK_KEYS.contains(&k.as_str()));
                let (from, to, trigger) = (from.clone(), to.clone(), trigger.clone());
                let block = ContentBlock::Fallback {
                    from,
                    to,
                    trigger,
                    extra,
                };
                ContentBlock::serialize(&block, s)
            }
            known => ContentBlock::serialize(known, s),
        }
    }
}

impl<'de> Deserialize<'de> for ContentBlock {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        match v.get("type").and_then(Value::as_str) {
            Some(t) if KNOWN_BLOCKS.contains(&t) => {
                let t = t.to_owned();
                ContentBlock::deserialize(v)
                    .map_err(|e| serde::de::Error::custom(format!("{t} block: {e}")))
            }
            _ => Ok(ContentBlock::Unknown(v)),
        }
    }
}

impl ContentBlock {
    /// The request block that sends this back unchanged. Text loses nothing (responses
    /// carry no `cache_control`); fallback and unknown blocks pass through as
    /// [`InputBlock::Raw`].
    pub fn into_input(self) -> InputBlock {
        match self {
            ContentBlock::Text { text } => InputBlock::Text {
                text,
                cache_control: None,
            },
            ContentBlock::Thinking {
                thinking,
                signature,
            } => InputBlock::Thinking {
                thinking,
                signature,
            },
            ContentBlock::RedactedThinking { data } => InputBlock::RedactedThinking { data },
            raw @ (ContentBlock::Fallback { .. } | ContentBlock::Unknown(_)) => {
                InputBlock::Raw(raw)
            }
        }
    }

    /// Borrowing form of [`ContentBlock::into_input`].
    pub fn to_input(&self) -> InputBlock {
        self.clone().into_input()
    }
}

/// `{"model":"..."}` inside a fallback block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    /// Model ID.
    pub model: String,
    /// Unmodelled fields, kept so the block is echoed exactly.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Why a fallback fired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FallbackTrigger {
    /// Trigger type, e.g. `refusal`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Optional category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Unmodelled fields, kept so the block is echoed exactly.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Why generation stopped. Unknown values are kept in [`StopReason::Other`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum StopReason {
    /// `end_turn`
    EndTurn,
    /// `max_tokens`
    MaxTokens,
    /// `stop_sequence`
    StopSequence,
    /// `tool_use`
    ToolUse,
    /// `pause_turn`
    PauseTurn,
    /// `refusal`
    Refusal,
    /// Any other value.
    Other(String),
}

impl From<String> for StopReason {
    fn from(s: String) -> Self {
        match s.as_str() {
            "end_turn" => StopReason::EndTurn,
            "max_tokens" => StopReason::MaxTokens,
            "stop_sequence" => StopReason::StopSequence,
            "tool_use" => StopReason::ToolUse,
            "pause_turn" => StopReason::PauseTurn,
            "refusal" => StopReason::Refusal,
            _ => StopReason::Other(s),
        }
    }
}

impl From<StopReason> for String {
    fn from(r: StopReason) -> Self {
        match r {
            StopReason::EndTurn => "end_turn".into(),
            StopReason::MaxTokens => "max_tokens".into(),
            StopReason::StopSequence => "stop_sequence".into(),
            StopReason::ToolUse => "tool_use".into(),
            StopReason::PauseTurn => "pause_turn".into(),
            StopReason::Refusal => "refusal".into(),
            StopReason::Other(s) => s,
        }
    }
}

/// `stop_details` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopDetails {
    /// Detail type, e.g. `refusal`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Optional category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Optional human-readable explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    /// Optional model the API suggests instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_model: Option<String>,
}

/// Token usage for a call: the shared counters plus per-attempt usage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// The token counters (flattened: same JSON fields as before).
    #[serde(flatten)]
    pub tokens: TokenUsage,
    /// Cache writes split by TTL (deserialised directly, not through the flatten buffer, so
    /// its unknown members are skipped unread).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation: Option<CacheCreation>,
    /// Per-attempt usage (refusals, fallbacks; D16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iterations: Option<Vec<UsageIteration>>,
    /// Fields this crate does not model (declared after `tokens`, which takes its own).
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The token counters of a call ([`Usage`]) or of one attempt ([`UsageIteration`]). The
/// cache counters are `Option` so an absent field stays absent on re-serialisation; read
/// them through [`TokenUsage::cache_write_tokens`] and [`TokenUsage::cache_read_tokens`],
/// which default to 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    /// Uncached input tokens.
    pub input_tokens: u64,
    /// Output tokens (thinking included).
    pub output_tokens: u64,
    /// Tokens written to the cache, as sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
    /// Tokens read from the cache, as sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
}

impl TokenUsage {
    /// `cache_creation_input_tokens`, 0 when absent.
    pub fn cache_write_tokens(&self) -> u64 {
        self.cache_creation_input_tokens.unwrap_or(0)
    }
    /// `cache_read_input_tokens`, 0 when absent.
    pub fn cache_read_tokens(&self) -> u64 {
        self.cache_read_input_tokens.unwrap_or(0)
    }
    /// Cache writes as `(5m, 1h)` for pricing, never fewer than
    /// [`TokenUsage::cache_write_tokens`] in all. The level's `cache_creation` `breakdown`
    /// is used as given; any part of the total it does not cover, or all of it when there is
    /// no breakdown, counts at the dearer 1h rate (conservative, spec 02).
    pub(crate) fn cache_write_split(&self, breakdown: Option<CacheCreation>) -> (u64, u64) {
        let total = self.cache_write_tokens();
        breakdown.map_or((0, total), |c| {
            let (m5, h1) = (c.ephemeral_5m_input_tokens, c.ephemeral_1h_input_tokens);
            (
                m5,
                h1.saturating_add(total.saturating_sub(m5.saturating_add(h1))),
            )
        })
    }
}

impl Usage {
    /// Cache writes as `(5m, 1h)` for pricing, from this level's own `cache_creation`.
    pub fn cache_write_split(&self) -> (u64, u64) {
        self.tokens.cache_write_split(self.cache_creation)
    }
}

impl UsageIteration {
    /// Cache writes as `(5m, 1h)` for pricing, from this attempt's own `cache_creation`.
    pub fn cache_write_split(&self) -> (u64, u64) {
        self.tokens.cache_write_split(self.cache_creation)
    }
}

/// Cache writes split by TTL. Both fields are always present when the object is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheCreation {
    /// Written with the 5-minute TTL.
    pub ephemeral_5m_input_tokens: u64,
    /// Written with the 1-hour TTL.
    pub ephemeral_1h_input_tokens: u64,
}

/// Usage of one attempt within a call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageIteration {
    /// Attempt kind.
    #[serde(rename = "type")]
    pub kind: IterationKind,
    /// Model that ran this attempt.
    pub model: String,
    /// The attempt's token counters (flattened: same JSON fields as before).
    #[serde(flatten)]
    pub tokens: TokenUsage,
    /// Cache writes split by TTL (deserialised directly, as in [`Usage`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation: Option<CacheCreation>,
    /// Fields this crate does not model (declared after `tokens`, which takes its own).
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Kind of a usage iteration. Unknown values are kept in [`IterationKind::Other`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum IterationKind {
    /// `message`: the original attempt.
    Message,
    /// `fallback_message`: an attempt by a fallback model.
    FallbackMessage,
    /// Any other value.
    Other(String),
}

impl From<String> for IterationKind {
    fn from(s: String) -> Self {
        match s.as_str() {
            "message" => IterationKind::Message,
            "fallback_message" => IterationKind::FallbackMessage,
            _ => IterationKind::Other(s),
        }
    }
}

impl From<IterationKind> for String {
    fn from(k: IterationKind) -> Self {
        match k {
            IterationKind::Message => "message".into(),
            IterationKind::FallbackMessage => "fallback_message".into(),
            IterationKind::Other(s) => s,
        }
    }
}

/// Error body: `{"type":"error","error":{"type","message"},"request_id"}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ApiErrorBody {
    /// Always `error`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The error.
    pub error: ApiErrorDetail,
    /// Request ID, if present.
    #[serde(default)]
    pub request_id: Option<String>,
}

/// `error` object inside [`ApiErrorBody`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ApiErrorDetail {
    /// Error type, e.g. `overloaded_error`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Message.
    pub message: String,
}

#[cfg(test)]
mod tests;

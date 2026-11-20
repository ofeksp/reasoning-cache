//! Serde types for the Anthropic Messages API (non-streaming, D19).
//!
//! Shapes follow the Claude API docs (`anthropic-version: 2026-10-21`). Sampling knobs
//! (`temperature`, `top_p`, `top_k`) and `budget_tokens` are deliberately absent: they
//! return HTTP 400 on Opus 5.5 / Haiku 5.5, so the paper's §3.4 settings are replaced by
//! adaptive thinking + `effort` (D9).

use serde::{Deserialize, Serialize};

/// Request body for `POST /v1/messages`. Every optional field is omitted when `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MessagesRequest {
    /// Model ID, e.g. `claude-opus-5-5`.
    pub model: String,
    /// Output token cap (thinking included).
    pub max_tokens: u32,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct OutputConfig {
    /// Reasoning effort; replaces the paper's thinking budget (§3.4, D9).
    pub effort: Effort,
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
}

/// Response body of `POST /v1/messages`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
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
    #[serde(default)]
    pub stop_details: Option<StopDetails>,
    /// Token usage.
    pub usage: Usage,
}

impl MessagesResponse {
    /// Concatenation of all `text` blocks.
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Whether the model refused.
    pub fn is_refusal(&self) -> bool {
        self.stop_reason == StopReason::Refusal
    }
}

/// A response content block. Unknown types deserialize to [`ContentBlock::Unknown`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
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
        #[serde(default)]
        thinking: Option<String>,
        /// Opaque signature.
        signature: String,
    },
    /// Encrypted thinking.
    RedactedThinking {
        /// Opaque data.
        data: String,
    },
    /// A server-side fallback happened (D17).
    Fallback {
        /// Model that was replaced.
        from: ModelRef,
        /// Model that took over.
        to: ModelRef,
        /// What caused it.
        trigger: FallbackTrigger,
    },
    /// Any block type this crate does not know yet.
    #[serde(other)]
    Unknown,
}

impl ContentBlock {
    /// The request block that passes this back unchanged; `None` for blocks that are not
    /// sent back (fallback markers, unknown types).
    pub fn to_input(&self) -> Option<InputBlock> {
        match self {
            ContentBlock::Text { text } => Some(InputBlock::Text {
                text: text.clone(),
                cache_control: None,
            }),
            ContentBlock::Thinking {
                thinking,
                signature,
            } => Some(InputBlock::Thinking {
                thinking: thinking.clone(),
                signature: signature.clone(),
            }),
            ContentBlock::RedactedThinking { data } => {
                Some(InputBlock::RedactedThinking { data: data.clone() })
            }
            ContentBlock::Fallback { .. } | ContentBlock::Unknown => None,
        }
    }
}

/// `{"model":"..."}` inside a fallback block.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelRef {
    /// Model ID.
    pub model: String,
}

/// Why a fallback fired.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FallbackTrigger {
    /// Trigger type, e.g. `refusal`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Optional category.
    #[serde(default)]
    pub category: Option<String>,
}

/// Why generation stopped. Unknown values are kept in [`StopReason::Other`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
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

/// `stop_details` object.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StopDetails {
    /// Detail type, e.g. `refusal`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Optional category.
    #[serde(default)]
    pub category: Option<String>,
    /// Optional human-readable explanation.
    #[serde(default)]
    pub explanation: Option<String>,
    /// Optional model the API suggests instead.
    #[serde(default)]
    pub recommended_model: Option<String>,
}

/// Token usage for a call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Usage {
    /// Uncached input tokens.
    pub input_tokens: u64,
    /// Output tokens (thinking included).
    pub output_tokens: u64,
    /// Tokens written to the cache.
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    /// Tokens read from the cache.
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    /// Cache writes split by TTL.
    #[serde(default)]
    pub cache_creation: Option<CacheCreation>,
    /// Per-attempt usage (refusals, fallbacks; D16).
    #[serde(default)]
    pub iterations: Option<Vec<UsageIteration>>,
}

/// Cache writes split by TTL.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct CacheCreation {
    /// Written with the 5-minute TTL.
    #[serde(default)]
    pub ephemeral_5m_input_tokens: u64,
    /// Written with the 1-hour TTL.
    #[serde(default)]
    pub ephemeral_1h_input_tokens: u64,
}

/// Usage of one attempt within a call.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UsageIteration {
    /// Attempt kind.
    #[serde(rename = "type")]
    pub kind: IterationKind,
    /// Model that ran this attempt.
    pub model: String,
    /// Uncached input tokens.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Tokens written to the cache.
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    /// Tokens read from the cache.
    #[serde(default)]
    pub cache_read_input_tokens: u64,
}

/// Kind of a usage iteration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IterationKind {
    /// The original attempt.
    Message,
    /// An attempt by a fallback model.
    FallbackMessage,
    /// Any other value.
    #[serde(other)]
    Other,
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
mod tests {
    use super::*;
    use crate::{Role, RoleConfig};
    use serde_json::{Value, json};

    fn fixture(name: &str) -> MessagesResponse {
        let raw = match name {
            "text" => include_str!("../tests/fixtures/wire/text.json"),
            "thinking_text" => include_str!("../tests/fixtures/wire/thinking_text.json"),
            "refusal" => include_str!("../tests/fixtures/wire/refusal.json"),
            "fallback" => include_str!("../tests/fixtures/wire/fallback.json"),
            "unknown_block" => include_str!("../tests/fixtures/wire/unknown_block.json"),
            "unknown_stop_reason" => {
                include_str!("../tests/fixtures/wire/unknown_stop_reason.json")
            }
            other => unreachable!("no fixture {other}"),
        };
        serde_json::from_str(raw).unwrap()
    }

    fn s_request() -> MessagesRequest {
        RoleConfig::default_for(Role::Source)
            .request(
                vec![SystemBlock::text("You are S.")],
                vec![Message::user("What is 2+2?")],
            )
            .unwrap()
    }

    fn keys(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => m.iter().for_each(|(k, v)| {
                out.push(k.clone());
                keys(v, out);
            }),
            Value::Array(a) => a.iter().for_each(|v| keys(v, out)),
            _ => {}
        }
    }

    #[test]
    fn s_request_matches_documented_shape() {
        let got = serde_json::to_value(s_request()).unwrap();
        let want = json!({
            "model": "claude-opus-5-5",
            "max_tokens": 16000,
            "system": [{"type": "text", "text": "You are S."}],
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "What is 2+2?"}]}
            ],
            "thinking": {"type": "adaptive", "display": "omitted"},
            "output_config": {"effort": "high"}
        });
        assert_eq!(got, want);
    }

    #[test]
    fn no_sampling_or_budget_fields_ever_serialised() {
        let mut cfg = RoleConfig::default_for(Role::Builder);
        cfg.cache_ttl = Some(CacheTtl::OneHour);
        cfg.fallbacks = vec!["claude-sonnet-5".into()];
        cfg.thinking_display = ThinkingDisplay::Summarized;
        let req = cfg
            .request(
                vec![SystemBlock::text("sys").with_cache_control(CacheControl::ephemeral())],
                vec![
                    Message::user("q"),
                    Message {
                        role: MessageRole::Assistant,
                        content: vec![
                            InputBlock::Thinking {
                                thinking: Some("t".into()),
                                signature: "s".into(),
                            },
                            InputBlock::RedactedThinking { data: "d".into() },
                        ],
                    },
                ],
            )
            .unwrap();
        let mut all = Vec::new();
        keys(&serde_json::to_value(&req).unwrap(), &mut all);
        for banned in ["temperature", "top_p", "top_k", "budget_tokens", "stream"] {
            assert!(!all.iter().any(|k| k == banned), "{banned} serialised");
        }
        let s = serde_json::to_string(&req).unwrap();
        assert!(!s.contains("null"), "absent fields must be omitted: {s}");
        assert!(!s.contains("disabled"));
        assert!(s.contains(r#""fallbacks":[{"model":"claude-sonnet-5"}]"#));
    }

    #[test]
    fn cache_control_shapes() {
        let five = json!({"type": "ephemeral"});
        let hour = json!({"type": "ephemeral", "ttl": "1h"});
        assert_eq!(
            serde_json::to_value(CacheControl::ephemeral()).unwrap(),
            five
        );
        assert_eq!(
            serde_json::to_value(CacheControl::ephemeral_1h()).unwrap(),
            hour
        );

        for (ttl, want) in [(CacheTtl::FiveMinutes, &five), (CacheTtl::OneHour, &hour)] {
            let mut cfg = RoleConfig::default_for(Role::Source);
            cfg.cache_ttl = Some(ttl);
            let block = SystemBlock::text("sys").with_cache_control(ttl.into());
            let req = serde_json::to_value(cfg.request(vec![block], vec![]).unwrap()).unwrap();
            assert_eq!(&req["cache_control"], want, "top-level");
            assert_eq!(&req["system"][0]["cache_control"], want, "system block");
        }

        let none = serde_json::to_value(s_request()).unwrap();
        assert!(none.get("cache_control").is_none());
    }

    #[test]
    fn parses_plain_text_and_thinking() {
        let r = fixture("text");
        assert_eq!(r.text(), "Hello, world.");
        assert_eq!(r.stop_reason, StopReason::EndTurn);
        assert_eq!(r.usage.cache_read_input_tokens, 0);
        assert!(!r.is_refusal());

        let r = fixture("thinking_text");
        assert_eq!(r.text(), "The answer is 42.");
        assert!(matches!(r.content[0], ContentBlock::Thinking { .. }));
        assert!(matches!(
            r.content[1],
            ContentBlock::RedactedThinking { .. }
        ));
        assert_eq!(r.usage.cache_creation_input_tokens, 2048);
        assert_eq!(r.usage.cache_read_input_tokens, 4096);
        let cc = r.usage.cache_creation.unwrap();
        assert_eq!(
            (cc.ephemeral_5m_input_tokens, cc.ephemeral_1h_input_tokens),
            (0, 2048)
        );
    }

    #[test]
    fn parses_refusal_with_stop_details() {
        let r = fixture("refusal");
        assert!(r.is_refusal());
        assert_eq!(r.text(), "");
        let d = r.stop_details.unwrap();
        assert_eq!(d.kind, "refusal");
        assert_eq!(d.category.as_deref(), Some("cyber"));
        assert!(d.explanation.is_some());
        assert_eq!(d.recommended_model.as_deref(), Some("claude-sonnet-5"));
    }

    #[test]
    fn parses_fallback_iterations() {
        let r = fixture("fallback");
        assert_eq!(r.model, "claude-sonnet-5");
        let ContentBlock::Fallback { from, to, trigger } = &r.content[0] else {
            unreachable!("expected fallback block, got {:?}", r.content[0]);
        };
        assert_eq!(from.model, "claude-opus-5-5");
        assert_eq!(to.model, "claude-sonnet-5");
        assert_eq!(trigger.kind, "refusal");
        assert_eq!(trigger.category.as_deref(), Some("cyber"));
        assert_eq!(r.text(), "Served by the fallback model.");

        let it = r.usage.iterations.unwrap();
        assert_eq!(it.len(), 2);
        assert_eq!(it[0].kind, IterationKind::Message);
        assert_eq!(it[0].model, "claude-opus-5-5");
        assert_eq!(it[0].cache_read_input_tokens, 0);
        assert_eq!(it[1].kind, IterationKind::FallbackMessage);
        assert_eq!(it[1].model, "claude-sonnet-5");
        assert_eq!((it[1].input_tokens, it[1].output_tokens), (40, 30));
        assert_eq!(it[1].cache_read_input_tokens, 10);
    }

    #[test]
    fn unknown_block_and_stop_reason_do_not_fail() {
        let r = fixture("unknown_block");
        assert_eq!(r.content[0], ContentBlock::Unknown);
        assert_eq!(r.text(), "still fine");

        let r = fixture("unknown_stop_reason");
        assert_eq!(
            r.stop_reason,
            StopReason::Other("some_future_reason".into())
        );
        for (s, want) in [
            ("max_tokens", StopReason::MaxTokens),
            ("stop_sequence", StopReason::StopSequence),
            ("tool_use", StopReason::ToolUse),
            ("pause_turn", StopReason::PauseTurn),
            ("refusal", StopReason::Refusal),
        ] {
            assert_eq!(
                serde_json::from_value::<StopReason>(json!(s)).unwrap(),
                want
            );
        }
    }

    #[test]
    fn thinking_block_round_trips() {
        let raw: Value =
            serde_json::from_str(include_str!("../tests/fixtures/wire/thinking_text.json"))
                .unwrap();
        let r = fixture("thinking_text");
        for i in 0..2 {
            let back = serde_json::to_string(&r.content[i].to_input().unwrap()).unwrap();
            let back_value: Value = serde_json::from_str(&back).unwrap();
            assert_eq!(back_value, raw["content"][i], "block {i}");
        }
        // Opaque payloads come back byte-for-byte, not re-encoded.
        let back = serde_json::to_string(&r.content[0].to_input().unwrap()).unwrap();
        assert!(
            back.contains(r#""signature":"EqQBCkYIBxgCKkDsig==""#),
            "{back}"
        );
        let back = serde_json::to_string(&r.content[1].to_input().unwrap()).unwrap();
        assert_eq!(
            back,
            r#"{"type":"redacted_thinking","data":"EmwKAhgBEgy3vRedacted=="}"#
        );
        assert!(ContentBlock::Unknown.to_input().is_none());
    }

    /// D20: Opus 5.5 never returns raw thinking; with `display: "omitted"` the
    /// `thinking` field is `""` or absent. Both parse and round-trip unchanged, and
    /// `text()` never depends on thinking content.
    #[test]
    fn omitted_thinking_empty_or_missing_round_trips() {
        for block in [
            json!({"type": "thinking", "thinking": "", "signature": "sig=="}),
            json!({"type": "thinking", "signature": "sig=="}),
        ] {
            let r: MessagesResponse = serde_json::from_value(json!({
                "id": "m", "model": "claude-opus-5-5", "role": "assistant",
                "content": [block.clone(), {"type": "text", "text": "ok"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 1, "output_tokens": 1}
            }))
            .unwrap();
            assert_eq!(r.text(), "ok");
            let back = serde_json::to_value(r.content[0].to_input().unwrap()).unwrap();
            assert_eq!(back, block);
        }
    }

    #[test]
    fn error_body_deserialises() {
        let e: ApiErrorBody =
            serde_json::from_str(include_str!("../tests/fixtures/wire/error.json")).unwrap();
        assert_eq!(e.kind, "error");
        assert_eq!(e.error.kind, "overloaded_error");
        assert_eq!(e.error.message, "Overloaded");
        assert_eq!(
            e.request_id.as_deref(),
            Some("req_011CSHoEeqs5C35K2UUqR7Fy")
        );
    }
}

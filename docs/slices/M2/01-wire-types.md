# Slice 01: wire-types (M2)

**Branch:** `m2/01-wire-types` **Depends on:** none
**Reviewers:** spec, rust, tests

## Goal
Serde types for the Anthropic Messages API (request, response, usage, errors) and the
per-role configuration (model, effort, max_tokens, thinking display, cache TTL). Plus the
`Transport` trait every later slice plugs into. No IO, no network.

## Paper reference
§3.4 (S/B thinking, T determinism) via **D9**: adaptive thinking + `effort` per role; no
`temperature`, no `budget_tokens` (both return HTTP 400 on Opus 5.5 / Haiku 5.5).
Roles S/B/T/G/J (§2.1, §2.2.1, §3.4).

## Design
Module layout in `crates/arc-llm/src/`: `wire.rs` (API types), `config.rs` (role config),
`transport.rs` (trait). Keep the existing `Role` in `lib.rs` (or move it to `role.rs`).

Request (`MessagesRequest`, `Serialize`), fields as on the wire:
- `model: String`, `max_tokens: u32`, `messages: Vec<Message>`,
  `system: Option<Vec<SystemBlock>>` (text blocks, each with optional `cache_control`),
- `thinking: Option<Thinking>` → `{"type":"adaptive","display":"summarized"|"omitted"}`.
  The type must make `budget_tokens` and `{"type":"disabled"}` unrepresentable.
- `output_config: Option<OutputConfig>` → `{"effort":"low"|"medium"|"high"|"xhigh"|"max"}`.
- `cache_control: Option<CacheControl>` (top-level auto caching) →
  `{"type":"ephemeral"}` or `{"type":"ephemeral","ttl":"1h"}`.
- `fallbacks: Option<Vec<FallbackEntry>>` (`[{"model": "..."}]`, array form only; needs
  beta header `server-side-fallback-2026-07-01`, which slice 04 adds when set).
- **No** `temperature`, `top_p`, `top_k`, `stream` fields at all.
- Message content: `role` user|assistant, content blocks `text` (with optional
  `cache_control`), `thinking` (`thinking`, `signature`), `redacted_thinking` (`data`).
  Thinking blocks must round-trip byte-for-byte (we pass them back unchanged).
- `skip_serializing_if = "Option::is_none"` everywhere so absent ≠ `null`.

Response (`MessagesResponse`, `Deserialize`):
- `id`, `model` (model that **served** the call), `role`, `content: Vec<ContentBlock>`,
  `stop_reason: StopReason`, `stop_details: Option<StopDetails>`, `usage: Usage`.
- `ContentBlock`: `text`, `thinking`, `redacted_thinking`, `fallback`
  (`from.model`, `to.model`, `trigger{type,category}`), and an `Unknown` catch-all
  (`#[serde(other)]`-style; must not fail on new block types).
- `StopReason`: `end_turn`, `max_tokens`, `stop_sequence`, `tool_use`, `pause_turn`,
  `refusal`, plus `Other(String)` for forward compatibility.
- `StopDetails`: `type`, `category: Option<String>`, `explanation: Option<String>`,
  `recommended_model: Option<String>`.
- `Usage`: `input_tokens`, `output_tokens`, `cache_creation_input_tokens` (default 0),
  `cache_read_input_tokens` (default 0), `cache_creation: Option<{ephemeral_5m_input_tokens,
  ephemeral_1h_input_tokens}>`, `iterations: Option<Vec<UsageIteration>>` where an iteration
  has `type` (`message` | `fallback_message`), `model`, and the four token fields.
- Helper `MessagesResponse::text()` (concatenate `text` blocks) and `is_refusal()`.

Error body (`ApiErrorBody`): `{"type":"error","error":{"type","message"},"request_id"}`.

Role config (`RoleConfig { model, effort, max_tokens, thinking_display, cache_ttl, fallbacks }`):
- Defaults (D4, D9): S/B/G/J `claude-opus-5-5`, effort `high`; T `claude-haiku-5-5`,
  effort `low`. `max_tokens` default 16000 (S/B/G/J), 2048 (T). Display `omitted`.
  `fallbacks` default empty (see D17).
- Env overrides through an injected lookup fn (same pattern as `Role::resolve_model`):
  `ARC_MODEL_<ROLE>` (existing), `ARC_EFFORT_<ROLE>`, `ARC_MAX_TOKENS_<ROLE>`.
  Invalid values → `ConfigError` (thiserror), never a silent default.
- `RoleConfig::request(&self, system, messages) -> MessagesRequest` builds a request.
  Haiku has no server-side fallback: building a request with non-empty fallbacks for a
  `claude-haiku-*` model is a `ConfigError`.

Transport (`transport.rs`), **sealed** (private supertrait `sealed::Sealed`) so only
`arc-llm` can define transports and none can bypass the budget guard (slice 04):
```rust
pub trait Transport: sealed::Sealed + Send + Sync + std::fmt::Debug {
    /// Whether calls through this transport cost money (HTTP: true; replay/fake: false).
    fn is_paid(&self) -> bool;
    fn send<'a>(&'a self, req: &'a MessagesRequest)
        -> Pin<Box<dyn Future<Output = Result<MessagesResponse, TransportError>> + Send + 'a>>;
}
```
`TransportError` (thiserror): `Api { status: u16, error_type, message, request_id, retry_after: Option<Duration> }`,
`Network { message: String, sent: bool }` (`sent` = the request may have reached the API: false only for DNS/connect/TLS failures before the body was written; timeouts and drops after that are `sent: true`), `Decode(String)`, `ReplayMiss { key: String }`, `Io(String)`. No `reqwest`
types in the public error. Async runtime: none needed in this slice (boxed future, D7).

Deps: `serde` (derive), `serde_json`, `thiserror` in root `[workspace.dependencies]`
(M1 adds `thiserror = "2"`, `serde_json = "1"` too: same major, one line each).

## Acceptance criteria
- [ ] Request JSON for an S request equals the documented shape exactly (golden test):
      `thinking.type == "adaptive"`, `output_config.effort == "high"`, no `temperature`,
      `top_p`, `top_k`, `budget_tokens` keys anywhere.
- [ ] `cache_control` serialises as `{"type":"ephemeral"}` and `{"type":"ephemeral","ttl":"1h"}`,
      both top-level and on a system text block.
- [ ] Hand-written response fixtures (in `crates/arc-llm/tests/fixtures/wire/`) deserialise:
      plain text, thinking + text, refusal with `stop_details`, fallback with `fallback` block
      and `usage.iterations`, unknown block type, unknown stop reason.
- [ ] Thinking blocks deserialised then serialised back are identical JSON.
- [ ] Error body deserialises into `ApiErrorBody`.
- [ ] Role defaults match D4/D9; env overrides work; invalid effort / max_tokens → error;
      fallbacks on a Haiku model → error.
- [ ] Doc comments cite §3.4 / D9 where effort and thinking are configured.

## Tests to add first
- `arc_llm::wire::tests::s_request_matches_documented_shape`
- `arc_llm::wire::tests::no_sampling_or_budget_fields_ever_serialised`
- `arc_llm::wire::tests::cache_control_shapes`
- `arc_llm::wire::tests::parses_refusal_with_stop_details`
- `arc_llm::wire::tests::parses_fallback_iterations`
- `arc_llm::wire::tests::unknown_block_and_stop_reason_do_not_fail`
- `arc_llm::wire::tests::thinking_block_round_trips`
- `arc_llm::config::tests::defaults_follow_d4_d9`
- `arc_llm::config::tests::env_overrides_and_invalid_values`
- `arc_llm::config::tests::haiku_rejects_fallbacks`

## Out of scope
- HTTP, streaming (non-streaming only in M2; streaming is a follow-up), tool use types,
  pricing, budget, fixtures-as-replay.

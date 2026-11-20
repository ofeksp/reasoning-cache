# Slice 04: http-client (M2)

**Branch:** `m2/04-http-client` **Depends on:** 01, 03, 05
**Reviewers:** spec, rust, tests, security

## Goal
The real Anthropic HTTP transport and the public `LlmClient` that every M4/M5 call goes
through. A paid transport can only be used with a budget guard; the guard runs before any
byte leaves the process.

## Paper reference
Roles S/B/T/G/J (§2.1, §2.2.1, §3.4); D9 (adaptive thinking + effort). Prompt caching of
B's repeated context (`docs/ARCHITECTURE.md#budget-guard-m2`).

## Design
`crates/arc-llm/src/http.rs` and `client.rs`.

**`HttpTransport`** — `pub(crate)`, never exported:
- `reqwest` with `default-features = false, features = ["json", "rustls-tls"]` (no OpenSSL;
  `cargo deny` must pass). `tokio` (rt, macros for tests) as needed (D7).
- `POST {base}/v1/messages`, headers: `x-api-key`, `anthropic-version: 2026-10-21`,
  `content-type: application/json`; `anthropic-beta: server-side-fallback-2026-07-01` only
  when `fallbacks` is set. Non-streaming. Request timeout configurable, default 600 s.
- Base URL default `https://api.anthropic.com`; override `ANTHROPIC_BASE_URL` only accepted if
  `https://`, or `http://` with host `127.0.0.1`/`localhost` (tests). Anything else → error
  (stops sending the key in clear text).
- API key: `secrecy::SecretString`, read from `ANTHROPIC_API_KEY` via the injected lookup;
  exposed only when building the header. `Debug` of every type shows `[redacted]`.
  Key never appears in errors or `Display`.
- Errors: non-2xx → parse `ApiErrorBody` → `TransportError::Api { status, error_type,
  message, request_id, retry_after }` (`retry-after` header in seconds). Undecodable body →
  `Decode` with status, body truncated to 2 KB.
- Retries: 429 (with `retry-after`), 500, 529, connect errors before sending: up to
  `max_retries` (default 2) with backoff (honour `retry-after`, cap 60 s). A 429 without
  `retry-after` (spend cap) is not retried. Retries reuse the same reservation.

**`LlmClient`** — the public entry point:
```rust
pub struct LlmClient { /* roles, transport: Arc<dyn Transport>, guard: Option<BudgetGuard> */ }
impl LlmClient {
    /// Free: replay fixtures from `dir`.
    pub fn replay(roles: RoleConfigs, dir: impl Into<PathBuf>) -> Self;
    /// Free: scripted fake (unit tests in M4/M5).
    pub fn fake(roles: RoleConfigs, fake: FakeTransport) -> Self;
    /// Live: needs ARC_LIVE=1, ANTHROPIC_API_KEY and a BudgetConfig (ARC_BUDGET_USD).
    /// ARC_RECORD=1 additionally wraps the transport in RecordingTransport (fixtures dir
    /// ARC_FIXTURES_DIR). Missing any of these → error, never a silent fallback to live.
    pub fn live_from_env(lookup: impl Fn(&str) -> Option<String>, prices: PriceTable) -> Result<Self, LlmError>;
    pub fn roles(&self) -> &RoleConfigs;
    pub async fn complete(&self, role: Role, req: MessagesRequest) -> Result<MessagesResponse, LlmError>;
    pub fn budget_report(&self) -> Option<RunReport>;
}
```
- `complete`: if `transport.is_paid()`: `guard.reserve(role, &req)?` **then** send; on
  success `settle`; on HTTP error status `settle_failed` (released, nothing billed); on
  timeout/network error **after** the request may have been sent, keep the reservation
  open (counted at estimate, conservative). Non-paid transports skip the guard.
- Invariant enforced by construction: a paid transport without a guard is unrepresentable.
  Make `Transport` a **sealed** trait (private supertrait) so no other crate can add a
  transport that bypasses this; M4/M5 use `fake`/`replay`.
- A refusal (`stop_reason: refusal`) is a successful response: settled and returned, not an
  error. Callers check `is_refusal()`.
- `LlmError` (thiserror): `Budget(BudgetError)`, `Transport(TransportError)`, `Config(..)`,
  `Pricing(..)`.
- Prompt caching: `RoleConfig::cache_ttl` sets top-level `cache_control` (B defaults to
  `5m`; others none). Document how to mark a stable system prefix.

## Acceptance criteria
- [ ] **Guard before HTTP**: with a local mock server (`wiremock`, dev-dep, localhost only)
      and a per-run cap smaller than the request's estimate, `complete` returns
      `LlmError::Budget(WouldExceed{..})` and the mock server received **zero** requests.
      Same for the monthly cap (ledger pre-filled by another run id).
- [ ] Happy path against the mock: correct headers (`x-api-key`, `anthropic-version`, no
      `anthropic-beta` without fallbacks; present with), body = `MessagesRequest` JSON, ledger
      gets reserve + settle with the actual cost.
- [ ] Mock refusal response is returned as `Ok`, settled at the served model's price;
      a fallback response with `iterations` is settled per iteration model.
- [ ] 400/401 → `TransportError::Api` with status/type/request_id, reservation released;
      429 with `retry-after` retried then succeeds; 429 without it not retried.
- [ ] Network timeout after send → `Network { sent: true }` → reservation remains counted;
      connect failure → `sent: false` → released.
- [ ] A refused reservation makes zero transport calls (in-crate counting paid transport).
- [ ] `ANTHROPIC_BASE_URL=http://example.com` rejected; `Debug`/errors never contain the key
      (test with a sentinel key value).
- [ ] `live_from_env` without `ARC_LIVE=1`, without key, or without `ARC_BUDGET_USD` → error.
- [ ] `HttpTransport` is not reachable from outside the crate (doc test with
      `compile_fail`, or a public-API check).

## Tests to add first
- `arc_llm::client::tests::guard_refuses_before_any_http_request` (integration test file
  `crates/arc-llm/tests/guard_http.rs` is fine)
- `arc_llm::client::tests::refused_reservation_makes_zero_transport_calls` (`FakeTransport`-style
  counting transport marked paid, test-only inside the crate: call counter stays 0)
- `arc_llm::client::tests::monthly_cap_refuses_before_http`
- `arc_llm::client::tests::sends_documented_headers_and_settles`
- `arc_llm::client::tests::refusal_is_ok_and_priced_at_served_model`
- `arc_llm::client::tests::api_errors_release_reservation`
- `arc_llm::client::tests::retry_after_honoured_spend_cap_not_retried`
- `arc_llm::client::tests::timeout_keeps_reservation`
- `arc_llm::http::tests::insecure_base_url_rejected`
- `arc_llm::http::tests::key_never_in_debug_or_errors`
- `arc_llm::client::tests::live_requires_explicit_opt_in`

## Out of scope
- Streaming (follow-up), Batch API, tool use, live tests (none are added; the first live
  e2e and fixture recording need the user's OK).

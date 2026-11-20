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

> **Updated 2026-11-20 (manager decisions after slices 03/05):** `HttpTransport` has no
> public constructor; refusals are errors (`LlmError::Refused`, D17); settle errors latch a
> run stop; record mode has a `finish` check; `live_from_env` takes no price table
> (bundled only, D18). The text below is the implemented contract.

**`HttpTransport`** — crate-private type in a private module, no public constructor:
- `reqwest` 0.13 with `default-features = false, features = ["json", "rustls"]` (rustls with
  the aws-lc-rs provider and the platform verifier; no OpenSSL, no system-proxy lookup, no
  HTTP/2; `cargo deny` 0.21 passes). `tokio` (`rt`, `time`; `macros` for tests) (D7).
- `POST {base}/v1/messages`, headers: `x-api-key` (marked sensitive), `anthropic-version:
  2026-10-21`, `content-type: application/json`; `anthropic-beta:
  server-side-fallback-2026-07-01` only when `fallbacks` is non-empty. Non-streaming.
  Whole-request timeout `ARC_HTTP_TIMEOUT_SECS`, default 600 s (D19). Redirects are not
  followed (the key goes only to the configured host).
- Base URL default `https://api.anthropic.com`; override `ANTHROPIC_BASE_URL` only accepted if
  `https://`, or `http://` with host `127.0.0.1`/`localhost` (tests; no proxy for those).
  Anything else, or a URL with credentials → error.
- API key: `secrecy::SecretString`, read from `ANTHROPIC_API_KEY` via the injected lookup;
  exposed only when building the header. Manual `Debug` shows `[redacted]`. The key never
  appears in errors, `Display`, logs or the ledger.
- 2xx → `RawReply { body }`. Non-2xx → `TransportError::from_error_body(status, body,
  retry_after)` (`retry-after` in whole seconds).
- reqwest errors → `Network { message, sent }`: `sent: false` only if `is_connect()` (DNS,
  TCP connect or TLS handshake: the connector failed, nothing was written) or
  `is_builder()`; everything else, including every timeout, is `sent: true`.

**`LlmClient`** — the public entry point and the single paid path:
```rust
pub struct LlmClient { /* roles, mode: Free(transport) | Paid { transport, guard, recorder }, … */ }
impl LlmClient {
    pub fn replay(roles: RoleConfigs, dir: impl Into<PathBuf>) -> Self;            // free
    pub fn fake(roles: RoleConfigs, fake: impl Into<Arc<FakeTransport>>) -> Self;  // free
    /// Needs ARC_LIVE=1, ANTHROPIC_API_KEY and BudgetGuard::from_env (ARC_BUDGET_USD,
    /// bundled prices). ARC_RECORD=1 wraps the transport in RecordingTransport writing to
    /// ARC_FIXTURES_DIR (the key is its secret). Missing any → error, never a fallback.
    pub fn live_from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, LlmError>;
    pub fn with_max_retries(self, n: usize) -> Self;
    pub fn roles(&self) -> &RoleConfigs;
    pub fn is_paid(&self) -> bool;
    pub async fn complete(&self, role: Role, req: MessagesRequest) -> Result<MessagesResponse, LlmError>;
    pub async fn budget_report(&self) -> Result<Option<RunReport>, LlmError>;
    /// Record mode: any `take_record_errors()` → `LlmError::Record`. Else the run report.
    pub async fn finish(self) -> Result<Option<RunReport>, LlmError>;
}
```
- `complete` (paid): latched stop? → `RunStopped`. `guard.reserve` in `spawn_blocking` (it
  blocks on a file lock and fsync), **then** send with retries on that one reservation,
  then settle the final outcome in `spawn_blocking`: `settle_reply(&raw)` on 2xx,
  `settle_failed(&err)` on a transport error (released for `Api` and `Network { sent: false
  }`, held open at the estimate otherwise).
- Free (`replay`/`fake`) skip the guard. A paid transport without a guard is unrepresentable:
  the guard lives inside the `Paid` variant, the only paid transport is crate-private, and a
  `Free` client refuses any transport reporting `is_paid()`. `Transport` stays sealed.
- **Latched stop:** a settle error `Flagged`, `EstimateExceeded`, `Ledger`, `LockTimeout`,
  `UnsafeLedger` or `Io` (also nested in `Undecodable`), or a failed blocking task, latches;
  every later `complete` returns `LlmError::RunStopped { reason }` without reserving or
  sending.
- **Refusal** (`stop_reason: refusal`): settled first, then
  `LlmError::Refused { category, explanation, served_model, cost }` (D17).
- **Retries:** 429 with `retry-after`, 500, 529 and `Network { sent: false }`, up to
  `max_retries` (default 2), `backon` exponential backoff from 1 s, at least `retry-after`,
  capped at 60 s; a `retry-after` above 60 s is not retried, nor is a 429 without it (spend
  cap). The sleep is injectable (tests record it).
- `LlmError` (thiserror): `Budget`, `Transport`, `Config`, `Setup`, `Refused`,
  `RunStopped`, `Record`. (No separate `Pricing`: pricing errors arrive as
  `Budget(Pricing)`.)
- Prompt caching: `RoleConfig::cache_ttl` sets top-level `cache_control` (B defaults to
  `5m`; others none). A stable system prefix is marked with
  `SystemBlock::with_cache_control` on its last block (module docs of `client`).

## Acceptance criteria
- [x] **Guard before HTTP**: with a local mock server (`wiremock`, dev-dep, localhost only)
      and a per-run cap smaller than the request's estimate, `complete` returns
      `LlmError::Budget(WouldExceed{..})` and the mock server received **zero** requests.
      Same for the monthly cap (ledger pre-filled by another run id).
- [x] Happy path against the mock: correct headers (`x-api-key`, `anthropic-version`,
      `content-type`, no `anthropic-beta` without fallbacks; present with), body =
      `MessagesRequest` JSON, ledger gets reserve + settle with the actual cost.
- [x] Mock refusal response → `LlmError::Refused`, settled at the served model's price;
      a fallback response with `iterations` is settled per iteration model.
- [x] 400/401 → `TransportError::Api` with status/type/request_id, reservation released;
      429 with `retry-after` retried then succeeds; 429 without it not retried.
- [x] Network timeout after send → `Network { sent: true }` → reservation remains counted;
      connect failure → `sent: false` → retried, then released.
- [x] A refused reservation makes zero transport calls (`FakeTransport::paid_for_test`).
- [x] `ANTHROPIC_BASE_URL=http://example.com` rejected; `Debug` (incl.
      `RecordingTransport<HttpTransport>`), errors and the ledger never contain the key
      (sentinel key value).
- [x] `live_from_env` without `ARC_LIVE=1`, without key, or without `ARC_BUDGET_USD` → error.
- [x] Latched stop after a `Flagged` settle.
- [x] Record mode: a fixture that could not be written fails `finish`.
- [x] `HttpTransport` is not reachable from outside the crate (`compile_fail` doctests).
- [x] Tests use the crate-private guard constructor with a temp ledger; none touches the
      real per-user ledger.

## Tests
- `client::tests::refused_reservation_makes_zero_transport_calls`
- `client::tests::guard_refuses_before_any_http_request`
- `client::tests::monthly_cap_refuses_before_http`
- `client::tests::sends_documented_headers_and_settles`
- `client::tests::fallback_sends_beta_header_and_settles_per_model`
- `client::tests::refusal_is_an_error_settled_at_served_model`
- `client::tests::api_errors_release_reservation`
- `client::tests::retry_after_honoured_spend_cap_not_retried`
- `client::tests::overloaded_retried_up_to_max_retries`
- `client::tests::timeout_keeps_reservation`
- `client::tests::connect_failure_releases_reservation`
- `client::tests::latched_stop_after_flagged_settle`, `stop_errors_latch_others_do_not`
- `client::tests::free_clients_skip_the_guard_and_refuse_paid_transports`
- `client::tests::record_errors_fail_the_run`
- `client::tests::live_requires_explicit_opt_in`
- `http::tests::insecure_base_url_rejected`, `from_env_reads_key_base_and_timeout`
- `http::tests::key_never_in_debug_or_errors`, `connect_failure_is_not_sent_and_hides_the_key`

## Out of scope
- Streaming (follow-up), Batch API, tool use, live tests (none are added; the first live
  e2e and fixture recording need the user's OK).

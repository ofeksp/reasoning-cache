# Handoff: M2 / 04-http-client (2026-11-20)

**From:** M2 lead (app session, worktree `m2-model-clients-c62161`) **To:** next lead (via manager)

## Done
- 04-http-client: crate-private `HttpTransport` (reqwest + rustls/aws-lc-rs, OS roots) and the public
  `LlmClient`, the only paid path (PR #36, merged, manager-approved). Two review rounds (spec, rust,
  security, mutation tests in their own worktree). Decision D34; D7 updated (reqwest 0.13 `rustls` feature).
- M2 is complete; see `docs/handoffs/M2-end.md` for the API M4/M5 call.

## Behaviour (D34)
- `complete`: process-wide stop latch (keyed by run id) checked before every attempt → reserve (in
  `spawn_blocking`) → send → settle. Refusal settles, then `LlmError::Refused`.
- Retries (≤2, jittered backoff, `retry-after` floor, ≤60 s): only unbilled outcomes — 429 with
  `retry-after`, 500, 529 JSON API errors, and `Network { sent: false }`. One reservation for all attempts.
- Held open (`sent: true`, never released, never retried): timeout after send, truncated body, body > 32 MiB,
  non-API non-2xx (gateway pages), any 3xx (redirects are never followed). Released at $0: API JSON
  errors and pre-send connect failures (10 s connect timeout).
- Latch triggers: `Flagged`, `EstimateExceeded`, `Ledger`, `LockTimeout`, `UnsafeLedger`, `Io` (at reserve or
  settle), failed release, failed guard task, record errors (peeked each call and in `finish`).
- Base URL: `https://`, or loopback-IP `http://` (`localhost` pinned to 127.0.0.1); no userinfo; no proxy;
  errors show only scheme://host:port. Key is a sensitive header built once; `Debug` redacts it.
- No tokio runtime → `SetupError::NoRuntime` (never a panic). The `complete` future is `Send`.

## Accepted / known
- A different `ARC_RUN_ID` in the same process gets a fresh latch and run cap; the monthly cap bounds it.
- Cancelling `complete` mid-call or during backoff leaves the estimate reserved (conservative).
- Size ~750 production lines (manager-accepted; latch + HTTP hardening).

## Follow-ups
- `.env.example`: `ARC_HTTP_TIMEOUT_SECS`, `ARC_RECORD`, `ARC_FIXTURES_DIR`, `ARC_LEDGER_LOCK_TIMEOUT_SECS`.
- Streaming, Batch API; free clients report a refusal's cost as 0.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm
```

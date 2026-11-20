# Handoff: M2 / 05-record-replay (2026-11-20)

**From:** M2 lead (app session, worktree `m2-model-clients-c62161`) **To:** next lead (via manager)

## Done
- 01-wire-types: PR #7, merged. See `M2-01-wire-types.md`.
- 05-record-replay: `ReplayTransport`, `RecordingTransport<T>` and `FakeTransport` in `crates/arc-llm`, plus
  5 hand-written fixtures and the `e2e_replay` test binary. PR #19, merged, manager-approved.
  - Round 1 (spec, rust, tests, security): no blockers.
  - Round 2 (security, fix diff only): found two narrow scrub gaps, which were fixed and re-verified with the
    reviewer's proof of concept.

## In flight
- 02-pricing: PR #18. Round-1 fixes are in, including manager blockers, settle-time modifiers and D24 (proposed).
  Round-2 adversarial upper-bound review is running.
- 06-onnx-embedder: PR #14. Round-1 fixes are in, and the tokenizer is verified against HF `tokenizers`: 19/21 match.
  The 2 differences are literal special tokens, kept as plain text by manager decision. Round-2 security and
  spec review is running. Model digests are still placeholders. Only `tokenizer.json` is pinned (official
  `google/embeddinggemma-2`, commit `f9972ac2…`), downloaded with the user's OK.

## Next
1. `03-budget-guard.md`, after 02 merges. It needs `PriceTable::max_cost` / `cost` / `CallCost`.
2. `04-http-client.md`, after 03.

## Public API added (`arc_llm`)
- `ReplayTransport::new(dir)`: free (`is_paid() == false`). A miss is `TransportError::ReplayMiss { key }`, and it
  holds no inner transport, so it can never reach the network. Any read error other than `NotFound`, a version
  mismatch, or a stored request that differs from the incoming one gives `Io`.
- `RecordingTransport::new(inner, dir, secrets: Vec<SecretString>) -> Result<_, RecordError>` requires ≥1
  non-empty secret.
  - `send` always returns the inner result unchanged.
  - Record failures (`SecretDetected`, `Unscannable`, `Io`) go to `take_record_errors()`. A record run **must**
    check that list.
  - The scrub covers the literal text, every decoded string, nested JSON up to depth 4, and per-field
    concatenations. It refuses bodies that don't parse but contain escapes. Base64 is the one documented gap.
  - It does blocking file IO inside the future, which is fine for user-run recording only.
- `FakeTransport` (public, free):
  - scripting: `push_response`, `push_raw`, `push_error`, `push_api_error(status, body)`;
  - inspection: `requests()`, `last_request()`, `calls()`.

  All work happens at poll time, so a dropped, unpolled future consumes nothing. `FakeTransport::paid_for_test()`
  is `#[cfg(test)] pub(crate)`, for slice 04's zero-calls test inside the crate.
- `replay::request_key(&MessagesRequest)` and `key_of(&Value)` give SHA-256 of the canonical JSON. This relies on
  `serde_json`'s `preserve_order` staying off (D6), and `serde_json_sorts_maps` guards that.
- `TransportError::from_error_body(status, body, retry_after)`: an unparseable body → `Decode`.
- Fixture file: `tests/fixtures/replay/<key>.json` = `{v, request, status, body}`, where `body` is the raw reply
  string. No headers ever, and `retry-after` is not stored, so a replayed 429 has `retry_after: None`.

## Slice 04 approval conditions (manager, 2026-11-20)
1. `HttpTransport` cannot be constructed outside the crate: no `pub fn new`. The only path to a paid transport is
   the guarded `LlmClient` constructor that requires a `BudgetGuard`. A `compile_fail` doctest shows external
   construction fails.
2. `HttpTransport`'s `Debug` is manual, with the key redacted. A test formats
   `RecordingTransport<HttpTransport>` with `{:?}` and asserts the key is absent.
3. A refusal is settled first, then returned as `LlmError::Refused { category, explanation, served_model, cost }`.
4. Record mode turns a non-empty `take_record_errors()` into a run error.
5. A test shows a refused reservation makes zero transport calls, using `paid_for_test()`, plus a wiremock test with
   zero received requests.

## Decisions made (and why)
- Production size about 334 lines of code (about 502 with docs). The manager accepted it with no split.

## Gotchas
- cargo-deny in CI is 0.21.0, which is stricter about unmaintained crates deep in the tree than a local 0.22.
  Reproduce CI's version before trusting a local pass.
- Two PRs adding the same workspace dependency (e.g. `sha2` in #14 and #19) conflict. The second to merge
  unifies on one entry.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm
```

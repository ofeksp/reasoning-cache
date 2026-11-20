# Slice 05: record-replay (M2)

**Branch:** `m2/05-record-replay` **Depends on:** 01
**Reviewers:** spec, rust, tests, security

## Goal
Deterministic, free tests: a `ReplayTransport` that answers from fixture files, a
`RecordingTransport<T>` that wraps any transport and writes scrubbed fixtures, and
a `FakeTransport` for unit tests in M4/M5. Plus the first hand-written fixtures.

## Paper reference
n/a (testing infrastructure; `docs/ARCHITECTURE.md#testing`). Determinism replaces T's
temperature 0 (D9).

## Design
`crates/arc-llm/src/replay.rs` (+ `fake.rs`).
- **Fixture key**: SHA-256 hex of the canonical request JSON (serde_json with sorted keys:
  serialise to `Value` then write with a sorted map; `serde_json` `preserve_order` must be
  off). Dep: `sha2` (+ `hex` or a tiny local hex fn).
- **Fixture file**: `<dir>/<key>.json` =
  `{"v":1, "request": <request JSON>, "status": 200, "response": <body JSON>}`.
  Non-200 recorded too (`response` = error body), replayed as `TransportError::Api`.
  **No headers are ever stored.**
- `ReplayTransport::new(dir)`: `is_paid() == false`. Missing fixture →
  `TransportError::ReplayMiss { key }` with a message naming the key and how to record.
  Never falls through to the network.
- `RecordingTransport<T: Transport>`: `is_paid()` = inner's. Sends via inner, then writes the
  fixture. Before writing, **scrub and fail closed**: if the serialised fixture contains
  `sk-ant-`, `x-api-key`, or the exact API key value passed in via `RecordingTransport::new(inner,
  dir, secrets: Vec<SecretString>)`, return `TransportError::Io("refusing to write fixture:
  secret detected")` and write nothing. Writes are atomic (temp file + rename).
- Only one way to enable recording: `ARC_RECORD=1` read by slice 04's client builder (this
  slice just provides the type). Recording is a live run (`scripts/gate live`, user only).
- `FakeTransport`: scripted queue of `Result<MessagesResponse, TransportError>`, records the
  requests it saw; `is_paid() == false`; `pub` (M4/M5 use it), behind no feature flag.
- Secrets type: `secrecy::SecretString` (dep `secrecy`) so keys never appear in `Debug`.
- **Hand-written fixtures** in `crates/arc-llm/tests/fixtures/replay/`, from documented
  response shapes (docs 2026-11): S solve (thinking + text, Opus 5.5), T extraction (Haiku
  5.5, text), refusal (`stop_details.category`), fallback (Opus 5.5 → `claude-opus-5`, with
  `iterations`), 429 error. Each file's `request` must be what `RoleConfig::request` builds,
  so the key matches. Add a test that recomputes every fixture's key from its `request` and
  checks the filename (catches hand-editing drift).
- e2e: `crates/arc-llm/tests/e2e_replay.rs` drives the replay transport over all fixtures
  (runs in `gate full`). Do **not** add live tests here.

## Acceptance criteria
- [ ] Same request → same key regardless of field order; any field change → different key.
- [ ] Replay returns the recorded response; a recorded 429 comes back as `TransportError::Api`
      with status 429.
- [ ] Replay miss is an error and makes no network call (there is no network code in this
      module; assert `is_paid() == false`).
- [ ] Recording a response that contains the API key or `sk-ant-` writes no file and errors.
- [ ] Fixture files contain no headers (test inspects the JSON keys).
- [ ] All hand-written fixtures load, their keys match their filenames, and gitleaks passes.
- [ ] `FakeTransport` returns scripted results in order and exposes seen requests.

## Tests to add first
- `arc_llm::replay::tests::key_is_order_independent_and_change_sensitive`
- `arc_llm::replay::tests::replays_success_and_error`
- `arc_llm::replay::tests::miss_is_an_error`
- `arc_llm::replay::tests::recording_refuses_secrets`
- `arc_llm::replay::tests::fixtures_have_no_headers`
- `arc_llm::replay::tests::fixture_keys_match_filenames`
- `arc_llm::fake::tests::scripted_in_order`
- `e2e_replay::replays_all_fixtures`

## Out of scope
- HTTP. Actually recording real fixtures (needs the user's OK via the manager).

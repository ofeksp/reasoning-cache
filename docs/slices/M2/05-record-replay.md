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
`crates/arc-llm/src/replay.rs` (+ `fake.rs`). Builds on slice 01: the sealed `Transport`
(`send(&MessagesRequest) -> BoxFuture<Result<RawReply, TransportError>>`, `RawReply { body }`
= the raw 2xx body).
- **Fixture key**: SHA-256 hex of the canonical request JSON: serialise to `serde_json::Value`,
  then to a compact string. With `serde_json`'s `preserve_order` off (required by D6) maps are
  sorted. A golden-key test pins the canonical string and its hash, so reordering struct
  fields or adding a skipped `None` field cannot change keys. Deps: `sha2`, `hex`.
- **Fixture file**: `<dir>/<key>.json` =
  `{"v":1, "request": <request JSON>, "status": 200, "body": "<raw body, verbatim>"}`
  (`deny_unknown_fields`). The body is stored as a string, exactly as received: the faithful
  record. A recorded non-2xx (`TransportError::Api`) is stored with its status and an error body
  rebuilt from its fields (exactly `{type, error, request_id}`), and replayed as
  `TransportError::Api` via `TransportError::from_error_body`, which slice 04 reuses: an
  unparseable error body is `TransportError::Decode`. Any status outside 200–299 replays as an
  error, never as success. **No headers are ever stored**, so a replayed error has
  `retry_after: None`.
- `ReplayTransport::new(dir)`: `is_paid() == false`. Work happens when the future is polled.
  Missing fixture (`NotFound` only) → `TransportError::ReplayMiss { key }` with a message
  naming the key and how to record. Any other read error, corrupt JSON, an unknown `v`, or a
  stored request that differs from the request is an `Io` error. Never falls through to the
  network.
- `RecordingTransport<T: Transport>`: `is_paid()` = inner's.
  `RecordingTransport::new(inner, dir, secrets: Vec<SecretString>) -> Result<_, RecordError>`
  requires at least one secret (the API key) and rejects empty ones (`RecordError::NoSecrets`).
  `send` sends via inner and **always returns the inner result unchanged** (a paid reply is
  never lost to a failed write). It then writes the fixture, but **never one that contains a
  secret**: `sk-ant-` or `x-api-key` (any case), or a given secret, found in the literal
  fixture text, the raw body, or any decoded JSON string (keys and values) of the request and
  the body, so escaped forms (`\u002d`, `\"`, `\n`, non-ASCII) are caught; strings that are JSON
  are decoded and scanned again (up to 4 levels); and the concatenation of all decoded strings
  and of each field's values (e.g. every `text` block) is checked, so a key split across strings
  is caught. A body that is not valid JSON but contains a backslash is refused
  (`RecordError::Unscannable`). Base64- or otherwise
  re-encoded keys are the remaining exclusion. Record failures (`SecretDetected`, `Unscannable`,
  `Io`) go to an internal
  list, `take_record_errors() -> Vec<RecordError>`. A record run must check it; slice 04's
  record mode turns a non-empty list into an error at the end of the run. Writes are atomic
  (`tempfile::NamedTempFile` in the same dir + `persist`; a failed rename removes the temp file)
  and are blocking file IO inside the future, acceptable for user-run recording only. Errors
  other than `Api` pass through unrecorded.
- Only one way to enable recording: `ARC_RECORD=1` read by slice 04's client builder (this
  slice just provides the type). Recording is a live run (`scripts/gate live`, user only).
- `FakeTransport` (`pub`, no feature flag, M4/M5 use it): scripted queue of results; script
  typed `MessagesResponse` values (`push_response`, serialised to a `RawReply`), raw bodies
  (`push_raw`), errors (`push_error`) or API errors from a status and body (`push_api_error`).
  Records the requests it saw (`requests()`, `last_request()`, `calls()`); `is_paid() == false`;
  an exhausted script is an `Io` error. Work happens at poll time: a dropped, unpolled future
  neither counts as a call nor consumes a reply. Test-only
  `FakeTransport::paid_for_test()` has `is_paid() == true`, for slice 04 to prove a refused
  reservation makes zero calls.
- Secrets type: `secrecy::SecretString` (dep `secrecy`) so keys never appear in `Debug`.
- **Hand-written fixtures** in `crates/arc-llm/tests/fixtures/replay/`, from documented
  response shapes (docs 2026-11), with requests exactly as
  `RoleConfig::default_for(role).request(..)` builds them: S solve (thinking `""` + text,
  Opus 5.5), T extraction (Haiku 5.5, text), refusal (`stop_details`), fallback (Opus 5.5 →
  `claude-opus-5`, `fallback` block + `usage.iterations`), 429 error. Every `usage` and every
  iteration carries `cache_creation_input_tokens` / `cache_read_input_tokens` (0 here). A test recomputes every
  fixture's key from its `request` and checks the filename (catches hand-editing drift).
- e2e: `crates/arc-llm/tests/e2e_replay.rs` builds each request through `RoleConfig`, drives
  the replay transport over all fixtures and checks none is orphaned (runs in `gate full`).
  Do **not** add live tests here.

## Acceptance criteria
- [x] Same request → same key regardless of field order; any field change → different key.
- [x] Replay returns the recorded response; a recorded 429 comes back as `TransportError::Api`
      with status 429.
- [x] Replay miss is an error and makes no network call (there is no network code in this
      module; assert `is_paid() == false`).
- [x] Recording a response that contains the API key or `sk-ant-` (also JSON-escaped) writes no
      file and adds a `RecordError`; the inner result is still returned unchanged.
- [x] Fixture files contain no headers (test inspects the JSON keys).
- [x] All hand-written fixtures load, their keys match their filenames, and gitleaks passes.
- [x] `FakeTransport` returns scripted results in order and exposes seen requests.

## Tests to add first
- `arc_llm::replay::tests::key_is_order_independent_and_change_sensitive`
- `arc_llm::replay::tests::replays_success_and_error`
- `arc_llm::replay::tests::miss_is_an_error`
- `arc_llm::replay::tests::recording_refuses_secrets`
- `arc_llm::replay::tests::fixtures_have_no_headers`
- `arc_llm::replay::tests::fixture_keys_match_filenames`
- `arc_llm::fake::tests::scripted_in_order`
- `e2e_replay::replays_all_fixtures`

Added in review round 1: `serde_json_sorts_maps`, `replay_looks_up_when_polled`,
`replay_rejects_bad_fixtures`, `recording_requires_a_secret`, `recording_returns_a_401_unchanged`,
`failed_persist_is_a_record_error_and_cleans_up`, `fake::tests::unpolled_send_does_nothing`,
`fake::tests::api_errors_and_last_request`. Round 2: `recording_refuses_hidden_secrets`.

## Out of scope
- HTTP. Actually recording real fixtures (needs the user's OK via the manager).

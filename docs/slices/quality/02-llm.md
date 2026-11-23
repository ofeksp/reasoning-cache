# Slice 02: arc-llm quality (quality)

**Branch:** `quality/02-llm` **Depends on:** none (wave 1, parallel with 01 arc-build and 03
arc-host)
**Classification:** code; money: yes (budget settlement of failed attempts, pricing input);
network, money: yes
**Reviewers:** tests, rust, security, codex (`docs/ORCHESTRATION.md`, Reviewers; security is
mandatory because settlement changes, every confirmed blocker/major is fixed in this slice)
**Size:** about 150 changed production lines plus a verbatim move of about 300 (the JSON
scanner). Net production line count must go down. The move is mechanical; reviewers can read it
with `git diff --color-moved`. If the changed (non-moved) production lines pass about 400, the
lead splits the slice (02a: A3 + latch + settlement, 02b: scanner + `TokenUsage`).

**One-way door:** no. No public format changes: the wire JSON, replay fixtures (v1 and v2) and
the ledger are byte-for-byte unchanged.

## Goal
Fix one bug (A3: a success body with invalid UTF-8 is decoded lossily) and simplify arc-llm
internals (triage B4 and the `TokenUsage` part of B2), behaviour-preserving otherwise.
Source: `docs/reviews/quality-2026-11-triage.md` A3, B2, B4; `docs/reviews/quality-2026-11-codex.md`,
"Pass: llm", findings 1-4 and 7.

## Codex findings confirmed against the code (at `610f8ff`)
- **Latch re-derived (B4.1):** confirmed. `Stop::reason` (`client.rs:241`) locks the recorder
  queue on every pre-attempt check and re-sets the latch, but the only recorder built for a
  client (`client.rs:527`) is created `.with_latch(latch_for(run_id))`, and
  `RecordingTransport::send` sets that latch before pushing the error (`replay.rs:955`). The
  re-derivation is redundant.
- **Failed attempt matched twice, fabricated error (B4.2):** confirmed. `client.rs:694-718`
  maps `Attempt` into a `Result`, matches it again, clones the `TransportError`, and builds
  `Network { sent: false }` for a stop only so `settle_failed` (`budget.rs:651`) releases; a
  held-open outcome still runs a `guard_work` task that does nothing but return `Ok(())`.
- **Scanner in `replay.rs` (B4.3):** confirmed. The scan constants (`replay.rs:40-56`),
  `may_contain`, `scan_limit`, `unescape`, `Scan`, `Strings` (`replay.rs:658-927`) are used by
  the recorder's `check` and by the live client's `Redactor::transport` (`client.rs:289`).
  Note: the two callers' "incomplete scan" rules are **not** identical (recorder:
  `scan.text(body).is_err() && body.contains('\\')` plus a global `scan.incomplete`; redactor:
  `failed && (incomplete || contains('\\'))`). Unify them only where provably equivalent;
  otherwise keep both as they are.
- **`TokenUsage` (B2):** confirmed. `Usage` and `UsageIteration` (`wire.rs:552-626`) repeat
  four token fields (`input_tokens`, `output_tokens`, `cache_creation_input_tokens`,
  `cache_read_input_tokens`) plus `cache_creation`, with the same serde rules and the same three
  accessors; `Tokens::of_usage` / `Tokens::of_iteration` (`pricing.rs:235-250`) copy them field
  for field. Outside arc-llm, only JSON literals and one test line use these fields
  (`crates/arc-host/src/tests/llm.rs:848`, `r.usage.output_tokens`); that one line may be
  updated (the only edit allowed outside arc-llm; tell the lead in the ready comment).
- **A3:** verified by the manager; `http.rs:206` uses `String::from_utf8_lossy`.

## Paper reference
n/a (infrastructure: money guard and replay, D18, D34, D48, D50).

## Acceptance criteria
- [ ] **A3:** a 2xx response whose body is not valid UTF-8 is never returned as a reply and
  never recorded. It is a failure after sending (`sent: true` class, never retried), so the
  reservation stays open at its estimate (D18, D48), exactly as for a non-API error body.
  A body with an invalid byte inside a JSON string (otherwise valid JSON) is rejected, not
  decoded. Valid UTF-8 success bodies are returned unchanged (no extra copy needed).
- [ ] **Stop checks:** every place that checked the stop before (pre-reserve, before every
  attempt incl. retries, `finish`) still observes it with the same outcome: a record failure
  in any client of the run stops every client of that run (including after the recorder is
  dropped), a guard error that stops the run still stops it, `finish` still returns
  `LlmError::Record` with every record error and the report. The check no longer touches the
  recorder's error queue.
- [ ] **Settlement of a failed paid call:** the outcome table is unchanged:
  stopped before an attempt → released (cost 0); `Api` error → released; `Network { sent:
  false }` → released; anything else (`sent: true`, `Decode`, `Io`, A3's new failure) → left
  open at its estimate. A release that fails at the ledger still latches the stop and its
  error still takes precedence over the transport error, as today. The returned error is the
  original transport error (or `RunStopped`), not a copy or a fabricated one. No settlement
  path constructs a `TransportError` that the transport did not return, and a held-open outcome
  schedules no guard task.
- [ ] **Scanner module:** the bounded JSON scan (D50 b: work and depth bounds, escape
  decoding, field-name handling) lives in one private module used by the recorder and the
  redactor; `replay.rs` keeps fixtures, the forbidden markers and `RecordError` mapping.
  Every recorder decision (write, `Unscannable`, `SecretDetected`, `TooLarge`) and every
  redactor decision (`may_contain`) is the same for every input as before.
- [ ] **`TokenUsage`:** the token counters and their accessors are defined once and shared by
  `Usage` and `UsageIteration`; pricing derives an attempt's tokens through one path. JSON in
  and out is unchanged: an absent cache field stays absent on re-serialisation, an explicit 0
  stays 0, unknown fields still land in each level's `extra` (and are not duplicated there),
  `iterations`, `model`, `type` stay where they are. Every committed fixture under
  `crates/arc-llm/tests/fixtures/` replays and prices exactly as before.
- [ ] Net production line count of the touched files goes down; the PR states before/after
  counts per file.
- [ ] Docs: rustdoc and any `docs/ARCHITECTURE.md` text that names moved items or the
  fabricated-error path still match the code. No new decision is needed; if one is, use D57.

## Bounds
None excluded. The scan keeps exactly the D50 b bounds (`SCAN_WORK_PER_BYTE`,
`SCAN_WORK_BASE`, depth 100, `MAX_NESTED_JSON`); the existing replay tests that hit each bound
must keep passing after the move.

## Validation rules for model output
- A3: a 2xx HTTP body must be valid UTF-8; otherwise the call fails as a post-send body failure
  (message names the status and that the body is not UTF-8; no body bytes in the message), the
  reservation stays open, nothing is recorded, no retry.
- Otherwise unchanged (no new parsing of model output).

## Tests to add first
Binding tests are mutation-confirmed (the PR shows each fails on a hand-made mutant or a
`scripts/mutants` survivor it kills).
- `arc-llm` http/client test, **A3 regression:** a 200 whose body is valid JSON except one
  invalid UTF-8 byte inside a text string: the call fails (not a reply), one send (no retry),
  ledger is reserve-only (open). Fails on `main` (lossy decoding returns a reply).
- `arc-llm` recorder test: the same body through `RecordingTransport` writes no fixture.
- Settlement table test (may extend an existing one): for each failed outcome (stopped,
  `Api`, `Network { sent: false }`, `Network { sent: true }`, `Decode`) the ledger shows
  release vs open as in the criterion; a ledger failure on release still latches and wins.
- `TokenUsage` round-trip: `Usage` and `UsageIteration` JSON with absent cache fields, explicit
  zeros, `cache_creation` present/absent and an unknown field each re-serialise byte-equal
  (as `serde_json::Value`) and the unknown field appears once, in `extra`.
- Stop: the existing drop test (`client/tests.rs` around 1737) and record-failure latch tests
  must keep passing unchanged.
- Scanner: existing `replay/tests.rs` scanner tests move with the module (internals beside the
  scanner, end-to-end recorder tests stay); none deleted, none weakened.

## Platform-specific tests
none

## Out of scope
- Other B2 items (component filename, capped read, request byte count, token-nesting walk):
  slice 07.
- Test-infrastructure items for arc-llm (shared ledger readers, gateway-error table, CLI
  fixtures through `RecordingTransport`): slice 05.
- Any change to arc-build, arc-host (except the one test line above), guests, scripts.

## Alternatives considered
n/a

## Spec review
<filled after review>

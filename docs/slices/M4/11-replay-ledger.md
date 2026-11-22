# Slice 11: Replay recorder and ledger hardening (M4)

**Branch:** `m4/11-replay-ledger` **Depends on:** 10 (D48, merged)
**Classification:** code; money: yes (ledger reader, ledger fields); secrets: yes (fixture scan,
key redaction); sandbox/generated code/network/`unsafe`: no (no new network code)
**Reviewers:** tests, rust, security, codex (round 1)
**Size:** about 350 production lines in `crates/arc-llm` only, excluding tests and docs

## Goal
Close the open M2 triage items in the record/replay transports and the budget ledger
(`docs/reviews/M2-triage.md` M2, M5, M6, M7, M8, m3): the recorder's secret scan sees every byte it
writes and does bounded work, repeated requests replay in recorded order, fixture reads are
bounded, the configured API key never reaches errors or the ledger, and closing ledger records must
agree with the reservation they close. New decision **D50** (proposed).

## Paper reference
n/a (infrastructure). Replay determinism stands in for T's temperature 0 (§3.4, D9); unchanged.

## Acceptance criteria
Build on D48: `RecordingTransport::with_latch` stays, and every new recorder failure below is a
`RecordError` that latches the run and is reported by `finish`, with the paid reply still returned
and settled.

**A. Lossless secret scan (M6).**
- [ ] A fixture is never written when the configured secret (or `sk-ant-` / `x-api-key`) appears in
  any decoded string of the request or body, including under a duplicate object member (earlier or
  later duplicate, at any depth), JSON-escaped (`\u…`), or inside string-embedded JSON up to the
  existing nesting depth. Either every member is scanned or a body with duplicate members is
  refused; the outcome is a `RecordError`, nothing written.
- [ ] The scan's existing guarantees still hold (literal text, raw body, all-strings concatenation,
  per-field concatenation, nested JSON, `Unscannable` for a non-JSON body with a backslash).

**B. Bounded scan work (M7).**
- [ ] The scan's memory and work are linear in the fixture size: at most a documented constant
  multiple of the fixture text length plus a constant. Field names are not copied per string.
- [ ] A body whose scan would exceed that bound is refused as `RecordError::Unscannable` (nothing
  written, reply returned, run latched). The triage's quadratic shape (a text block holding nested
  JSON whose arrays inherit a long field name, ~64 KiB) is either scanned within the bound or
  refused; it never allocates more than the bound.

**C. Ordered responses per request (M8).**
- [ ] Within one recording transport, the n-th exchange with a given request key is stored as that
  key's n-th response; earlier responses for the key are kept. After a session, a key's fixture
  holds exactly that session's responses for it, in order (a new session replaces an older
  session's fixture for the same key rather than appending to it).
- [ ] Within one replay transport (and the `LlmClient::replay` client built on it), the n-th lookup
  of a key returns its n-th recorded response. A lookup past the last recorded response is an error
  naming the key and the number of recorded responses, never a silent repeat.
- [ ] A pass-then-fail sequence for the same request (the triage's root-validation J case) records
  and replays as pass then fail, through `LlmClient`.
- [ ] The committed fixtures in `crates/arc-llm/tests/fixtures/replay/` still replay unchanged
  (no re-recording; the current single-response format keeps loading as one response). A fixture
  with an empty response list, or an unknown version, fails to load.

**D. Bounded fixture reads (m3).**
- [ ] Replay reads only regular files: a FIFO (or other non-regular file) at the fixture path is an
  `Io` error without blocking. A fixture over a documented size cap is an `Io` error without
  reading past the cap. The cap is derived from the client's response-body limit (32 MiB, D34)
  allowing for JSON escaping and the stored request, and is recorded in D50.
- [ ] A missing fixture is still `ReplayMiss`.

**E. Key redaction (M5).**
- [ ] No `TransportError` returned by `HttpTransport` contains the configured API key in its
  `Display` or `Debug` output, in any field, including when the server sends it JSON-escaped in an
  error body (decoded string equals or contains the key) or echoes it in a 2xx body that fails to
  decode.
- [ ] No line written to the ledger by a live client contains the configured API key, in `model`,
  `by_model`, `unknown_models` or `nonstandard`, when the served response echoes the key (plain or
  JSON-escaped) as a model id or flag. Such a call is still settled at its priced cost and still
  latches a stop as an unknown/invalid model does today.

**F. Ledger closing records (ledger M2).**
- [ ] Reading the ledger fails closed (the existing corrupt-ledger error) when a settle or release
  line names an open reservation but a different `run_id` or `role`; when a release has a nonzero
  cost or a nonempty `by_model`; or when a settle's `by_model` does not reconcile with its cost as
  the writer produces them.
- [ ] Every line the current writer produces still reads (round-trip test over reserve, settle with
  several models incl. iterations, settle flagged, release).

**G. Docs.**
- [ ] D50 (proposed) in `docs/ARCHITECTURE.md` records: the fixture format and the replay order
  rule (C), the scan bound (B), the read cap (D), the redaction scope (E) and the closing-record
  rules (F). D18 and D34 get a one-line pointer to D50. The `RecordingTransport` and
  `ReplayTransport` doc comments match the behaviour.

## Bounds
- Recorder secret scan: bounded by the scan-work bound in B, tested by the B test.
- Replay fixture read: bounded by the read cap in D, tested by the oversize test.
- Nested-JSON scan depth: bounded by the existing `MAX_NESTED_JSON` (4).
- Responses per key in one fixture: bounded by the read cap (the whole file is under it). The
  recorder holds per-key state only for keys seen in its session (bounded by the run's calls, which
  the run budget caps).

## Validation rules for model output
The recorder and replay parse response bodies (model output) and fixture files:
- Fixture file: regular file, at most the read cap, valid JSON, known version, `deny_unknown_fields`
  kept, stored request equal to the looked-up request, at least one response; otherwise `Io`.
- Recorded body: duplicate members either scanned in full or refused (A); scan over the bound
  refused as `Unscannable` (B); non-JSON with a backslash refused as `Unscannable` (unchanged).
- Ledger closing line: `run_id` and `role` equal to the open reservation's; release cost 0 and
  empty `by_model`; settle `by_model` reconciles with its cost; otherwise corrupt-ledger error.

## Tests to add first
Each binding test is mutation-confirmed (a `scripts/mutants` survivor it kills, or a hand-made
mutant noted in the PR). Temp dirs come from `crate::test_util::private_tempdir` (0700, passes
under umask 002).
- `replay::tests::duplicate_member_hides_no_escaped_secret`: the triage scratch body
  `"x":"<escaped secret>","x":"ok"`, top level and nested in a text block's embedded JSON: nothing
  written, `RecordError`, latched.
- `replay::tests::scan_work_is_bounded`: the quadratic shape completes within the bound or is
  refused as `Unscannable`; a normal reply of similar size is still written.
- `replay::tests::repeated_request_records_and_replays_in_order`: two responses for one key in one
  session, replayed in order, third lookup errors with the count.
- `replay::tests::new_session_replaces_old_responses`.
- `replay::tests::legacy_single_response_fixture_loads` and `empty_response_list_is_refused`.
- `client::tests::pass_then_fail_replays_in_order` (through `LlmClient`, record then replay).
- `replay::tests::fifo_fixture_does_not_block` (unix) and `oversize_fixture_is_refused`.
- `http::tests::api_error_redacts_escaped_key` and `decode_error_redacts_key` (sentinel key, local
  test server or the existing http test harness, no network).
- `client::tests::echoed_key_never_reaches_the_ledger` (model id and a flag, plain and escaped).
- `budget::tests` corrupt-ledger cases: close with wrong run, wrong role, release with cost,
  release with `by_model`, settle whose `by_model` does not reconcile; plus the writer round trip.
- Regression: the D48 recorder-latch test still passes with the reworked recorder.

## Platform-specific tests
- `fifo_fixture_does_not_block`: unix (macOS and Linux behave the same for `mkfifo` + nonblocking
  open); local macOS gate is the evidence, `scripts/gate-linux` optional (no Linux-only paths).

## Out of scope
- Re-recording the S fixture or any paid call (triage m6; user, deferred until after M4).
- Base64 or otherwise re-encoded keys in fixtures (documented exclusion, unchanged).
- Redaction of keys other than the configured one, and of strings no `HttpTransport` error or
  ledger line carries.
- Other crates (arc-build, arc-host, arc-embed, arc-core), and the follow-ups in the slice 10
  handoff (`guarded` / `fake_paid` setup check).

## Spec review
<filled in after the reviewer-spec run>

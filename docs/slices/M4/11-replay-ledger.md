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
- [ ] The scan counts its work in bytes (bytes of decoded strings visited plus bytes appended to
  the concatenations) and its memory is bounded by the same count; the limit is a named constant
  multiple of the fixture text length plus a named constant, both recorded in D50. Field names are
  not copied per string.
- [ ] Split-key detection keeps today's semantics: a key split across consecutive string items of
  one array (which inherit the array's field) or across same-named fields is still caught.
- [ ] A body whose scan would exceed that bound is refused as `RecordError::Unscannable` (nothing
  written, reply returned, run latched). The triage's quadratic shape (a text block holding nested
  JSON whose arrays inherit a long field name, ~64 KiB) is either scanned within the bound or
  refused; it never allocates more than the bound.

**C. Ordered responses per request (M8).**
- [ ] Within one recording transport, the n-th exchange with a given request key is stored as that
  key's n-th response; earlier responses for the key are kept. A session is one
  `RecordingTransport` instance. After a session, a key's fixture holds exactly that session's
  responses for it, in order (a new session replaces an older session's fixture for the same key
  rather than appending to it). Two recorders writing the same key in the same directory at once
  is accepted as a documented limitation in D50 (the last one wins), as today.
- [ ] The recorder keeps no response bodies in memory between calls (per-key state is a count or
  similar), and refuses with a `RecordError` (nothing written, earlier responses kept on disk) to
  write a fixture larger than the read cap in D, so every fixture it writes can be replayed.
- [ ] Within one replay transport (and the `LlmClient::replay` client built on it), the n-th lookup
  of a key returns its n-th recorded response; clones of a replay transport share this order. A
  lookup past the last recorded response is an error naming the key and the number of recorded
  responses, never a silent repeat. The implementer audits every replay consumer (only arc-llm uses
  `ReplayTransport` / `LlmClient::replay` today) and confirms none looks one key up twice on one
  transport; the PR lists the audit.
- [ ] A pass-then-fail sequence for the same request (the triage's root-validation J case) records
  and replays as pass then fail, through `LlmClient`.
- [ ] Fixture format: version 2 is `{"v": 2, "request": …, "responses": [{"status": …, "body": …},
  …]}` (unknown fields still refused); the recorder writes only version 2. Version 1 (today's
  `status` / `body`) loads as one response, so the committed fixtures in
  `crates/arc-llm/tests/fixtures/replay/` replay unchanged (no re-recording). An empty `responses`
  list, or any other version, fails to load.

**D. Bounded fixture reads (m3).**
- [ ] Replay reads only regular files: a FIFO (or other non-regular file) at the fixture path is an
  `Io` error without blocking. A fixture over a documented size cap is an `Io` error without
  reading past the cap. The cap is derived from the client's response-body limit (32 MiB, D34)
  allowing for JSON escaping and the stored request, and is recorded in D50.
- [ ] A missing fixture is still `ReplayMiss`.

**E. Key redaction (M5).** The boundary is the live `LlmClient` (the layer that holds the key
through its `HttpTransport`); the implementer picks where the redaction happens.
- [ ] No error a live client returns (`LlmError`, including a nested `TransportError` such as
  `Api`, and `BudgetError::Undecodable` carrying a `Decode` body) contains the configured API key in
  its `Display` or `Debug` output, in any field, when the server sends it in an error body or in a
  2xx body that fails to decode, plain or JSON-escaped (a decoded string that contains the key).
- [ ] No line written to the ledger by a live client contains the configured API key in `model`,
  `by_model`, `unknown_models` or `nonstandard`, when the served response carries a model id or
  flag that contains the key (plain or JSON-escaped). Such a call is still settled at its priced
  cost and still latches a stop as an unknown or invalid model does today.
- [ ] Matching is by containment of the whole key. The key is never empty (live setup refuses an
  empty key, if it does not already).

**F. Ledger closing records (ledger M2).**
- [ ] Reading the ledger fails closed (the existing corrupt-ledger error) when a settle or release
  line names an open reservation but a different `run_id` or `role`; when a release has a nonzero
  cost or a nonempty `by_model`; or when a settle's `by_model` values, summed with saturation at
  `u64::MAX`, differ from its `cost_micro_usd` (a missing `by_model` counts as empty, so it passes
  only at cost 0). This matches the writer (`budget.rs` `record`: `by_model` re-keyed through
  `clean` with a saturating sum; `pricing.rs` adds each attempt's price to both the total and its
  model). The implementer checks the ledger writer's history since M2 (`git log -p` on the `Line`
  writer) and confirms every earlier writer satisfies these rules, so an existing per-user ledger
  (the M2 S-fixture recording ran live) does not start failing closed; if one does not, stop and
  report it to the lead instead of loosening the rule.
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
- Responses per key in one fixture: bounded by the read cap, enforced by the recorder on write (C)
  and by replay on read (D). The recorder's per-key state holds no bodies and grows only with keys
  seen in its session (bounded by the run's calls, which the run budget caps).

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
- `client::tests::api_error_redacts_escaped_key` and `undecodable_reply_redacts_key` (sentinel
  key, a live client over the existing one-shot 127.0.0.1 server in `http/tests.rs` or an
  equivalent local harness, no network).
- `replay::tests::oversized_session_is_not_written` (recorder side of the read cap) and
  `split_key_across_array_items_is_caught`.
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
One `reviewer-spec` run on the spec (0 blocker, 2 major, 5 minor). Changed: E moved to the live
client boundary (the `Decode` body is built in the settle path, not in `HttpTransport`) and uses
containment for both errors and ledger fields; C defines a session, the v2 format, shared order
across clones, the consumer audit, the recorder-side size refusal and no retained bodies; B names a
countable work unit and keeps split-key semantics; F states the exact reconciliation rule and
requires checking earlier ledger writers.

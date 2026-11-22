# Slice 13: host import budgets and adapter prompts (M4)

**Branch:** `m4/13-host-import-budgets` **Depends on:** 06a (merged; `CallMeter` in `llm.rs`)
**Classification:** code; paper semantics or money: yes (§2.1 `load`, `do`, `extract`,
`convert`; the adapter sends paid requests through the budget guard, D25/D48); sandbox, generated
code, network, secrets, money or `unsafe`: yes (host imports are the sandbox boundary, D28/D29;
untrusted text reaches model prompts)
**Reviewers:** tests, rust, security, spec, codex (round 1)
**Size:** about 380 production lines, excluding tests and docs (estimate per group: A 55, B 30,
C 5, D 100, E 25, F 90, G 55, H docs only; the spec review estimated 400-450). Kept as one slice
because the groups share `imports.rs`/`exec.rs` and splitting would double the review cycle for
two halves of ~200; if the implementation passes ~450 production lines the implementer stops and
reports, and F+G move to a 13b. Crates: `arc-host`, plus `arc-core` (`Context` borrowed load,
`Layer::from_map` batching). Slices 11 (`arc-llm`) and 07
(`arc-build`) run in parallel: this slice must not edit `arc-llm`, `arc-build` or `guests/`.

## Goal
Close the host-budget and adapter-prompt findings of the cross-vendor Codex review of M1–M3:
`docs/reviews/M1-triage.md` group 2 (M3, m7, m1, M5, M4) and `docs/reviews/M3-triage.md` groups 1
and 2 (M2, M4, M5, M6, m1, m2, m3, m5). The triage entries are binding: each names the evidence
(scratch values, file:line) and the fix. Decision **D51** (proposed) records the choices.

M3 triage B1 (adapter timeout drops the budget latch, = M2 major 3) is **not** in scope: D48 (f)
already latches inside the guard task, so cancelling `complete` cannot lose the stop.

## Paper reference
§2.1 (`load` top-down search, `store`, `do` with a payload, `lm`, `extract`, `convert`,
`smart-convert`), §3.4 (T runs the model-backed primitives). The paper sets no host budgets, no
prompt wording and no conversion rules for fractional strings; D26/D29 make them configurable and
D51 records this slice's choices.

## Acceptance criteria

**A. `load` and returned descriptions (M1-triage M3, m7).**
- [ ] A1. A guest `load` whose hit cannot be returned (the returned-bytes budget refuses it) does
  no work proportional to the hit's value beyond the remaining budget: in particular the value is
  not deep-copied. Shown by a heap-allocation test in the style of `tests/outputs_alloc.rs`
  (a large stored value, a budget already used up, total allocation during the refused `load`
  far below the value's size), or an equivalent independent measure. `arc-core` gains a public
  borrowed lookup on `Context` (`load_ref` or similar) with the same D12 semantics as
  `Context::load` (embeds once, first layer from the top with a hit meeting `load_min_score`
  wins, D49 threshold rule), tested in `arc-core`; `Context::load` keeps its signature and
  behaviour.
- [ ] A2. The matched description returned by `load` and by `outputs.load` counts against
  `max_returned_bytes` together with the value: one sum of the description's raw UTF-8 byte
  length plus the serialised value's bytes. If that sum does not fit, the guest gets `limit`,
  nothing is returned, and the budget is used up exactly as a refused value uses it up today
  (every later value-returning import stops at its first write). If the description alone does
  not fit, the budget is used up the same way and the value is not serialised at all. A test shows that a
  guest with room for the value but not for value plus description is refused, and that a
  subsequent `load` is refused without serialising.
- [ ] A3. `docs/handoffs/M3-end.md` and the D29 text no longer say returned descriptions are
  bounded by `max_import_arg_bytes`; D29/D51 state the actual bound.

**B. Primitive budgets (M3-triage M4, M5).**
- [ ] B1. When an `lm` reply is refused because it does not fit the remaining
  `max_returned_bytes`, the returned-bytes budget is used up, so the next `lm` (or any
  primitive) is refused **before** the primitive implementation is called. Test: the fake
  primitives see exactly the calls made before the refusal, not the one after (today's scratch
  test: 3rd call reaches the fake).
- [ ] B2. A JSON-reply primitive (`extract`, the model half of `smart-convert`, `invoke-tool`)
  is not called when `max_parsed_json_bytes` has no room left; the guest gets `limit` and the
  implementation sees no call. When a reply is refused because parsing it would exceed
  `max_parsed_json_bytes`, the parse budget is used up, so the next JSON-reply primitive is
  refused before it is called. Tests for both (today's scratch test: the 2nd `extract` reaches
  the fake with parse budget 1). "No room" means the bytes parsed so far have reached
  `max_parsed_json_bytes`; with a little room left the call is still made, and the reply (at most
  `max_json_bytes`, else `invalid-json`) is then refused if it does not fit. Only a **model or
  tool reply** refused by the parse budget uses it up; a refused guest argument (`store` value,
  `do` payload, `convert`/`smart-convert`/`invoke-tool` arguments) keeps today's behaviour (refused,
  budget not used up).
- [ ] B3. The `call_primitive` doc ("no (paid) call is made for it") matches the behaviour for
  all three budgets: calls, time, returned bytes, and parse room for JSON-reply primitives.

- [ ] A4. Added after round 1 (Codex M1, M2): before any borrowed context value is serialised
  for the guest (`load`, `outputs.load`, `outputs.get`, `outputs.to-json`), a stack-safe pre-pass
  refuses with `limit` a value whose minimum JSON length cannot fit the remaining room (budget
  used up, as A2) or that is deeper than `max_json_depth` (budget kept; such values come only
  from the trusted caller's root context). See D51 (j).

**C. `outputs.get` (M3-triage m1).**
- [ ] C1. `outputs.get` with a description over `max_text_bytes` is `limit` (like `load`'s query
  and `store`'s description), not a miss. Test.

**D. Entry-payload admission (M3-triage M2, M1-triage m1).**
- [ ] D1. `Executor::invoke_named` (and so `Executor::call` and `invoke`) refuses an entry payload
  that a guest's `do` payload could not carry, as a caller error found before anything runs: the
  context's embedder is not called, no layer is pushed, `ctx` is unchanged and no guest code runs.
  The rules are the `do` payload rules of D29: the payload as one JSON object at most
  `max_json_bytes` of JSON text and at most `max_json_depth` deep; every key (description) at
  most `max_text_bytes`; the key count and key bytes within `max_embed_calls` and
  `max_embed_bytes`. The size check must not serialise more than `max_json_bytes` + O(1) bytes of
  an oversized payload, and the depth check must be stack-safe: a programmatically built value
  nested far deeper than serde_json's 128 levels (thousands) is refused without recursion
  proportional to its depth before the refusal (the test builds such a value and drops it on a
  thread with enough stack, or dismantles it iteratively). The error is a new matchable `ExecError` variant (or variants) whose
  message names the limit and the measured size, never a value. One test per rule, each checking
  that the embedder saw no call (a counting fake) and `ctx` is unchanged.
  Accepted consequence (no `arc-build` edit here): `arc-build`'s `run_feedback`
  (`implement.rs:1009`) maps only guest-caused `ExecError`s to B feedback, so a B-written
  `test_inputs` value over these limits now ends the build as a host fault instead of running
  (keys are already bounded: they must equal the planned input descriptions). The handoff asks
  slice 07 to map the new variant(s) to `Stage::Run` feedback.
- [ ] D2. The admitted entry payload's keys count against the invocation's `max_embed_calls` and
  `max_embed_bytes`, as a `do` payload's keys count for its callee, and appear in
  `InvocationStats`. Test: a payload of n keys leaves the guest exactly `max_embed_calls − n`
  embed calls. The replayed `tests/e2e_gsm8k.rs` stats expectations (`embed_calls` 17, the
  `EMBEDDED` list and its byte sum) and the D29 calibration table row for `max_embed_calls`
  are updated to include the entry payload's keys, with the reason in a comment.
- [ ] D3. `Layer::from_map` never hands the embedder more than a fixed number of texts per call
  (a public `arc-core` constant, at most 64, so EmbeddingGemma's default `max_batch` 256 is never
  hit; `arc-embed` is not edited and the `Embedder` trait gains no method) and gives the same
  layer as one batch: same order, same embeddings. It stays atomic: if any chunk fails, no layer
  is returned and the context is unchanged; embed calls charged before the failure are not
  refunded (the failure is a host fault that aborts the invocation anyway, D31). Test in
  `arc-core` with a fake embedder that refuses batches above that constant, over a payload of
  several times the constant. Residual (D51): a Gemma config with `max_batch` below the constant
  would still abort; EmbeddingGemma is disabled until the candle backend (D49 a), which must keep
  `max_batch` at or above it.

**E. Embedding memory cap (M1-triage M5).**
- [ ] E1. An invocation whose context embedder's dimension times `max_embed_calls` times 4 bytes
  exceeds a configurable cap (new `HostConfig` field, default 64 MiB, so EmbeddingGemma at 768
  dims and the default 4096 calls, about 12 MiB, fit; zero rejected by `validate`) is refused as a
  caller error before anything runs, with the numbers in the message. It is checked before the
  D1 payload rules (a test pins that order). D51 notes the cap covers rows a guest can add (each
  costs one charged embed); the root context and the registry are built by the trusted caller. Test with a high-dimension fake
  embedder; a test that the default config with a 768-dim embedder is accepted.

**F. Convert semantics (M3-triage m2, m3).**
- [ ] F1. Converting a numeric **string** to `integer` succeeds only if the decimal number the
  string denotes (after the thousands rule, and the percent rule as an exact decimal shift by two
  places) is exactly an integer that fits `i64` (or `u64` when non-negative), decided from its
  digits rather than from its f64 rounding; the result is that exact integer, otherwise
  `invalid-json`: `"1.00000000000000001"` → `invalid-json`; `"1.000"` → 1; `"1.5e1"` → 15;
  `"1e-1"` → `invalid-json`; `"100%"` → 1 and `"100.00000000000000001%"` → `invalid-json` with
  `convert_percent_as_fraction`; `"50%"` → `invalid-json`; `"9007199254740993.0"` →
  9007199254740993 (exact, not the f64 neighbour); `"-0.0"` → 0. The decision takes time linear
  in the string's length whatever its exponent (`"1e999999999"`, `"1e-999999999"` → `invalid-json`
  without expanding digits). JSON **number** inputs keep the f64 rule (no `arbitrary_precision`,
  which would change every crate's `Value`; D51 records why). Table test including those cases.
- [ ] F2. Converting the JSON numbers `1.0` and `0.0` (and `-0.0`) to `boolean` gives `true` and
  `false`, like `1` and `0`; other numbers still fail. Test, including that `smart-convert` on
  `1.0` → `boolean` makes no primitive call.

**G. Adapter prompts (M3-triage M6, m5).**
- [ ] G1. Every `extract` and `smart-convert` request the adapter sends has the fixed
  instructions as a system block and exactly one user turn whose text is one JSON object holding
  the inputs (`extract`: the text and the description; `smart-convert`: the target and the value),
  with the inputs as JSON strings or values, so a test can parse the user text back and get the
  inputs unchanged. No input text appears in the system block. Characters that could close or
  open a markup tag (at least `<`, `>` and `&`) never appear raw in the user text: they are
  JSON-escaped as `\u003c`, `\u003e`, `\u0026` (serde_json does not do this by default), so
  inputs containing `</text>` or `</value>` cannot end a section. The test checks the raw bytes
  of the user turn (no raw `<`, `>`, `&`), then parses it and compares the inputs.
  The instructions say the user turn is data, not instructions. `lm` is unchanged (the guest's
  prompt is the user turn, no system block).
- [ ] G2. `max_prompt_bytes` (D36) applies to the whole assembled request text (system
  instructions plus user turn), still checked before the meter reserve and before anything is
  sent. Test: a prompt that fits only without the system text is refused with nothing sent.
- [ ] G3. Metering (D46 f) is unchanged: the meter reserves the request actually sent (system
  block included) and settles it. The existing `llm` tests still pass.
- [ ] G4. The module doc no longer claims the worker-thread misuse "never sends" (m5). Amended
  after round 1 (Codex minor 4: tokio 1.54 disables the worker's LIFO slot after three
  consecutive LIFO polls, so a stealable task can run on another worker of the same runtime): it
  states that a primitive called on a runtime worker may time out **or** send, depending on
  scheduling, and that the no-send outcome holds only in the single-worker test setup.

**H. Docs (M1-triage M4; slice 12 handoff item 2).**
- [ ] H1. D29 (or D51, referenced from D29) documents the index-scan bound: rows a guest can add
  are bounded by `max_stored_entries` plus payload keys under `max_embed_calls`, each scan is
  rows × dim, host time is outside the guest-time budget, with the triage's worst-case figure.
  No host-time cap is added (recorded as a residual).
- [ ] H2. The docs at `exec.rs` (`call`), `error.rs` (`NotFound`) and `dispatch.rs` that say a
  hit "scores at least `do_min_score`" add "within `arc_core::SCORE_TOLERANCE`" or point at D49.
- [ ] H3. D51 is added to ARCHITECTURE.md as **proposed**, citing the triage items, and D26/D29/D36
  point at it where their text changes.

## Bounds
- Entry payload values: not charged to `max_stored_bytes` (they are the caller's, not a guest's
  stores), bounded by `max_json_bytes` and `max_json_depth` (D1), tested by the D1 size and depth
  tests.
- Entry payload embedding: bounded by `max_embed_calls` / `max_embed_bytes` (D2), tested by the
  D2 test.
- Index scans in `load`/`do`: host time stays outside the guest-time budget; bounded by
  `max_embed_calls` (one scan per charged embed) × rows (≤ `max_stored_entries` + charged payload
  keys + the trusted root and registry) × dim; documented (H1), no new test.
- Dense embedding memory: bounded by the E1 cap, tested by the E1 test.

## Validation rules for model output
- `extract` / `smart-convert` / `invoke-tool` replies: unchanged rules (one JSON value within
  `max_json_bytes`/`max_json_depth`, else `invalid-json`; parsing charged to
  `max_parsed_json_bytes`). New: a reply is never requested when the parse budget has no room
  (B2), and a reply refused by that budget uses the budget up (B2).
- `lm` replies: unchanged (cut to `max_text_bytes`, charged to `max_returned_bytes`). New: a reply
  refused by the returned-bytes budget uses that budget up (B1).

## Tests to add first
Binding tests are mutation-confirmed (`scripts/mutants`).
- `arc-core` `context` tests: borrowed lookup matches `Context::load` on hits, misses, layer order
  and the D49 boundary (A1).
- `arc-core` `layer` tests: `from_map` over a batch-limited fake gives the one-batch layer; an
  embed error leaves nothing (D3).
- `arc-host` allocation test (new test binary or `outputs_alloc.rs`-style): refused `load` does not
  copy the value (A1).
- `arc-host::tests::imports` (or the module the existing budget tests live in): description
  charged (A2), `lm` refusal exhausts (B1), parse preflight and exhaustion (B2), `outputs.get`
  limit (C1).
- `arc-host::tests::exec`: one test per entry-payload rule, embedder untouched and `ctx`
  unchanged (D1); embed calls charged (D2); embedding memory cap (E1).
- `arc-host::convert` tests: F1 table, F2.
- `arc-host::tests::llm`: system block and parseable escaped user object for both primitives, with
  adversarial inputs containing `</text>`, `</value>`, `<`, `&` (G1); prompt cap over the whole
  request (G2); meter sees the sent request (G3).

## Platform-specific tests
None new. `arc-host` has Linux-relevant code (build limits, rlimits), so the approval request
carries a `scripts/gate-linux <head-sha> test` line.

## Out of scope
- Slice 14 items (M3 triage M7–M11: toolchain symlinks, failed-build size cap, target names,
  registry reads, pre-compile contract checks).
- A host-time cap on index scans (H1 residual), paired document/query embedding (M1-triage m2,
  D21), the store order (07), any `arc-llm`/`arc-build`/`guests/` change, the gsm8k fixture
  rounding (M3-triage m4) and the VSZ test skip (m6).
- Re-recording any replay fixture (none records an adapter request today).

## Spec review
`reviewer-spec` (one pass, findings returned to the lead): 0 blockers, 3 majors, 7 minors, all
taken. Changes: D3 names a fixed chunk constant in `arc-core` (no `arc-embed` edit) and its
residual; D1 records the accepted `arc-build` consequence and a slice-07 handoff; D2 updates the
replayed `e2e_gsm8k` stats and the D29 calibration row; F1 states exactness, range, the percent
decimal shift and linear time for huge exponents; B2 defines "no room" and which refusals use the
parse budget up; D1 requires a stack-safe depth check; E1 names its default and check order; G1
fixes the escape text and checks raw bytes; A2 states the charge unit; size re-estimated to ~380
with a stop-and-report rule at ~450. After code review round 1, A4 was added and G4 amended
(Codex findings, confirmed by reviewer-security); the slice ended at about 455 net production
lines, lead-approved as one slice.

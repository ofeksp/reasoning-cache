# Slice 07a: pipeline-wide caps, environment vs source build faults, escaped transcript bound (M4)

**Branch:** `m4/07a-pipeline-caps` **Depends on:** 07b (merged, PR #97); 13 (PR #96, for P1/P2: `ExecError::EntryPayload`)
**Classification:** code; paper semantics or money: yes (caps bound every paid B/J/T call of a
build; §2.2.1 Phase 5's "structured feedback" must not carry environment failures); sandbox,
generated code, network, secrets, money or `unsafe`: yes (money: new hard stops on paid calls;
generated code: build failures of untrusted source are classified)
**Reviewers:** tests, rust, security, spec (money: full round 2 for all four)
**Size:** about 390 production lines, excluding tests and docs: caps (config, one shared
counter consulted before every B/J/T call and every candidate build, wall-time deadline, typed
error, reporting) about 230, environment/source split about 110, escaped transcript bound
about 40. If it runs past ~500, stop and tell the lead (the wall-time cap can split off).

## Goal
A whole `build_cache` run has hard, configurable ceilings on model calls, candidate builds,
prompt and response bytes and wall time, on top of the D43 cost cap; a build failure the source
cannot have caused stops the build instead of being fed back to B as a paid iteration; B's and
J's transcript is bounded on what is actually sent.

## Paper reference
§2.2.1 Phase 5: failures give B "structured feedback (error messages, judge critiques, stack
traces)"; the paper gives no pipeline-wide caps (PLAN M4 requires iteration and cost caps). D37
(data section, escaping), D38 (d) (J's transcript measured raw, "slice 07 bounds both on what is
sent"), D39 (d) (feedback vs host fault), D41, D43, D44, D46 (c) (`Exhausted` not retried until
07 splits environment from source errors).

## Acceptance criteria
**Pipeline-wide caps (M4 row 07)**
- [ ] C1. `BuilderConfig` gains caps for one `build_cache` run, counted across all attempts:
  B calls, J calls, T calls (each its own cap), candidate builds (calls into the function
  build, reuse candidates excluded since they build nothing; this is row 07's "total build
  attempts": `build_attempts`, the whole-pipeline retry count, is already capped at 1..=3 by
  D46 c), total prompt bytes sent, total response bytes received, and wall time. Each is configurable; `validate` rejects zero; the
  defaults and how they were derived (the existing per-function/per-phase bounds and the
  `e2e_build` workload, with margin) are recorded in D52. Format re-asks count as calls.
- [ ] C2. Functions per plan: the existing D37 `max_functions` cap is the per-plan cap; a test
  shows a plan over it is refused before any Phase 5 call (add it if no test shows this today).
- [ ] C3. Before each B, J or T call the call cap of its role and the prompt-byte cap are
  checked; if the call would exceed either, nothing is sent and the build ends with a typed
  cap error naming the cap, its limit and the amount used. Before each candidate build the
  build cap is checked the same way. A reply that brings the response-byte total over its cap
  is accepted as received (it is already paid) and the build ends before the next call with
  the same typed error. Prompt bytes are the size of the serialised request as sent (the same
  request `PriceTable::max_cost` measures for the D43 reservation), response bytes the size of
  the reply's content blocks as received, both measured where every B/J/T call is made (the
  shared ask loop), so fake, replay and live clients agree. A call counts when it is sent: an
  errored, truncated or dropped call stays counted; the client's own transport retries are one
  call. The cap checks run before the D43 cost reservation, so a cap refusal reserves nothing;
  if both would refuse, the cap error is reported.
- [ ] C4. Wall time: until the save starts, `build_cache` returns the typed wall-time cap
  error no later than the configured wall time plus 1 s after it was called, even if a model
  call or a candidate build is still in flight; the store directory is then left as for a
  dropped build (D46 e: sweep, unlock), and an in-flight blocking build runs to its own
  timeout as D39 already accepts. Once `CacheStore::save` has started (D46 e: its blocking task
  owns the store), the deadline is no longer enforced and the build ends as the save does, so
  a written manifest is always reported as a success.
- [ ] C4b. No paid call is sent after `build_cache` has returned a cap error: a dispatched
  function still running in a blocking task has every later `Primitives` model call refused
  (through the build's metering, D46 f), and no B/J/T call can start. Tested with a primitive
  call attempted after the deadline.
- [ ] C5. A cap error is not retried by `build_attempts` and is never feedback to B. It is a
  `BuildError` variant (Display through `display_safe`, no `#[source]`, D46 g).
- [ ] C6. Every counter is reported: `BuildOutcome` and `BuildFailure` carry the totals used
  (calls per role, builds, prompt and response bytes, elapsed time).
- [ ] C7. No path makes a B, J or T call or a candidate build without passing the cap check
  (the same structural guarantee D43 gives the cost cap: the counter is held by the components
  that make the calls, not passed per call by a caller that could forget it).

**Environment fault vs source fault (M4/08 follow-up 1, M4/06a handoff)**
- [ ] E1. A candidate build failure caused by the build environment, not by the candidate's
  source, ends `implement` as a host fault (fail closed): no further B call for that function,
  the failure text is never put into a B request, and `build_cache` ends the build. A build
  failure is an environment fault when the same environment, at that point, also fails to
  build a known-good trusted source; the check costs at most one extra trusted build per
  failed candidate build and happens only for failures that D39 d currently feeds back as
  `GuestBuild` or `BuildTimeout` (a loaded machine causes timeouts B cannot fix);
  `BuildOutputTooLarge` stays feedback (the source's size causes it). Every already typed
  environment failure (toolchain, memory kill, I/O, registry, ambient cargo config, unsafe
  work dir) stays a host fault.
- [ ] E1b. The probe is a fixed source that passes the D30 gate and uses the template's
  dependencies, built through the same function-build configuration (toolchain, host-owned
  cargo home and registry) as the candidates, so a dependency or registry fault fails it too,
  but into a fresh target, so a warm target cannot hide a broken environment. Its component is
  removed after the probe (and is never a file the D43 h cleanup or D46 e sweep could confuse
  with a candidate's: its digest cannot equal a candidate's unless B sends the probe source
  verbatim, which then simply builds). Known false negatives recorded in D52: a transient fault
  that cleared before the probe is fed back to B (bounded by `max_function_iterations`); a
  candidate that poisons shared build state makes the probe fail and ends the build fail-closed
  (B can end its own build, never continue it).
- [ ] E2. A genuine compile error in B's source (e.g. a type error) is still feedback to B,
  verbatim as today, with no change to the feedback format.
- [ ] E3. The split is done in `arc-build` through `arc-host`'s public API only (slice 13 works
  in `arc-host`). A diagnostics-based split inside `arc-host` (cargo's structured messages) is
  recorded in D52 as a slice-14 item.
- [ ] E4. Decision recorded in D52 (and D46 c amended): `ImplementError::Exhausted` now means B
  failed `max_function_iterations` times on failures that were fed back to it (build, gate,
  narration, run, outputs, judge), so it **is** retried by `build_attempts` like a
  `RootFailure` (a fresh plan may decompose differently), blind as D46 c (B is not shown the
  failure). The pipeline caps (C1) and the cost cap bound the retries. The default
  `build_attempts` stays 1. When the last attempt ends `Exhausted`, the build fails with
  `BuildError::Implement` carrying it, as today.

**Escaped transcript bound (M4/02 handoff)**
- [ ] X1. The transcript, the query and the golden label / J's expected answer are measured on
  their escaped (sent) size, the real size of their JSON string encoding in the data section
  (quotes, backslashes and control characters escaped as JSON does, every `<` as its six-byte
  JSON escape, D37), against `max_transcript_bytes` and `max_query_bytes` respectively, by
  every phase that sends them (Phases 1–4, Phase 5's candidate requests, J, T, root validation)
  and by `build_cache`'s up-front check, so a text accepted up front is never refused later and
  none sent exceeds its cap. Boundary tests use a chosen cap and mixed text (`<`, `"`, a
  backslash, a control character, multi-byte UTF-8): exactly at the cap passes, one escaped
  byte more is refused before any call. D37/D38 are amended; D52 records that the 128 KiB/32 KiB
  defaults now admit less text with many escaped characters (unchanged for plain prose).

**Slice-13 follow-ups (manager, 2026-11-22; `docs/handoffs/M4-13-host-import-budgets.md`)**
- [ ] P1. A candidate run that fails because a payload is over slice 13's entry-payload
  limits (`ExecError::EntryPayload`, e.g. a model-written helper `test_inputs` value that is
  too large) is feedback to B, stage `run`, like the other D39 d run failures, not a host
  fault. D39 d's classification is amended. Test: an oversized `test_inputs` value goes back to
  B as `run` feedback and the next candidate is requested.
- [ ] P2. Slice 13 counts entry-payload keys in the embed stats. Every arc-build assertion on
  embed counts, costs or stats is checked against that; any that changed meaning is fixed and
  listed in the PR (none changed is also a result, stated with the grep used).

## Bounds
- Model calls dispatched functions make through `Primitives` (lm/extract during candidate
  runs and root validation), and their bytes: not counted against the B/J/T call or byte caps;
  bounded by the D43/D46 f cost cap, the D29 per-invocation host import budgets, and the number
  of dispatches. Dispatches per build ≤ candidate builds (C1 cap) + reuse candidates
  (≤ `max_function_iterations` × functions per attempt) + `build_attempts` × (1 +
  `extraction_round_trips`) root runs (D44); after a cap error none are sent (C4b). Tested by
  the existing D46 f metering tests plus a test that counts dispatches against this bound.
- The environment probe build (E1): trusted source, not a candidate, not counted against the
  build cap; at most one per failed candidate build, so bounded by the build cap; its wall time
  counts against C4; its output never stays in the store directory. Tested by a test that
  counts probe builds and one that checks no probe file is left.
- In-flight blocking build after the wall-time deadline (C4): bounded by its own build timeout
  (D29/D35), as D39 accepts; tested by the C4 test asserting the return time, not the build's.

## Decision number
D52 (proposed), created by 07b; this slice appends its parts to the same row after 07b merges
(sequential, no parallel edit).

## Validation rules for model output
n/a: no new parsing of model output. Response bytes (C3) are counted on replies already
accepted by the client.

## Tests to add first
- `arc-build driver::tests::<each cap>`: per cap, a scripted run that would exceed it ends with
  the typed cap error naming it, with the counter equal to the limit (not limit+1) and the
  fake client's request count proving the refused call was not sent. Boundary: a run that uses
  exactly the cap succeeds.
- `arc-build driver::tests::wall_time_cap_returns_in_time`: a fake B that never answers; the
  build returns within wall time + grace; the lock is released and the sweep ran.
- `arc-build driver::tests::caps_are_not_retried` and `exhausted_is_retried_blindly`.
- `arc-build driver::tests::outcome_reports_usage`: the counters in a successful and a failed
  outcome match the fake clients' request counts.
- `arc-build implement::tests::a_broken_environment_is_a_host_fault`: a build environment in
  which every build fails (e.g. a function-build config whose toolchain's cargo is a script
  that reports the pinned version and fails every build) ends with a host fault after one B
  call, and the failure text appears in no B request.
- `arc-build implement::tests::a_compile_error_is_still_feedback` (or the existing test).
- `arc-build phases::tests::<escaped transcript at the cap>` and the matching J, root and
  driver tests (X1).
- `arc-build config::tests::<zero caps rejected>`.

## Platform-specific tests
none expected (the fake-toolchain test must work on macOS and Linux; if it needs a shell
script, `/bin/sh` only). If the environment test turns out platform-dependent, add
`scripts/gate-linux <head-sha> test`.

## Out of scope
- Store order, mutants, D49 assertion, cache-dir residual, timing tests: slice 07b.
- `arc-host` changes of any kind (slices 13, 14).
- Changing D43's cost cap or the M2 guard.

## Spec review
reviewer-spec (one run, no PR yet): 0 blockers, 4 majors, 6 minors. Fixed: wall time vs a started save (C4) and paid primitive calls after the deadline (C4b); the dispatch bound now includes root runs and reuse candidates (Bounds); the probe is defined (E1b: gate-passing, template deps, same cargo home, fresh target, removed, false negatives recorded); `BuildTimeout` joins the probe set; `Exhausted`'s final error stated (E4); byte measure, call counting and cap/cost precedence pinned (C3); "total build attempts" mapped (C1); X1 measures the real JSON-escaped size of transcript, query and golden with mixed-character boundary tests; D52 sequencing stated.

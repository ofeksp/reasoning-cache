# Slice 03a: Phase 5 candidate loop: write, build, narration check, dispatch (M4)

**Branch:** `m4/03a-build-dispatch` **Depends on:** 02 (main at 95e22ad)
**Classification:** code; paper semantics: yes (§2.2.1 Phase 5); sandbox, generated code,
network, secrets, money or `unsafe`: yes (model-written Rust is built and run; model and guest
text is fed back to the paid B; new caller of the paid client)
**Reviewers:** tests, rust, security, spec
**Size:** about 450 production lines, excluding tests and docs (prompt text counts). Slice 03 of
the plan is split (README): **03a** (this: B writes a candidate, the host builds, checks and
dispatches it, failures go back to B, bounded by an iteration cap; no J) and **03b** (J in the
loop, registry reuse search, registration, per-build cost cap). If the implementer sees 03a
running past ~550, stop and tell the lead.

## Goal
In `crates/arc-build`, for one planned function of a validated `Analysis` (slice 01): ask B for
its Rust source, build it with `arc_host::build_function_with_config`, run the static narration
check (slice 02), dispatch the built component with its test payload, and return a candidate
that ran (its source, component, and the `CandidateRun` J will judge in 03b). Every failure a
candidate can cause becomes structured feedback for B's next attempt; host faults end the loop
as errors. At most `max_function_iterations` candidates per function.

## Paper reference
- §2.2.1 Phase 5: B implements each planned function bottom-up; each candidate is "validated
  syntactically and via static analysis of narration quality", then "dispatched with the
  original parameters", its output compared to the matching transcript fragment (J, slice
  03b). On failure B "receives structured feedback" (error messages, judge critiques, stack
  traces) and tries again, within a maximum number of iterations.
- The paper gives no reply format, no payload rule for helper functions, no feedback format and
  no iteration count: ours, recorded in **D39** (below), numbers configurable.

## Design constraints (decision D39, proposed; the implementer adds the row to ARCHITECTURE)
- **D39 (a) Reply.** B's Phase 5 reply is one strict JSON object read with D37's extraction and
  re-ask rules (`Role::Builder`, `max_format_retries` per candidate): `{"source": string}` for
  the root, `{"source": string, "test_inputs": {description: value, ...}}` for any other
  function. `source` is non-blank. A helper's `test_inputs` keys are exactly its planned
  `inputs` descriptions (no missing, no extra); the root must not send `test_inputs`.
- **D39 (b) Payloads ("dispatched with the original parameters").** The root is dispatched
  with the Phase 3 parameters as its payload (each parameter's description → its value), never
  with values B chooses. A helper's inputs are usually intermediate results, not parameters, so
  it is dispatched with B's `test_inputs`: the values its inputs take in the seed problem's
  transcript. (J sees the inputs and judges them against the transcript in 03b; the root's
  end-to-end run in slice 04 is the check that does not depend on B's choice.)
- **D39 (c) Checks, in order, per candidate:** the D30 source gate and build, and the D38
  narration check; both run on every candidate and their problems are reported together (one B
  iteration fixes both); dispatch runs only when both pass. After a successful run: every
  planned output description is in the written set (exact description; extra outputs are
  allowed), and the narration trace has at least one entry recorded by the candidate itself
  (callees' entries do not count). A failed check is feedback.
- **D39 (d) Feedback vs host fault.** Feedback (B's code caused it, goes back to B): gate
  rejections (`SourceError`s, verbatim), a failed build (the host's capped log), a build
  timeout, an over-size build output, a component the loader rejects for its imports or size,
  narration-check problems, a guest `Err`, a trap or exhausted limit (fuel, guest time,
  resource limits), missing outputs, an empty own narration. Host fault (an error, the loop
  stops, nothing goes to B): every other build, load or execution error (I/O, unsafe or locked
  work directory, checksum, ambient cargo config, registry threshold, engine mismatch, host
  `Host`/`Instantiate` faults, embedding failure) and any `NarrationError`. Classification is by
  error type, never by message text. When unsure, an error is a host fault (fail closed).
- **D39 (e) Iterations.** Each iteration is a **fresh** B request (no growing conversation)
  carrying the function's specification, the previous candidate (its source and
  `test_inputs`) and that candidate's feedback. `max_function_iterations` (default 5, ceiling
  20) candidates per function; a function then still failing is an error carrying the last
  feedback. B calls per function ≤ `max_function_iterations × (1 + max_format_retries)`.
- **D39 (f) Feedback is data.** Feedback entries are `{"stage": <gate|build|component|narration
  |run|outputs>, "message": string}`, at most `MAX_PROBLEMS` entries, each cut to
  `max_text_bytes`-style limits and the list to `max_feedback_bytes` (default 32 KiB) measured on
  the escaped text sent, with a final entry counting what was dropped. They reach B only inside
  the D37 `<untrusted-data>` section with `<` escaped, never in the system prompt or as free
  text. 03b adds J's critiques as one more stage through the same path.
- **D39 (g)** The source is parsed twice (gate in `arc-host`, narration check in `arc-build`);
  sharing one parse and nesting guard is deferred (slice 08 owns `arc-host`'s build path now).
- Host calls (`build_function_with_config`, `narration::check`, `CacheModule::compile`,
  `Executor::invoke_named`) are synchronous and run through `spawn_blocking` (D25, D37); a
  panicked or cancelled blocking task is a host fault.
- The loop is shaped so that 03b can add an acceptance step (J) between a successful run and
  returning the candidate, whose rejection becomes the next iteration's feedback, without
  changing the build and dispatch code. `arc-host` is used through its public API only, with
  default features (no `llm`); the caller supplies the executor (with its `Primitives`), the
  function registry holding already-built callees, the embedder for a fresh `Context` per
  dispatch, the `SourceGate` and the `FunctionBuildConfig`. No `arc-host` change in this slice.
- B's Phase 5 prompt states the one-file contract and the SDK and gate rules of
  `docs/caches/README.md` (one file, `pub fn run() -> Result<(), String>`, `BTreeMap` not
  `HashMap`, allow-listed macros, narrate every step), the function's description, input and
  output descriptions, its callees' descriptions and their input/output descriptions (to call
  with `arc_guest::call`), and, as data, the transcript, the template and parameters.

## Acceptance criteria
- [ ] **B request:** each candidate request uses `Role::Builder` and that role's config; the function spec, callees, transcript, parameters, previous candidate and feedback reach B only inside the data section; a `</untrusted-data>` in any of them (e.g. in a guest `Err` message or a `SourceError`) cannot close it. The system prompt gives the reply schema and the one-file contract.
- [ ] **Reply validation:** rejected and re-asked per D37: no/blank `source`, unknown fields, `test_inputs` on the root, missing `test_inputs` on a helper, a missing or extra input description. Still invalid after `max_format_retries` → error naming the function, no build.
- [ ] **Payloads:** the root runs with exactly the Phase 3 parameters (description → value); a helper runs with exactly its `test_inputs`.
- [ ] **Gate and build feedback:** a source the gate rejects is not built and its `SourceError`s reach B's next request verbatim (stage `gate`); a compile error reaches it as the capped build log (stage `build`); a build timeout and a component rejected for a forbidden import are feedback, not errors.
- [ ] **Narration feedback:** narration-check problems are feedback (stage `narration`) and are reported in the same iteration as gate/build problems; a candidate with narration problems is not dispatched. A `NarrationError` is a host fault.
- [ ] **Run feedback:** a guest `Err`, a trap and an exhausted limit (fuel or guest time) are feedback (stage `run`); a run missing a planned output description, or whose trace has no entry from the candidate itself, is feedback (stage `outputs`).
- [ ] **Host faults** (a build infrastructure error, e.g. an unsafe work directory; a registry threshold mismatch; an embedding failure) end the loop with an error and make no further B call.
- [ ] **Success:** the first candidate that passes every check is returned with its source, its built component (path and digest), the iteration count and a `CandidateRun` (description, inputs = payload, outputs = written set, narration) ready for `Judge::judge`.
- [ ] **Iteration cap:** a function whose candidates keep failing makes exactly `max_function_iterations` candidates, then fails with an error carrying the last feedback; B calls never exceed `max_function_iterations × (1 + max_format_retries)`.
- [ ] **Errors stop:** an `LlmError` (budget refusal, `RunStopped`), truncation or an oversized reply on any B call is an error at once, with no further call or build.
- [ ] **Feedback caps:** at most `MAX_PROBLEMS` entries and `max_feedback_bytes` (escaped) per request, with a count of what was dropped; a huge build log or thousands of `SourceError`s do not grow B's prompt past the cap.
- [ ] **Plan I/O cap:** Phase 4 validation rejects a function with more than `max_function_io` (default 16) inputs or more than 16 outputs (slice-01 handoff: these become a payload and a written set here).
- [ ] **Config:** `max_function_iterations`, `max_feedback_bytes` and `max_function_io` have documented defaults; `validate` rejects zero for each and `max_function_iterations` above 20.
- [ ] Doc comments cite §2.2.1 Phase 5 and D39; `docs/ARCHITECTURE.md` gets the D39 row ("proposed (M4/03a)"), the construction-pipeline Concepts row mentions the Phase 5 candidate loop, and `docs/caches/README.md` says how B's reply and the helper test inputs work.
- [ ] `arc-host` added to `arc-build` as a workspace dependency with default features only; no other new dependency outside `[workspace.dependencies]`; `cargo deny` passes; no change under `crates/arc-host/src`.

## Bounds
- B calls per function: `max_function_iterations × (1 + max_format_retries)` (default 15, ceiling 20 × 6 = 120), tested by `iteration_cap_bounds_calls`.
- Model spend: `LlmClient`'s budget guard only, tested by `budget_refusal_stops_the_loop`.
- B prompt size: the slice-01 input caps, one previous candidate (≤ `max_reply_bytes`) and the feedback cap, tested by `feedback_is_capped`.
- Build work per candidate: arc-host's build limits (timeout, `RLIMIT_CPU`, output and target size; D29/D35, hardened in slice 08). Narration-check work: D38 caps. Dispatch work: D29 per-invocation limits; the candidate runs in a fresh `Context` with only the caller's registry.
- Payload size: a helper's `test_inputs` is bounded by `max_reply_bytes` and `max_function_io` keys; tested by `test_inputs_keys_must_match_inputs`.

## Tests to add first
B is `LlmClient::fake` (or `fake_paid` with a refusing guard) with scripted replies; real builds use `build_function_with_config` on the `guests/gsm8k/` sources (pre-fetch `cargo fetch --manifest-path guests/Cargo.toml --locked`), with a shared target directory so the suite stays fast. Binding tests are mutation-confirmed (the PR lists the mutation per test).
- `implement::tests::request_uses_builder_role_and_data_section` (role config; spec and feedback only in the data section; `</untrusted-data>` in a guest error cannot close it).
- `implement::tests::invalid_replies_are_reasked`: one case per rejection in "Reply validation".
- `implement::tests::helper_passes_first_try` (`add.rs` with its `test_inputs`; returns the run with outputs and narration).
- `implement::tests::root_runs_with_parameters` (`entry.rs` with `multiply`/`add` pre-registered; payload equals the parameters).
- `implement::tests::gate_rejection_is_fed_back_verbatim` (first candidate uses `HashMap`, second is `add.rs`; second request contains the `SourceError` text; no build of the first).
- `implement::tests::compile_error_is_fed_back`, `forbidden_import_is_feedback`.
- `implement::tests::narration_and_gate_problems_reported_together`; `narration_problems_block_dispatch`.
- `implement::tests::guest_err_is_feedback`, `trap_is_feedback`, `fuel_exhaustion_is_feedback`.
- `implement::tests::missing_output_is_feedback`, `own_empty_narration_is_feedback` (narration only from a callee).
- `implement::tests::host_fault_stops_without_feedback` (e.g. unsafe work directory or registry threshold mismatch: error, no further B call; a threshold mismatch is found before any B call).
- `implement::tests::iteration_cap_bounds_calls`, `budget_refusal_stops_the_loop`, `truncated_reply_stops_the_loop`.
- `implement::tests::feedback_is_capped` (thousands of problems / a large log → entries and bytes capped, dropped count present).
- `implement::tests::test_inputs_keys_must_match_inputs`.
- `validate::tests::function_io_count_capped`; `config::tests::invalid_config_rejected` extended.
- Slice-01 and slice-02 tests unchanged and green.

## Platform-specific tests
none (build limits differ by platform but are arc-host's, tested there; this slice only
classifies their errors)

## Out of scope
- J in the loop, J critiques as feedback, registry reuse search, registering the accepted
  function, per-build cost cap (slice 03b).
- Running the whole plan bottom-up and root-level Stage 1/2 (slices 04/06).
- Sharing one parse between the source gate and the narration check (D39 g; after slice 08).
- Prompt quality against the real model (M5, needs the user's OK).

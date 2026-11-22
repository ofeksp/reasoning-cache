# Slice 04: root-level validation (Stage 1, Stage 2) and entry-point registration (M4)

**Branch:** `m4/04-root-validation` **Depends on:** 03c (main at 8e8f824)
**Classification:** code; paper semantics or money: yes (§2.2.1 root-level validation and entry
points; new paid T and J calls metered by the build budget, D43); sandbox, generated code,
network, secrets, money or `unsafe`: yes (runs generated code; T's untrusted output becomes the
root's payload; money)
**Reviewers:** tests, rust, security, spec (money and generated code: full round 2)
**Size:** about 400 production lines, excluding tests and docs. If it runs past ~500, stop and
tell the lead (the entry-point half can split off as 04b).

## Goal
After Phase 5 has registered the root function, validate it end to end the way the paper does
(Stage 1: correctness against the golden label; Stage 2: N parameter-extraction round trips by T)
and, only for a root that passed both, register the cache's entry points: the template
`q(•1…•n)` and the original input `q(o)`.

## Paper reference
§2.2.1, end of Phase 5 ("root-level validation"): after all functions are registered the root is
tested end to end in two stages. **Stage 1** dispatches the root with the original parameters `o`
and J judges its output against the transcript and the golden label. **Stage 2** simulates an
invocation: T extracts the parameters from the raw user input, the root runs on them, J judges;
repeated N times. §2.2.1 (registration): the root and its entry-point descriptions go into the
vector-indexed registries; both the template and the original input are registered as entry
points; parameter descriptions are stored with the root. §2.2.2 IS2: the extractor is T,
parameterised by the stored parameter descriptions. The paper gives no N, no pass rule, no failure
handling, no T prompt or reply format and no entry-record schema: our choices are decision
**D44** (proposed; the implementer adds the row to `docs/ARCHITECTURE.md`, citing §2.2.1,
§2.2.2 IS2 and D8, and updates the "Concepts → crates" rows for root validation and entry points).

## Design constraints (D44, proposed)
- **(a) API.** A `Builder` method (the implementer names it, e.g. `validate_root`) takes the
  `Analysis`, the raw query (the user input as given to `analyze`), the transcript, the golden
  label, the `HostEnv`, the `Judge` and the `FunctionLibrary`, and returns either a validated
  root or a typed failure (below). The validated-root value can only be obtained from a passing
  validation (no public constructor, private fields) and carries everything registration needs,
  so registration cannot be fed a root, template or query that was not validated together.
- **(b) Before any model call** (caller errors, nothing sent, `InvalidInput`-style error): the
  analysis is re-validated; query, transcript and golden label are non-blank and within their
  caps (`max_query_bytes`, `max_transcript_bytes`, `max_text_bytes` for the golden label); the
  judge's budget is the builder's (`Arc::ptr_eq`, as `implement`); the plan's root description
  is registered in the library under exactly that description; the template is not identical
  to the query (the two entry keys must differ).
- **(c) Stage 1.** The root is dispatched by its registered description with the Phase 3
  parameters (description → value) in a fresh `Context` over the env's embedder, with the
  library's registry and the env's executor, exactly as Phase 5 dispatches. The run must
  succeed, store every planned root output (exact key) and narrate at least one depth-0 line
  (the same checks as D39 c). J then judges it with `Reference { transcript, expected_answer:
  Some(golden) }`. A run that fails or a fail verdict fails Stage 1; Stage 2 is not started.
- **(d) Stage 2.** `extraction_round_trips` rounds (N, new `BuilderConfig` field, default 3,
  ceiling 10, zero rejected by `validate`; D8 says calibrate later), sequential. Each round: T
  (`Role::Target`, that role's `RoleConfig`, only through `LlmClient::complete` via the shared
  re-ask loop, so metered by the `BuildBudget` and the M2 guard) extracts the parameters from
  the raw query; the root runs on the extracted values with the same dispatch and checks as
  Stage 1; J judges it against the same reference. The first failing round ends Stage 2
  (all N must pass; later rounds would be paid calls that cannot change the outcome).
- **(e) T's request.** Only D37's data section carries untrusted text: the raw query, and per
  parameter its description, `format_example` and `valid_range`, in slot order, plus the 0-based
  `round` index (so each round's request differs and has its own record/replay fixture, as J's
  `member`; the prompt says the index does not affect the answer). Not sent: the parameter
  values, the template, the transcript, the golden label.
- **(f) T's reply.** One strict JSON object read with D37's extraction and re-ask rules
  (`max_format_retries`, as B and J): `{"parameters": {description: value, ...}}` whose keys are
  exactly the parameter descriptions (none missing, none extra; values any JSON). A reply still
  invalid after its retries **fails the round** (Stage 2 measures extraction robustness); a
  client error, truncation, an oversized reply or a cost-cap refusal is an error, not a failed
  round.
- **(g) Failure vs error.** A failed validation is a value, not an error: it says which stage
  (and round), why (extraction invalid with its problems; run failed with its feedback entries;
  J fail with member and critiques), and for Stage 2 the extracted values. Errors (abort, no
  outcome): any `LlmError` of T or J, truncation, oversized replies, a build-budget refusal
  (its own variant, never a failed validation, matched explicitly as D43 f), host faults
  (as `implement` classifies them). There is no fix loop back to B in this slice: a failed root
  validation fails the build (slice 06 decides whether to retry the build; recorded in D44).
- **(h) Entry points.** A new entry-point registry type in `arc-build` (the implementer names
  it, e.g. `EntryPoints`) over arc-core's `DescriptionRegistry`, created with the caller's
  embedder and IS1 threshold (`min_score`, D8; validated as the registry does). Registering a
  validated root adds **both** keys, the template string exactly as B wrote it (`{{k}}` slots,
  the ASCII form of `•k`, D37) and the raw query, each resolving to one shared entry record: the
  root's description (its key in the function registry), the template, and per parameter its
  description, `format_example` and `valid_range` in slot order (not the original values).
  Registration is all-or-nothing: if either key is already registered (D13 rejects exact
  duplicates) or embedding fails, the registry is unchanged (copy-on-write, as D41 a).
- **(i) Bounds.** One validation makes at most `N × (1 + max_format_retries)` T calls and
  `(1 + N) × judge_committee_size × (1 + max_format_retries)` J calls, all reserved against the
  build budget before sending; root runs are bounded by the executor's D29 limits. Extracted
  values are bounded by `max_reply_bytes` (T's whole reply) before they become a payload.

## Acceptance criteria
- [ ] A root whose Stage 1 run and verdict pass and whose N extraction rounds all pass yields a
      validated root; registering it makes both the template and the raw query resolve (exact
      and by similarity at or above `min_score`) to one record naming the root description, the
      template and the parameter specs in slot order.
- [ ] Stage 1 dispatches the root with exactly the Phase 3 values and J receives the golden
      label as the expected answer; a fail verdict or a failed run yields a Stage 1 failure and
      makes no T call.
- [ ] Each Stage 2 round sends T the raw query and the parameter specs (description, format
      example, valid range) with a distinct round index, and never the original values, the
      template, the transcript or the golden label; the root runs on T's extracted values, not on
      the Phase 3 values.
- [ ] A T reply with a missing, extra or misnamed key is re-asked; still invalid after the
      retries, the round fails with its problems; the first failed round (extraction, run or J)
      ends Stage 2 with no further T or J calls.
- [ ] Every T and J call is metered by the build's `BuildBudget`: with a cap that allows Stage 1
      but not the first T call, validation ends with the cost-cap error and nothing is sent to T.
- [ ] Caller errors (b) are reported before any model call.
- [ ] `extraction_round_trips` defaults to 3; 0 and values above 10 are rejected by
      `BuilderConfig::validate`.
- [ ] Registration is all-or-nothing: a duplicate key (either one) leaves the registry exactly as
      before; the validated root cannot be constructed outside a passing validation (a
      `compile_fail` doctest or equivalent).
- [ ] D44 is recorded in `docs/ARCHITECTURE.md`; `docs/caches/README.md` gains a short
      "Root validation and entry points" section.

## Bounds
- T and J calls: bounded by (i), tested by a call-count test with a fake client (N rounds, J
  committee, retries; a test that the call counts stop at the first failure).
- Root runs: bounded by the executor's D29 limits (fuel, guest time, memory), unchanged and
  already tested in arc-host; this slice adds no unbounded run.
- T's extracted values: bounded by `max_reply_bytes`, tested by an oversized-reply test (an
  error, nothing dispatched).

## Tests to add first
Mutation-confirmed (the PR shows each fails when the code it guards is broken). Use the existing
fake client and guest fixtures; each environment its own `cache_dir` (03c gotcha); fake model IDs
from `config/prices.toml`.
- `arc_build::root::tests::passes_and_registers_both_keys`: happy path; both keys resolve to one
  record with the right root description and parameter specs.
- `…::stage1_uses_phase3_values_and_golden`: the dispatched payload equals the Phase 3 values;
  J's request carries the golden label.
- `…::stage1_fail_makes_no_t_call`: J fails Stage 1 → failure at Stage 1, zero T calls.
- `…::stage2_runs_on_extracted_values`: T returns values different from Phase 3; the root's
  outputs reflect T's values.
- `…::t_request_carries_only_specs_and_round`: request data has the query, specs, `round`
  0..N-1 distinct; no value, template, transcript or golden label appears.
- `…::invalid_extraction_is_reasked_then_fails_round`: wrong keys → re-ask; persistent → round
  failure with problems; no J call for that round, no later rounds.
- `…::first_failing_round_stops_stage2`: J fails round k → exactly k+1 T rounds made.
- `…::t_calls_metered_by_build_budget`: cap allows Stage 1 only → cost-cap error, T never called.
- `…::t_llm_error_is_error_not_failure`: transport error / truncation / oversized reply from T.
- `…::caller_errors_before_any_call`: each (b) case, zero calls.
- `…::registration_all_or_nothing`: pre-register the query (or the template) → error, registry
  unchanged (length and resolutions).
- `arc_build::config::tests::extraction_round_trips_bounds`: default 3, 0 and 11 rejected.

## Platform-specific tests
None specific to this slice, but the tests build and run wasm guests: per the brief, Linux evidence
`scripts/gate-linux <head-sha> test` on the approval head (CI is down).

## Out of scope
- A fix loop back to B on a failed root validation; retrying the build (slice 06).
- Persisting entry points and the library (05); the `build_cache` driver and CLI (06).
- Invocation-time IS1–IS4 (M5). The T extraction prompt lives in `arc-build` for now; M5 may move
  it to a shared place so IS2 uses the same request and reply rules.
- Skipping J when T reproduces `o` exactly (a cost optimisation; not safe if the root calls
  model primitives).
- Metering model calls a dispatched root makes through `Primitives` (slice 06, D43).

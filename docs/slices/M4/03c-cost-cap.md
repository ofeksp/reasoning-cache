# Slice 03c: per-build cost cap and failed-candidate cleanup (M4)

**Branch:** `m4/03c-cost-cap` **Depends on:** 03b (main at 0ebac8f)
**Classification:** code; paper semantics or money: yes (money rule: a per-build spend cap);
sandbox, generated code, network, secrets, money or `unsafe`: yes (money; deleting files in the
cache directory)
**Reviewers:** tests, rust, security, spec (money slice: full round 2)
**Size:** about 300 production lines, excluding tests and docs. If it runs past ~450, stop and
tell the lead.

## Goal
Bound what one cache build may spend on model calls, on top of (never instead of) the M2 budget
guard's per-run and monthly caps (PLAN M4: the loop "with max-iteration and cost caps"; PLAN
estimates $1–8 per seed for B), and stop leaving every failed candidate's component in
`cache_dir`.

## Paper reference
§2.2.1 Phase 5 gives no cost cap and says nothing about intermediate artifacts; PLAN M4 requires
a cost cap. Both choices are ours: decision **D43** (proposed; the implementer adds the row to
`docs/ARCHITECTURE.md`, citing §2.2.1 Phase 5 and D14/D16).

## Design constraints (D43, proposed)
- **(a) Build budget.** One per-build budget object (the implementer names it, e.g.
  `BuildBudget`) with a cap `max_build_cost` (`BuilderConfig`, `MicroUsd`, default $10; zero
  and anything above `arc_llm::MONTHLY_CEILING` rejected by `BuilderConfig::validate`). It is
  shared by every model call of one build: B's Phases 1–4 and format re-asks, Phase 5
  candidate requests, every J committee member. It is role-agnostic so slice 04 can route T's
  extraction calls through it too. A `Builder` and a `Judge` can't be constructed without a
  budget, so no B or J call can skip it; the `Builder` and `Judge` of one build are given the
  same budget (the implementer picks the API shape).
- **(b) Reserve before sending.** Before each call, the request's maximum cost is computed with
  `PriceTable::max_cost` (D14, the **bundled** table, as the guard uses) and reserved against
  the cap: if `spent + reserved-in-flight + estimate > cap`, the call is not sent and the
  caller gets a typed error naming spent, in-flight, the estimate and the cap. A `max_cost`
  error (unknown model, serialisation) is a refusal too (fail closed). Concurrent calls on one
  budget can't jointly overshoot: the check and the reservation are one atomic step.
- **(c) Settle after the call.** A reply is charged its actual cost
  (`PriceTable::cost(&resp.usage, &resp.model)`, D16) in place of its reservation, before the
  reply is inspected (so truncated, oversized and invalid replies are charged). Any `LlmError`
  from `complete` charges the full estimate (conservative: the guard's refusal, a refusal by
  the model, a transport failure after sending and a settle failure all look alike from here;
  the guard stays the authority on real money, this cap only ever refuses more). A call whose
  future is dropped mid-flight keeps its estimate charged. Arithmetic saturates.
- **(d) Overshoot.** Spent can exceed the cap only by a reply whose actual cost exceeds its own
  estimate (D14 bounds this to one call); every later call is then refused.
- **(e) Free clients.** Fake and replay clients are metered the same way, from the reply's
  usage and model at the bundled prices, so tests exercise the real path. No arc-llm change.
- **(f) Errors.** The refusal is a new variant (in `PhaseError` or wherever fits; it must be
  distinguishable from `PhaseError::Llm` and from guard errors). In `implement`, a refusal of a
  B or J call ends the loop with an error (it is not feedback to B) and is classified
  explicitly, not by a catch-all.
- **(g) Reporting.** The budget exposes what was spent (settled) and what is reserved, for slice
  06's build report.
- **(h) Cleanup.** When `Builder::implement` returns, on **every** path (accepted, iteration cap
  exhausted, J error, cost-cap refusal, LLM error, host fault, registration failure) and when
  its future is dropped, each component file that this call built is removed unless it is the
  accepted candidate's component or any `FunctionLibrary` entry's component (paths are
  content-addressed, `<cache_dir>/<sha256 of source>.wasm`, so two candidates or two functions
  can share one file). A file that already existed before this call built it is never removed.
  Reuse candidates build nothing and remove nothing. Removal is best-effort: a missing file is
  fine and a failed removal does not change `implement`'s result (an accepted, paid function is
  never thrown away for a leftover file); D43 records this.

## Acceptance criteria
- [ ] Every B and J call of a build is metered against one shared per-build cap: a call whose
  maximum cost would exceed the remaining budget (cap − spent − in flight) is not sent (the
  fake transport sees no request) and the caller gets the typed refusal.
- [ ] The cap spans the whole build: spend in Phases 1–4 and in earlier functions' Phase 5
  reduces what later B candidates and J members may spend; it is per build, not per function
  or per call site.
- [ ] A reply is charged its actual cost at the bundled prices, including replies that are then
  rejected (truncated, oversized, invalid JSON); its reservation is released.
- [ ] An `LlmError` from a call charges that call's full estimate; a dropped (cancelled) call
  keeps its estimate charged.
- [ ] Concurrent calls on one budget never reserve more than the cap in total.
- [ ] A request the price table can't estimate is refused before sending.
- [ ] `max_build_cost` is documented and validated (zero and above `MONTHLY_CEILING`
  rejected); spent and reserved amounts are readable.
- [ ] In `implement`, a cost-cap refusal ends the loop with a typed error, explicitly
  classified, not sent to B as feedback.
- [ ] After `implement` returns (any path) or is dropped (see Bounds for a build still running), no failed candidate's component
  built by that call remains in `cache_dir`; the accepted component and every library entry's
  component remain; a file that existed before the call is untouched; a removal failure does
  not change the result.
- [ ] D43 recorded in `docs/ARCHITECTURE.md`; crate docs (`lib.rs`) mention the cap.

## Bounds
- Build spend: `max_build_cost`, tested by `build_cost_cap_refuses_before_sending` and
  `cap_spans_phases_and_judge`. Overshoot by one call whose actual cost exceeds its estimate
  (D14), tested by `overshoot_refuses_next_call`.
- Leftover component files after a failed removal (best-effort cleanup): at most
  `max_function_iterations` files per `implement` call, each at most
  `HostConfig::max_component_bytes`; not tested beyond `removal_failure_keeps_result`.
- A candidate build still running in `spawn_blocking` when the `implement` future is dropped
  can write its `.wasm` after the cleanup ran (added in review round 1; accepted): at most one
  file per dropped `implement` call, at most `HostConfig::max_component_bytes`; recorded in
  D43, slice 05's store owns any sweep.
- Cross-process races on a shared `cache_dir` (another build writing the same digest between
  the existence check and the removal), and likewise two builds (two libraries) in one process
  on one `cache_dir`: not handled; one cache directory per build is the
  operator's contract until slice 05 defines the store. Recorded in D43.

## Tests to add first
Binding tests are mutation-confirmed (the PR shows each fails when the code it guards is
broken). Module names are suggestions.
- `cost::tests::build_cost_cap_refuses_before_sending`: estimate over the remaining budget →
  typed refusal, the fake transport received no request.
- `cost::tests::actual_cost_charged`: spent equals `PriceTable::cost` of the reply's usage;
  reservation released.
- `cost::tests::rejected_reply_still_charged`: a truncated or invalid reply is charged.
- `cost::tests::failed_call_charges_estimate`: an `LlmError` charges the estimate.
- `cost::tests::cancelled_call_keeps_estimate`: dropping the call future leaves the estimate
  charged.
- `cost::tests::concurrent_reservations_respect_cap`: two concurrent reservations that fit
  alone but not together → one is refused.
- `cost::tests::unknown_model_refused`: `max_cost` error → refusal, nothing sent.
- `cost::tests::overshoot_refuses_next_call`.
- `cost::tests::cap_spans_phases_and_judge`: spend in `analyze` plus a J member leaves too
  little for the next B candidate → refused; one budget across `Builder` and `Judge`.
- `config::tests::max_build_cost_validated`: zero and above the ceiling rejected.
- `implement::tests::cost_cap_ends_loop`: refusal mid-loop → typed `ImplementError`, no
  further calls, components cleaned up.
- `implement::tests::failed_candidates_cleaned_up`: several failing candidates then an
  accepted one → only the accepted `.wasm` remains.
- `implement::tests::cleanup_on_failure_paths`: iteration cap exhausted / J error → no
  candidate `.wasm` left; a pre-existing file and a library entry's file with the same digest
  are kept.
- `implement::tests::removal_failure_keeps_result`: an unremovable leftover (e.g. replaced by a
  non-empty directory) does not change an accepted result.
- `implement::tests::cleanup_on_drop`: dropping the `implement` future removes what it built.

## Platform-specific tests
none (file removal and fakes behave the same on Linux and macOS).

## Out of scope
- Pipeline-wide call, byte and wall-time caps (07); the build report itself (06).
- Routing T through the budget (04 does it with this API).
- Model calls a dispatched candidate makes through the caller-supplied `Primitives` during
  Phase 5: they go through the guard but not yet through this budget; slice 06 (the pipeline
  driver, which builds the executor) routes them through it (added in review round 1). Docs
  must say "every B and J call", not "every model call".
- Any arc-llm or arc-host change.

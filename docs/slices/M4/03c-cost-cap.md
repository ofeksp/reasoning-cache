# Slice 03c: per-build cost cap and failed-candidate cleanup (M4)

**Branch:** `m4/03c-cost-cap` **Depends on:** 03b
**Classification:** code; paper semantics or money: yes (money rule: a spend cap); sandbox,
generated code, network, secrets, money or `unsafe`: yes (money)
**Reviewers:** tests, rust, security, spec
**Size:** about 200 production lines, excluding tests and docs

Status: **draft** written by the 03b lead; the 03c lead re-checks it against 03b's merged API,
takes its decision number from `scripts/next-decision` and finalises it before spawning the
implementer.

## Goal
Bound what one cache build may spend on B and J, on top of the budget guard's per-run and
monthly caps (PLAN: M4 loop "with max-iteration and cost caps"; PLAN estimates $1–8 per seed for
B's build), and stop leaving every failed candidate's component in `cache_dir`.

## Paper reference
§2.2.1 Phase 5 gives no cost cap; PLAN M4 requires one. Ours, recorded as a new decision.

## Design constraints (proposed)
- A per-build meter shared by every B and J call of one build (Phases 1–4, Phase 5 candidates,
  J members). Before each call: refuse it if spent + the request's maximum cost
  (`arc_llm::PriceTable::max_cost`, D14) would exceed `max_build_cost` (default $10;
  configurable, zero rejected). After each reply: add its actual cost
  (`PriceTable::cost(usage, served_model)`); a call that failed after sending (cost unknown) adds
  its maximum cost (conservative). The guard stays the authority on real money; this cap only
  ever refuses more. No arc-llm change needed (both functions are public); an unknown model in
  the price table is a refusal (fail closed).
- A refusal is an error before the call (no request sent), naming spent, estimate and cap.
- Failed candidates' components built into `cache_dir` are removed once the function is
  accepted or fails, unless the same digest is the accepted one or already registered; the
  accepted component stays. Removal errors are logged-and-ignored or a host fault: decide and
  record.

## Acceptance criteria (draft)
- [ ] Every B and J call of a build goes through the meter; a call whose maximum cost would exceed the remaining per-build budget is not sent and the build fails with a typed error.
- [ ] Actual cost (from the reply's usage at the bundled prices) is charged after each reply; an `LlmError` after sending charges the estimate.
- [ ] `max_build_cost` documented, zero rejected; the cap is per build, not per function.
- [ ] Failed candidates' `.wasm` files are gone after `implement` returns; the accepted one remains.

## Bounds
- Build spend: `max_build_cost`, tested by `build_cost_cap_refuses_before_sending`.

## Tests to add first
- `cost::tests::build_cost_cap_refuses_before_sending`, `actual_cost_charged`, `failed_call_charges_estimate`, `cap_spans_phases_and_judge`.
- `implement::tests::failed_candidates_cleaned_up`.

## Platform-specific tests
none

## Out of scope
- Pipeline-wide call, byte and wall-time caps (07).

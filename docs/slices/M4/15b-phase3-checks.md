# Slice 15b: Phase 3/4 checks, preflight and D56 (M4 cleanup)

**Branch:** `m4/15b-phase3-checks` **Depends on:** 15a (both edit `arc-build`; implementation
starts once 15a has merged, on a branch that contains it)
**Classification:** code; paper semantics or money: yes (§2.2.1 Phase 3 and Phase 5 rules; D56
changes how many paid J calls Stage 2 makes; the failure report's spend figures); sandbox,
generated code, network, secrets, money or `unsafe`: yes in the sense of the matrix (it parses
and accepts untrusted model output, and decides when a paid call is skipped)
**Reviewers:** tests, rust, spec, security, codex (round 1)
**Size:** about 320 production lines, excluding tests, fixtures and docs (estimate: A 50, B 10,
C 10, D 25 incl. arc-core, E 25, F 35, G 60, K 50, L about -20 net, optional H 50). Crates:
`arc-build`; one small addition to `arc-core` (D); in `arc-cli` the reserved figure's line (E),
the key-directory accessor's use (K), the test literals of `BuildFailure` and the regenerated
committed replay fixtures (J); in `arc-llm` the shared escaping (L). Slice 16 has merged
(#135), so nothing else edits those crates now. If the implementation passes ~450 production
lines the implementer stops and reports, and K and L move to a later arc-build slice.

**One-way door:** no (no trust boundary, WIT or on-disk format changes; D56 is decided by the
user).

## Goal
Fix group 2 of the M4 integration review triage (`docs/reviews/M4-triage.md`, "Proposed
fix-slice grouping": C10, C12, C13, C9, C8, spec m1; optional C11, C7) and implement **D56**
(decided by the user 2026-11-24). Also the two arc-build follow-ups slice 16 left in
`docs/PLAN.md`, Follow-ups (the manager asked to fold them in): the store refusing the
signing-key directory with a key-directory accessor (D58 c), and one copy of the
control-character escaping. The triage entries are binding: each names the evidence and
the fix. Decision **D57** gets parts (f) onward here (15a wrote (a)–(e)). Optional C16 (the
`e2e_build` fidelity items) is folded into J's tests because D56 and m1 change exactly what it
asserts.

## Paper reference
- §2.2.1 Phase 3 (parameter recognition): parameters are the values a similar problem would
  change; the paper excludes an entire problem description or a multi-sentence narrative as a
  parameter (C10).
- §2.2.1 Phase 1 and Phase 5: Phase 1 isolates the expected output, the correctness reference
  of Phase 5 (spec m1).
- §2.2.1 end of Phase 5 (root-level validation, Stage 2: T's extraction round trips): D44, D56.

## Acceptance criteria

**A. No whole-problem parameter (C10, user default: fix it here).**
- [ ] B's Phase 3 instructions state the rule: a parameter is a value a similar problem would
  change (a number, quantity, name, short phrase, or a list of such values), never the whole
  problem, a whole narrative sentence or several sentences.
- [ ] A Phase 3 reply whose template has no literal text left once its slots are removed (only
  slots, whitespace and punctuation: no letter or digit outside the slots) is invalid when the
  isolated input (Phase 1) has more than one sentence. It is re-asked per D37 with a problem
  that says the template has no text besides its slots while the input has several sentences.
  The same check runs wherever the analysis is re-validated (Phase 4's and Phase 5's input
  checks, `validate_root`'s D44 b), so a caller-supplied analysis cannot skip it.
- [ ] "Letter or digit" means Unicode alphabetic or numeric characters (so non-Latin text left in
  the template counts as literal text).
- [ ] "More than one sentence" is a documented heuristic (D57): the input contains a sentence end
  followed by more non-whitespace text, where a sentence end is `.`, `!` or `?` (possibly
  repeated, possibly followed by closing quotes or brackets) followed by whitespace, or one of
  the full-width ends U+3002, U+FF01, U+FF1F (no whitespace needed). So `3.5`, `$2.50`, a
  trailing `e.g.` and a single question are one sentence; `Maya picks 3 apples. How many?` is
  two, and so is a Chinese input with a U+3002 followed by a question. An abbreviation followed
  by a space (`Mr. Lee buys 3 apples`) counts as two sentences: a false rejection, accepted
  because it only refuses a slots-only template, which the prompt already forbids for such
  input, and costs one re-ask.
- [ ] Still accepted: a slots-only template for an input with no sentence end followed by more
  text; any template with literal text left (e.g. `Sort {{1}} in ascending order.`, where
  `{{1}}` is a list); every template the existing tests accept.

**B. Parameter-count cap (C12).**
- [ ] Phase 3 refuses more than `max_function_io` parameters (default 16; the root takes every
  parameter as an input, D39 b, and a plan function's input list is capped by the same value),
  re-asked per D37 with a problem naming the count and the cap, and refused the same way at
  every re-validation.

**C. Blank `valid_range` (C13).**
- [ ] A `valid_range` that is empty or whitespace only is accepted (as today), and everywhere it
  leaves Phase 3 it is the empty string: in the artifact later phases and the caller see, in T's
  extraction requests, in the `EntryRecord` and in the saved manifest. A caller-supplied analysis
  with a whitespace-only range is treated the same at root validation (T's request and the entry
  carry `""`).

**D. Context config preflight (C9).**
- [ ] `build_cache` refuses an invalid `ContextConfig` (`load_min_score` NaN or outside
  `[-1, 1]`) before any model call and before the store directory is created, as a caller error
  (`BuildError::InvalidInput` or `BuildError::Config`, listed with the other preflight problems),
  with zero requests sent.
- [ ] The rule lives in one place: arc-core exposes the check on `ContextConfig` (the only
  arc-core change), and `Context::new` and the preflight both use it.

**E. In-flight spend in the failure report (C8).**
- [ ] A `BuildFailure` reports, next to the settled `spent`, the build budget's amount still
  reserved by calls in flight when the report is made (e.g. a primitive call held in a blocking
  dispatch when the wall-time cap fires), so `spent + reserved` bounds what the build can
  still be charged. A build that ends with nothing in flight reports zero reserved.
- [ ] The two figures are read together, after the build budget is closed and as one consistent
  snapshot, so a call settling between the two reads is neither counted twice nor missed.
- [ ] Where the failure is shown with its spend (its `Display`, and `arc build`'s failure
  output), the reserved amount is shown too when it is non-zero. Existing code that builds a
  `BuildFailure` (arc-cli's tests) is updated.

**F. Phase 1's expected output is the root's Phase 5 reference (spec m1).**
- [ ] In Phase 5, J judges the plan's root function against `Reference { transcript,
  expected_answer: Some(<Phase 1 expected_output>) }`; helpers keep `expected_answer: None`
  (D41 d). Stage 1 and Stage 2 keep the golden label (D44 c).
- [ ] J can never refuse that reference after a paid call: Phase 1 refuses (re-asks) an
  `expected_output` that does not fit the cap J applies to an expected answer (today
  `max_query_bytes` as sent, `Judge::check_reference`; one rule shared by both places, not a
  second copy), and `implement` for the root checks the reference against the judge's caps
  before its first B call (a caller-supplied analysis), as an input error with no request sent.
- [ ] When S's expected output and the golden label disagree, nothing new happens: Phase 5
  accepts a root J passes against S's answer, Stage 1 then fails it against the golden label,
  and `build_cache` retries the attempt (D44 g, D46 c). The golden label stays the final
  correctness check.
- [ ] The doc at `artifacts.rs` (`Isolation`) and D41 d say what the code does.

**G. D56: Stage 2 reuses J's verdict for byte-identical evidence.**
- [ ] Every Stage 2 round still has T extract the parameters and still runs the root on T's
  values with every Phase 5 check (unchanged, D44 d).
- [ ] If a round's evidence equals, byte for byte, evidence that J (the whole committee) passed
  earlier in the same `validate_root` call (Stage 1 or an earlier round), the round passes with
  no J call and no build-budget reservation for J. The evidence is the run as J's request
  shows it (today the `function` member of J's data: the root's description, input values,
  outputs and narration), compared on its serialised bytes, not by value equality (`0.0` and
  `-0.0` are equal values but different evidence). The reference is the same in every round.
- [ ] If anything in the evidence differs (a value written differently, e.g. `3` vs `3.0` or
  `0.0` vs `-0.0`, a different output, different narration), J judges as before. Only passes are reused; a failed
  verdict ends Stage 2 as today.
- [ ] The outcome is unchanged in kind (`RootValidation::Passed`/`Failed`); the D44 i bound on
  J calls stays an upper bound. D44 d's text and D56's row say "implemented (M4/15b)" where
  they now say it is to be implemented.

**H. Optional, in this order, only while the slice stays under ~400 production lines.**
- [ ] C11: the Phase 4 value-independence check also finds numerals written with an exponent
  (`1e3` for 1000) and compares large integers exactly (2^53 + 1 is not 2^53).
- [ ] C7: once the wall-time deadline has passed, a new reservation against the build budget is
  refused with the wall-time cap error and no request is sent (observable: a test whose
  deadline has passed before a call gets that refusal and zero requests).
Each one done is listed in the PR; one not done stays where the triage put it (no action).

**K. The store refuses the signing-key directory (D58 c follow-up).**
- [ ] `CacheStore` (library callers, not only `arc build`) refuses a store directory that is the
  directory holding the signing key or an ancestor of it, compared on canonical paths, before
  anything is written, with an error naming both paths (display-safe).
- [ ] arc-build exposes the key directory's location (an accessor next to `StoreKey`), and
  `arc build`'s store-path check uses it instead of deriving the path again; the CLI's
  behaviour is unchanged.

**L. One copy of the control-character escaping (slice 16 reviewer-rust m2).**
- [ ] arc-build's `display_safe` and arc-llm's ledger-notice escaping are one function, in the
  crate lower in the dependency graph (arc-build depends on arc-llm), with the existing tests of
  both callers still passing and their output unchanged byte for byte.

**I. Records.**
- [ ] `docs/ARCHITECTURE.md`: D57 (f) onward record the choices (sentence heuristic, the count
  cap reusing `max_function_io`, blank range canonicalised, the context-config check, the
  reserved figure, the m1 choice, D56's evidence definition, the key-directory refusal),
  status `proposed (M4/15b)`; D37 (Phase 3 rules), D41 d, D44 c/d/i, D56 and D58 c amended to
  match. The PR says the two Follow-ups rows of K and L are done; the manager removes them from
  `docs/PLAN.md`.

**J. Replay fixtures and `e2e_build` (C16 folded in).**
- [ ] `arc-build`'s `e2e_build` asserts what this slice changes: the root's Phase 5 J request
  carries Phase 1's expected output; with T recovering the Phase 3 values, Stage 2 makes no J
  call; the `add` helper's `test_inputs` are the transcript's values (24 and 12), and the J
  request for it carries them as evidence; the variant query differs from the seed in its prose,
  not only its numbers.
- [ ] `arc-cli`'s committed build fixtures are regenerated with its ignored generator (no paid
  call; `crates/arc-cli/src/build/tests/fixtures.rs`), and the arc-cli tests that assert the
  fixture count or the demo's `spent` figure are updated to the new values. Nothing else in
  `arc-cli` changes beyond E and K.

## Bounds
- Stage 2 verdict reuse: the comparison costs CPU proportional to the evidence, which is bounded
  by the root run's output and narration caps (D39 c, D29); the stored passed evidence is at most
  `1 + N` runs (N ≤ 10); tested by G's tests with large outputs.
- Nothing is newly excluded from a budget: skipped J calls only reduce spend.

## Validation rules for model output
- Phase 3 template (B): slots-only template with a multi-sentence isolated input → re-ask
  (A); more than `max_function_io` parameters → re-ask (B); whitespace-only `valid_range` →
  accepted and stored as `""` (C).
- Phase 1 (B): `expected_output` larger than J's expected-answer cap (as sent) → re-ask (F).
- Phase 4 (B, optional H): exponent numerals and exact large integers in value independence.
- Stage 2 (J): a reused verdict is only ever a pass that J itself gave for identical evidence.

## Tests to add first
Binding tests are mutation-confirmed (`scripts/mutants` with `MUTANTS_JOBS=1`, or a hand-made
mutant noted in the PR).
- `phases::tests::phase3_reasks_when_the_only_slot_is_the_whole_problem`: template `{{1}}`
  with the whole two-sentence input as its value is re-asked; then a valid reply is accepted.
- `validate::tests::slots_only_template_rules`: the A accept/refuse table (one-sentence input,
  literal text left, decimals, abbreviations, punctuation-only template, two-sentence input).
- `root::tests::revalidation_refuses_a_whole_problem_parameter`: a caller-supplied analysis with
  a slots-only template for a multi-sentence input is refused before any call.
- `validate::tests::parameter_count_is_capped`: 16 accepted, 17 refused naming 17 and 16.
- `root::tests::blank_valid_range_is_sent_and_stored_empty`: `"\n" × 1025` (and `"  "`) as a
  range: T's request and the `EntryRecord` carry `""`; the saved manifest too (store test).
- `driver::tests::invalid_context_config_is_refused_before_any_call`: `load_min_score` 2.0 and
  NaN: zero requests, no store directory (add to the existing caller-error test if that fits).
- `arc_core::context::tests::context_config_check_matches_context_new`.
- `driver::tests::timeout_reports_reserved_in_flight_spend`: a wall-time stop while a call holds
  a reservation reports it as reserved; a normal failure reports zero.
- `implement::tests::root_candidate_is_judged_against_phase1_expected_output` and
  `..._helpers_have_no_expected_answer`.
- `phases::tests::phase1_reasks_an_expected_output_over_the_judge_cap`, and
  `implement::tests::oversized_root_reference_is_refused_before_any_call`.
- `root::tests::stage2_reuses_a_pass_for_identical_evidence`: T returns the Phase 3 values in
  every round: J is called only for Stage 1 (committee sizes 1 and 3), the build budget reserves
  no Stage 2 J call, the outcome is `Passed`.
- `root::tests::stage2_judges_when_evidence_differs`: different values in round 1 (J called),
  the same values again in round 2 (reused); `3` vs `3.0`; `0.0` vs `-0.0`; same outputs with
  different narration; each differing case calls J.
- `store::tests::store_holding_the_key_directory_is_refused`: the key directory itself and an
  ancestor are refused (also through a symlinked alias), a sibling is accepted, nothing written.
- The existing display-safety tests of both callers of the shared escaping (L) keep passing
  unchanged.
- `root::tests::a_failed_verdict_is_never_reused`.
- `e2e_build` changes (J above).

## Platform-specific tests
none.

## Out of scope
- Group 1 (15a), group 3 and C17 (slice 16), C4, C6, D52 i(3) (M5 container slice), spec nits
  n1–n5 (docs PR).
- A fix loop from root validation back to B (D44 g unchanged).
- Re-tuning other prompt text (M5 live runs).

## Alternatives considered
n/a (not a one-way door). Choices left open by the triage, recorded in D57:
- C10: reject only the clearly detectable case (slots-only template, multi-sentence input) and
  state the rule in the prompt, rather than a length or "mostly slots" ratio, which would reject
  legitimate list parameters.
- C12: reuse `max_function_io` rather than a new cap: the root takes every parameter as an
  input, so more parameters than that could never form a valid plan.
- C13: canonicalise rather than re-ask (an empty range is allowed, so a blank one is the same
  intent and needs no paid re-ask).
- m1: pass the expected output to J for the root (the paper's reading and the current doc's
  claim) rather than documenting it as unused.
- D56 evidence: the run as J sees it, compared byte for byte, rather than "T's values equal the
  Phase 3 values" (which would miss a deterministic root reached by different but equivalent
  values, and would be wrong for a root whose output depends on how a value is written).

## Spec review
`reviewer-spec` on `181ba3328d4315316f5168b14303ea93e99c0784`
(https://github.com/ofeksp/reasoning-cache/pull/143#issuecomment-7128212074): 0 blockers,
1 major, 6 minors, all fixed in the next commit. Major: adding the reserved figure breaks
arc-cli's `BuildFailure` literals, which the spec forbade touching (slice 16 has merged since,
so arc-cli edits for E, K and the literals are now allowed). Minors: the two spend figures are
one snapshot after close; D56's evidence is J's `function` member compared on serialised bytes
(the round-label clause dropped, `0.0`/`-0.0` added); the sentence heuristic covers full-width
ends, names Unicode alphanumerics and states the abbreviation false rejection; the
S-vs-golden disagreement is stated; the Phase 1 cap shares J's rule; C7 has an observable.
Manager's request (after the review): K and L folded in from `docs/PLAN.md`, Follow-ups.

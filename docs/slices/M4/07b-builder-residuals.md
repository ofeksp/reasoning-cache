# Slice 07b: builder residuals and load-robust timing tests (M4)

**Branch:** `m4/07b-builder-residuals` **Depends on:** 06a (main at 1cf0b32)
**Classification:** code; paper semantics or money: no (D13 tie order is runtime semantics, not
the paper's; no money path changes); sandbox, generated code, network, secrets, money or
`unsafe`: yes, marginally (the signed store manifest's format changes; generated code is still
built in the tests touched here)
**Reviewers:** tests, rust, security, spec (row 07; spec because D45/D13 semantics change)
**Size:** about 120 production lines, excluding tests and docs: store order about 60, anything
the mutants triage turns up about 30, timing-test support (test-only code does not count) and
nextest config about 30. Most of the slice is tests.
**Split:** slice 07 was split at spec time (estimate ~500 lines): 07b (this, first, because
item 8 unblocks every slice's gate) takes M4 row 07's residual items 2, 3, 6, 7 and 8; 07a
(`07a-pipeline-caps.md`) takes the pipeline-wide caps, the environment/source build-error
split and the escaped transcript bound.

## Goal
Close the review residuals that live in `arc-build` (store order, the 12 surviving mutants of
PR #79, the D49 threshold assertion, the cache-dir/read-back item) and make the three timing
tests that flake under load or on a cold guest-build cache pass reliably in `merge-pr`'s fresh
worktree, without weakening what they check.

## Paper reference
n/a for the paper. D13 (registration-order tiebreak), D45 (b) (manifest format), D49 (b)
(score tolerance), D39 (e)/(f) (previous candidate and feedback caps).

## Acceptance criteria
**Store order (M1 triage major 1, `docs/reviews/M1-triage.md` group 3)**
- [ ] S1. A cache saved and loaded again resolves every query to the same function as it did
  in the built library before the save, including queries whose top two candidates tie exactly
  on score (D13's registration-order tiebreak survives the round trip). Same for entry points
  (IS1 matching over the loaded entry keys).
- [ ] S2. Design (fixed here, lead's choice): the manifest lists functions in their
  registration order and entry points in theirs (two independent orders, no ordinal field),
  and the loader registers them in list order. Registration order is recorded in `arc-build`
  (the `FunctionLibrary` keeps it next to its entries; `EntryPoints` already iterates its
  `DescriptionRegistry` in registration order). `arc-host`'s `FunctionRegistry` is not changed.
  Equal caches registered in the same order serialise to identical bytes and a loaded cache
  re-saves to the bytes it was loaded from; the same functions registered in a different order
  now serialise differently (intended, it is a different cache under D13).
- [ ] S3. The manifest `version` becomes 2; a version-1 manifest is refused at load with a
  typed problem before anything is compiled (no store from before this slice needs to load:
  none has been built outside tests). Duplicate descriptions or templates stay refused as
  today. The manifest stays signed (D45 c).
- [ ] S4. D45 (b) is amended in `docs/ARCHITECTURE.md` (sorted lists replaced by the order
  rule) and D52 records the choice.

**Surviving mutants of PR #79 (`docs/orchestration-review.md`, C5 trial)**
- [ ] M1. Each of the 12 mutants that survived in `crates/arc-build/src/implement.rs`
  (`bounded_previous` 4, `cap_feedback` 1, `fit_prefix` 7) is either killed by a new or changed
  test, or listed in the PR description as equivalent with a one-line argument why no input
  can tell it apart; an equivalent mutant also gets a one-line `// mutants: equivalent: …`
  comment at its site, so the record outlives the PR. The PR description lists all 12 with
  their outcome. Re-generate the list
  with `cargo mutants` restricted to those three functions on the current `main` (line numbers
  moved since #79); if the set differs from 12, triage what the current run reports.
- [ ] M2. If a mutant exposes a real bug (the escaped-size accounting of control characters in
  `fit_prefix`, or a boundary in the D39 e/f caps), it is fixed and the fix has a regression
  test that fails without it.

**D49 threshold in root tests (M4/12 handoff)**
- [ ] T1. `crates/arc-build/src/root/tests.rs` (currently line 218) asserts a hit with
  `arc_core::meets_threshold` instead of comparing the raw score with `min_score`; no other
  arc-build test or production path compares a resolve score with a threshold directly (grep
  and fix any other site the same way).

**cache_dir / read-back residual (M4/08 follow-up 2, M4/05 handoff)**
- [ ] R1. The PR description states, with file:line evidence, which parts of 08 follow-up (2)
  are closed (05 moved the `cache_dir` owner/mode check and the locked read-back into
  `arc-host::build_component`) and lists every remaining path-based access to the cache
  directory in `arc-build` (e.g. the D43 h existence probe and cleanup unlink by path). Each is
  either changed to go through a checked handle, or recorded in D52 as accepted with its bound
  (owner-only, locked store directory, D46 d); accept-and-record is the expected outcome
  within this slice's size. Anything that remains in `arc-host` is recorded
  in D52 as a slice-14 item and not changed here.

**Timing tests under load (M4/10 and M4/06a handoffs)**
- [ ] L1. Cause (M4/10 handoff): the test calibrates a spin size by wall-clock guest time,
  which preemption under load inflates ("no stable spin size was found"). The test
  passes on a machine under heavy
  CPU load (evidence: 10 consecutive passes while every core runs a busy loop, e.g. `yes >
  /dev/null` × the CPU count, numbers in the PR), and still fails when guest time is not shared
  across the `do` tree (evidence: a hand-made mutant of the sharing in `arc-host` that resets or
  forks the budget per callee makes it fail, run once under the same busy-loop load; mutant described in the PR, not
  committed). The
  change is limited to this test and test-only helpers in `crates/arc-host/src/tests/`
  (slice 13 works in `arc-host` in parallel: no production file of `arc-host` changes). If a
  robust test turns out to need an `arc-host` production change, stop and report to the lead,
  who escalates; do not edit it.
- [ ] L2. `arc-build implement::tests::a_similar_description_is_not_the_planned_callee` and
  `arc-build driver::tests::d1_builds_saves_and_reports_a_loadable_cache` pass with a cold
  guest-build cache in a fresh worktree while the rest of `scripts/gate test` runs (the
  `merge-pr` case). Evidence in the PR: the timings of a cold `scripts/gate test` in a fresh
  `git worktree` (no `target/`), and the cause of each timeout (what the test waited on).
- [ ] L3. Neither test loses an assertion, and every test still has a finite watchdog: a hung
  build or a hung guest still fails the gate within a bounded time. A raised timeout is allowed
  only with the measurement that justifies it written next to it in `.config/nextest.toml`
  (the file's existing style), as a new override scoped to exactly the tests that need it (the
  current arc-build override covers all of `implement::`, `driver::`, `root::`).
- [ ] L5. (Added by the manager after spec review.) `arc-host tests::dispatch::do_fuel_is_shared`
  timed out at 180 s under load (about 110 s alone on macOS, 32–79 s on the old Linux CI
  runner; it runs beside other tests under the 3 × 60 s arc-host watchdog;
  `docs/handoffs/manager.md`, "CI status"). It passes reliably under load and in the cold
  `scripts/gate test` run, still fails when fuel is not shared across the `do` tree (a
  hand-made mutant of the sharing, described in the PR), and keeps a finite watchdog. First
  lever: the nextest groups in `.config/nextest.toml` (e.g. keep the `cold-build` group from
  crowding it, or a scoped group/override with its measurement next to it); a test change only
  if that is not enough. Same rule as L1: only `crates/arc-host/src/tests/` and
  `.config/nextest.toml`, no `arc-host` production file.
- [ ] L4. Any other test in `arc-build` found timing out cold in the L2 run for the same cause
  is fixed the same way (listed in the PR).

## Bounds
- Timing tests: no test runs without a watchdog (nextest `slow-timeout` with `terminate-after`,
  or the test's own deadline); tested by the L2/L3 evidence.
- None else excluded.

## Validation rules for model output
n/a (no model output is parsed here; the manifest is host-written and signed, its load-time
checks in S3 are listed above).

## Decision number
D52 (reserved for slice 07; proposed). 07b creates the D52 row with its parts; 07a, which
starts from `main` after 07b merges, appends its parts to the same row. The slices are
sequential, so they never edit the row in parallel.

## Tests to add first
- `arc-build store::tests::a_round_trip_keeps_the_tie_winner`: two functions whose descriptions
  tie exactly under the fake embedder (bag of words, `registry.rs` shows such a pair), registered
  in the order that sorting would reverse; save, load, resolve the tie query: same winner as
  before the save. Mutation-confirmed: fails on the current sorted save.
- `arc-build store::tests::entry_points_keep_registration_order`: the same for entry keys.
- `arc-build store::tests::a_reloaded_cache_resaves_identically` (or the existing test, extended
  to a non-sorted registration order).
- `arc-build store::tests::a_version_1_manifest_is_refused` (S3).
- `arc-build implement::tests::<mutant killers>`: one or more per killed mutant, named after
  the behaviour (e.g. the escaped size of a control character at the exact room boundary).
- The changed `root::tests` assertion (T1).

## Platform-specific tests
- `arc-host tests::dispatch::do_guest_time_is_shared`: guest time is measured by wall-clock
  epoch ticks on both platforms; Linux evidence: `scripts/gate-linux <head-sha> test`, its
  result line in the PR (the brief requires it for the arc-host test change).

## Out of scope
- Pipeline-wide caps, the build-error split, the escaped transcript bound: slice 07a.
- Any `arc-host` production change (slice 13 runs there in parallel; slice 14 owns build-env
  residuals).
- Re-recording any replay fixture (paid).

## Spec review
Round 1 on PR #97 (tests, rust, security, spec): 1 major (tests: the L1 test passed a fresh-budget-per-callee mutant at load 67–107; fixed with a 1 s budget), minors fixed in the same push (store.rs survivor and `register` order tests, `IndexMap` library, comments, D52 c wording). L5 was added by the manager and done in this PR.

Spec: reviewer-spec (one run, no PR yet): 0 blockers, 2 majors, 5 minors. Fixed: D52 sequencing between 07b and 07a stated; store-order design fixed in S2/S3 (list order per kind, recorded in `arc-build`'s library, manifest version 2, v1 refused); L1 names its cause, its mutant runs under load, and an arc-host production need stops and escalates; equivalent mutants get a durable comment; raised timeouts are scoped overrides; R1 expects accept-and-record.

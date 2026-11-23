# Slice 03: gate speed (tooling)

**Branch:** `tooling/03-gate-speed` **Depends on:** PR #111 (merged; merge gates run cold, the
"before" numbers below are cold)
**Classification:** tooling (scripts, `.config/nextest.toml`, root `Cargo.toml` profile, test-only
code in `crates/*/tests` and `#[cfg(test)]` helpers; no production code); paper semantics or money:
no; sandbox, generated code, network, secrets, money or `unsafe`: no (guest builds in tests keep
the production `BuildOptions` and sandbox)
**Reviewers:** tests, rust (Rust test code and script quality), codex, security (D: the pre-push
`gate test` skip for `merge-pr --update` is a hook-bypass path)
**Size:** about 600 lines (scripts ~450 including `merge-pr --update` and the pre-push skip,
Rust test helpers ~100, config ~50), excluding tests of the scripts and docs. Over the ~400 target
because of the owner's O1 addition (D); kept in one PR (#113) at the manager's instruction.

**One-way door:** no. What the merge gate proves is unchanged. The owner decided O1-O3
(2026-11-23, "Owner decisions" below); the only new path, the O1 pre-push skip, gives up the early
`gate test` only for a push whose `gate full` runs on the same head before any merge.

## Goal
Bring a merge (the lead's last push running `scripts/gate test`, then `scripts/merge-pr` running a
cold `scripts/gate full`) from about 37 min to about 15 min of wall time on the shared 12-core
Mac, with the same tests, doctests, script tests and checks, and stop script tests leaking
processes. Owner request, 2026-11-23; `docs/PLAN.md` Follow-ups row "Gate too slow".

## Paper reference
n/a

## Measurements (lead, 2026-11-23, `origin/main` 90b07fe)
Method: the commands of `scripts/gate full`, one by one, timed, in a throwaway worktree with its
own `target/`, `CARGO_INCREMENTAL=0` (as `gate-pr`), holding a gate slot through
`scripts/lib/gate-lib.sh` (6 build jobs, 6 test threads), load average 4-9 from other sessions
(PR #111's merge gate ran alongside). Scripts and logs were in the lead's scratchpad; the numbers
are here.

| Phase | Cold (s) | Warm, no change (s) | Notes |
|---|---|---|---|
| rustfmt ×2, machete | 0.5 | | |
| clippy workspace | 29.7 | | |
| clippy guests (wasm32-wasip2) | 8.4 | | |
| clippy cross-check x86_64-linux | 29.2 | | |
| test build (`cargo test --no-run`) | 28.7 | 0.3 | |
| nextest, non-e2e (1171 tests) | 566.8 | 437.6 | sum of test times 1403 / 1097 |
| doctests workspace | 3.9 | | |
| doctest `arc-host` without features (D26) | 14.8 | | rebuilds wasmtime/cranelift in debug a second time |
| script tests (12, serial) | 378.2 | | git-env-isolation 215.4, clean-targets 98.8, wait-pr 19.1, gate-slots 11.8, others < 10 each |
| e2e, replayed (31 tests) | 257.2 | 244.2 | |
| cargo-deny ×3 | 2.7 | | |
| gitleaks full history | 0.8 | | not worth touching |
| release build | 65.0 | | |
| **total `gate full`** | **1386 (23.1 min)** | | gate-pr comments: #104 13 min (warm shared target), #108 21, #111 22 |

`gate test` warm (the pre-push run) is therefore about 14 min: nextest 438 + script tests 378 +
doctests + a few seconds of clippy. A merge is about 14 + 23 = 37 min, plus slot waits.

Where the time goes:
- **nextest wall = one serial chain.** The `function-build` group (`max-threads = 1`) holds
  arc-build `implement` (197 s cold), `driver` (183), `root` (84) and arc-host `tests::function`
  (91): 555 s of the 567 s wall. Slowest tests: arc-build `store::tests` 20-34 s each (not in the
  group), `driver::tests` 17-27 s, arc-host `tests::dispatch::footprint_*` 17 s.
- **The Wasm compiler runs unoptimised.** Most of those seconds are Cranelift compiling guest
  components at opt-level 0 (the dev/test profile has no `opt-level` for dependencies; wasmtime's
  `parallel-compilation` is off). Experiment: `opt-level = 2` for cranelift-codegen,
  cranelift-{bforest,entity,frontend,control,bitset}, regalloc2, wasmtime, wasmtime-environ,
  wasmtime-internal-{cranelift,core}, wasmparser, gimli, object: one-off rebuild 29 s; warm nextest
  438 → 151 s (sum of test times 1097 → 382 s), warm e2e 244 → 208 s; all 1171 + 31 tests pass.
  Cold, in a second fresh worktree with that profile: test build 28.7 → 44.9 s, nextest 567 →
  257 s (now led by arc-build `store::tests` at ~22 s each: memo-miss builds, item 4 below),
  e2e 257 → 227 s.
  With that, also taking arc-build `implement`/`driver`/`root` out of `function-build` (memo locks
  keep them correct): warm nextest 151 → 125 s.
- **e2e repeats the same builds.** arc-host `e2e_gsm8k`: 7 tests × ~24.5 s, each process builds
  the same 3 gsm8k guest sources from scratch (production `BuildOptions`, per-source target dirs,
  no memo), one after another (function-build group): ~171 s of the 257 s.
- **arc-build test builds skip their warm target.** `build_config()` in
  `crates/arc-build/src/implement/tests.rs` says it shares a warm target, but since M4/08 made
  `target_per_source = true` the default it no longer sets it, so every memo miss compiles serde,
  serde_json and wit-bindgen from scratch.
- **Script tests are serial, and git-env-isolation reruns all of them** (with GIT_DIR and cargo
  target variables pointed at sentinels, the A14 guard). Run in parallel (all but
  git-env-isolation, 12-way), they passed with a wall time of 91 s (clean-targets is the long pole)
  against 163 s serial.
- **Leaks.** 4 stub `cargo nextest` loops from `gate-slots.test.sh` were alive 10-15 h later,
  spinning on a deleted `$TMPDIR/tmp.*`. Every test's cleanup kills only its direct child pids
  and then deletes the dir; the stubs are grandchildren and wait for a release file in that dir.
  `clean-targets.test.sh`'s cleanup never releases the `sleepy` build script, and kills cargo
  with `-9`, orphaning it on any failure path. (No new leak in the lead's run.)
- **wasmtime is code-generated 3 times per gate** (test profile, the featureless arc-host
  doctest, release) and checked twice (clippy, Linux cross-check). The featureless doctest differs
  because `-p arc-host` without features resolves different features of shared dependencies
  (hashbrown, indexmap, serde_json, ...), not because of wasmtime's own features.
  `cargo test --workspace --doc --features arc-embed/onnx` resolves the `--all-features` graph
  minus `arc-host/test-support` and ran in 5 s warm, 6 s cold, without a rebuild, but a `--workspace`
  doctest is the variant tooling/02 tried and reverted (item 6), so the extra build stays.

## Ranked improvements
Savings are estimates from the measurements above, for a cold merge gate unless stated.

| # | Change | Saves | Risk | Coverage cost |
|---|---|---|---|---|
| 1 | Optimise the Wasm compiler stack in the dev/test profile (B2) | measured: nextest −287 s warm / −310 s cold, e2e −30 to −36 s; costs +16 s compile when cold | low: dependency code only; workspace crates keep opt-level 0 and debug assertions | none |
| 2 | Script tests concurrently in a bounded pool, the A14 reruns included (B6) | ~250-280 s (378 → ~100-130) | medium: timing assertions in the script tests under load | none (A14 still reruns every test) |
| 3 | Build each gsm8k fixture source once per run in `e2e_gsm8k` (B3) | ~120-150 s | low | none if the real build path and options stay |
| 4 | arc-build test builds stop compiling their dependencies from scratch on every memo miss (B3) | cold: unmeasured (store tests ~22 s each cold after #1, mostly such builds); warm: none | medium: a shared warm target brings back the D35 target-lock queue for tests that now build in parallel (watchdog) | none if the per-source default stays covered |
| 5 | Narrow the serial `function-build` group to what needs it (B4) | measured warm 26 s after #1; cold unknown | medium: lock waits counted in the watchdog when cold | none |
| 6 | D26 check without a second wasmtime build | ~15 s cold, ~0 warm | **drops the guard**: tried and reverted in tooling/02 (B8; `scripts/tests/gate-doc-features.test.sh`): any `--workspace` doctest unifies features, so a member that enables `arc-host/test-support` makes the `compile_fail` doctest vanish while the gate stays green | **not in this slice** (too little gain) |
| 7 | Kill each script test's process group; stubs end on their own (B7) | no time; stops CPU burn and confusing `ps` | low | none |
| 8 | Per-phase timings in every gate run and in the gate-pr comment (B1) | none directly; keeps the numbers visible | none | none |
| - | Duplicate pre-push `test` + merge `full` on the same tree | ~5 min per merge after this slice | **changes guarantees** | open decision O1 |
| - | Shared dependency cache (sccache / prebuilt deps target) for cold merge gates | ~1-2 min per merge after this slice (cold compile is ~3 min of the gate) | **re-opens cross-PR contamination** | open decision O2 |
| - | Narrow git-env-isolation to a static check + one representative | CPU only once #2 runs it in parallel | changes A14's guarantee | open decision O3 |
| - | Not worth it now: lld/mold (macOS `ld` is not on the critical path), `split-debuginfo` (macOS dev default already unpacked; debug is line-tables only), codegen-units, gitleaks/cargo-deny (3.5 s together), nextest thread re-tuning (revisit after #1-#5), wasmtime `parallel-compilation` (adds rayon to the runtime; measure after #1 if needed), reusing compiled modules in `tests::dispatch` (31 s of test time left after #1) | | | |

Expected after #1-#5, #7, #8: cold `gate full` about 9-10 min (clippy ×3 ~70 s, test build ~60 s, nextest
~180 s, doctests ~20 s, script tests ~120 s, e2e ~80-110 s, release ~65 s, rest ~10 s); warm `gate test`
about 5 min. A merge about 15 min instead of 37.

## Acceptance criteria
Scripts run on macOS bash 3.2 and Linux bash 5 (as slices 01/02). The set of tests, doctests,
script tests (in both their normal and A14 modes) and checks that `gate test` and `gate full` run
stays the same; nothing is skipped, ignored or moved to `live`. The PR shows this: the
`cargo nextest list` test ids (e2e and non-e2e), the doctest commands, and the script-test cases
(path and mode, normal or A14) before and after are identical.

The owner's O1 (d) (`merge-pr --update`, criteria D1-D9) is the one deliberate change to when
`gate test` runs; it is covered by D7.

**Speed** (measured by the implementer on this Mac with `GATE_SLOTS=2`, the default caps, and the
load average recorded; before/after per phase in the PR, from B1's output; the median of at least
three runs each, none of them with a load average above 12 at start. The targets are estimates from
the measurements above: if one is missed with every behaviour criterion met, the implementer
reports the numbers and the lead decides, rather than adding scope)
- [ ] A1. A cold `scripts/gate-pr <n> full` (fresh target, as `merge-pr` runs it after #111) takes
  at most 12 min (before: 23 min measured, 21-22 min in gate-pr comments).
- [ ] A2. `scripts/gate test` in a worktree that already passed it, after a one-line change to a
  test in `crates/arc-build`, takes at most 6 min (before: about 14 min).
- [ ] A3. The script-test phase takes at most 150 s (before 378 s), and the non-e2e nextest phase
  cold at most 240 s (before 567 s).

**Behaviour**
- [ ] B1. Every `scripts/gate` run prints how long each phase took, and at the end a summary of
  the phases by duration; `scripts/gate-pr`'s PR comment includes that summary. Failing runs
  print it too, up to the failed phase.
- [ ] B2. In the dev/test profile, the Wasm compiler stack that compiles guest components in tests
  (wasmtime and Cranelift with the crates they compile through) is built optimised; workspace crates
  keep opt-level 0 with debug assertions and overflow checks. The release profile is unchanged. A
  check in the gate (or a script test) fails when `Cargo.lock` contains a Cranelift/wasmtime
  compiler crate the optimised set does not cover, so a wasmtime bump cannot silently drop it. No
  test expectation changes because of the profile (the PR lists any test asserting on time, stack,
  fuel or CPU limits and shows it passing).
- [ ] B3. Guest builds that tests repeat are shared without changing what is built:
  - `e2e_gsm8k` builds each of its gsm8k sources at most once per gate run (one nextest
    invocation; tests run in separate processes, so the mechanism decides how a "run" is
    identified, e.g. like arc-host's per-run fixture marker), through the real
    build path with the production `BuildOptions`, and every test still gets its own executor,
    registry and caller. A shared result that is missing, partial or does not match its source is
    rebuilt or fails the test by name; it is never used.
  - arc-build's test build helper no longer compiles the guest dependencies from scratch on every
    memo miss, as its comment intends. Kept only if a cold `gate test` shows the non-e2e nextest
    phase shorter and no watchdog kill (the D35 target lock serialises builds into one target).
  - The production default of building each source in its own target stays covered by at least one
    test (named in the PR).
- [ ] B4. Optional, only if measured worth it after B2/B3: a test stays in a serial nextest group
  only if it needs it (named reason in `.config/nextest.toml`); every arc-build/arc-host test keeps
  a watchdog. Evidence: five cold `gate test` runs (fresh `target/`) with no watchdog kill, another
  gate holding the other slot during at least two of them, and the cold nextest phase shorter than
  without the change.
- [ ] B5. The featureless `cargo test -p arc-host --doc` (D26) stays as it is (item 6: dropping
  it was tried and reverted in tooling/02).
- [ ] B6. Script tests (`scripts/tests/*.test.sh`, `.claude/hooks/*.test.sh`, and the A14 reruns of
  git-env-isolation) run concurrently, at most a bounded number at once (derived from the slot's job
  cap, at least 1; CI gets a fixed default), long tests started first. A failing test makes the
  phase fail, naming the test and pointing to its output; the others' output is not printed. Each
  A14 rerun case (one per script test) is its own job in the same pool, not a nested pool. A
  killed gate (slot holder dead) starts no new script test. Each test still runs with the GIT_DIR
  family unset, and A14's guarantees (its two control cases, the sentinel checks, `scripts/test-
  gate-linux` included) are unchanged.
- [ ] B7. No process outlives its script test: each test runs in its own process group; when it
  ends (pass, fail, or the gate being interrupted) anything left in the group is stopped, and a test
  that left processes behind on a pass fails, naming them. Every stub or fixture that waits for a
  release file (gate-slots, gate-pr-lock, clean-targets `sleepy`, test-gate-linux, merge-pr-cleanup's
  cwd holder) also ends by itself when its test directory is gone or after a deadline, so a
  `kill -9` of the whole gate leaks nothing that runs forever: within that deadline (seconds, not
  minutes) no process of the test is left. Shown by a test with a deliberately leaky child.
- [ ] B8. The script tests' timing assertions hold under the parallel run: `gate test` passes
  five times in a row, at least two of them with another gate holding the other slot (A1-A3's and
  B4's runs count).
- [ ] B9. `docs/ORCHESTRATION.md` (the "about 10 min" figures, the B8-not-achieved note under
  Build folders) and the measurement comments in `.config/nextest.toml` state the new numbers.

**`merge-pr --update` (O1 (d), owner decision)**
"The previous head" is the PR head `merge-pr` was given; "the update commit" is the merge commit
`--update` creates.
- [ ] D1. `scripts/merge-pr --update <n> <full-sha>` checks that PR `<n>`'s head is `<full-sha>`
  (as today), then, in its own throwaway worktree (never the caller's checkout or index), merges the
  latest `origin/main` into that head. The update commit has exactly two parents, the previous head
  first and `origin/main` second, its tree is exactly git's conflict-free merge of the two, and its
  author and committer are the git user configured for the repository (never a test identity or
  one taken from the PR). If the head already contains `origin/main`, nothing is created or pushed
  and it continues as plain `merge-pr`.
- [ ] D2. It pushes the update commit to the PR's head branch as a fast-forward only (never a force
  push); if the branch moved meanwhile, the push is refused and nothing is merged. It then runs
  everything plain `merge-pr` does (docs-only classification, main-ancestry checks before and after,
  `gate-pr` with the cold `gate full`, or `docs`, on exactly the pushed head,
  `--match-head-commit` that head, post-merge cleanup), with the pushed head as the approved SHA.
- [ ] D3. A merge conflict aborts cleanly: nothing is committed or pushed, the throwaway worktree is
  removed, the exit status is non-zero and the message names the conflicting paths and says to
  merge `main` in by hand.
- [ ] D4. When `gate full` (or `docs`) fails on the pushed head, nothing is merged (exit 1, as
  today); the update commit stays on the PR branch.
- [ ] D5. When `origin/main` moves during the gate run, it does not merge that head (the existing
  "origin/main moved during the gate run" refusal is reported), merges the new `main` into the head
  it pushed, and repeats D1-D4, at most `MERGE_PR_UPDATE_TRIES` attempts in all (default 3, a
  malformed value exits 64); after the last it exits non-zero without merging. When the PR head
  moves for any other reason (someone else pushed), it stops at once with the existing
  head-moved message and merges nothing. Exit 75 (no free gate slot) still passes through
  unchanged and is not retried.
- [ ] D6. The pre-push hook skips `gate test` for a push (running `gate fast` instead, and saying
  so with the pushed SHA) only when all of these hold; otherwise it runs `gate test` as today:
  - the push comes from `merge-pr --update`'s own push of that commit (a one-shot authorisation
    that names the exact SHA and cannot be reused for another push or another SHA; how it is
    passed is the implementer's choice, but a variable left in a shell's environment, or a marker
    left on disk after the push, must not authorise a later push);
  - exactly one ref is pushed, and the pushed commit is the update commit described in D1: two
    parents, the first being the remote branch's head before the push, the second contained in
    `origin/main` as fetched, and a tree identical to the conflict-free merge of the two (so no
    extra change and no hand-resolved conflict rides along).
  It writes no pass stamp.
- [ ] D7. Nothing `gate test` checks is lost: an update push that skipped `gate test` is never
  merged without `gate full` passing on that exact head (D2, D4, D5).
- [ ] D8. `docs/ORCHESTRATION.md` says who uses it: the manager merges with
  `scripts/merge-pr --update <n> <full-sha>` (or plain `merge-pr` when the head already contains
  `main`); a lead's Finish step no longer has to merge `main` in only to bring the branch up to date
  (it still does to resolve conflicts, and after a D3 refusal), and the update commit does not
  require the handoff to be amended. The Gates table and Hooks list name the skip and its
  conditions; `scripts/merge-pr --help`/usage comment documents `--update`.
- [ ] D9. Tests (stub `gh`, a throwaway origin repo, stub gate), each mutation-confirmed:
  - the skip is refused on an ordinary push (no authorisation), on a push of a different SHA than
    the one authorised, on a reused authorisation, and when the update commit carries an extra
    change (tree differs from the clean merge) or has the wrong parents;
  - an authorised clean update push runs `gate fast` and not `gate test`;
  - no merge when `gate full` fails on the pushed head;
  - `main` moving during the gate leads to a new update commit and a second gate run, and the
    attempt limit ends it without merging;
  - a conflict aborts with nothing pushed and no worktree left;
  - a head moved by someone else stops without merging;
  - the update commit's author and committer are the configured git user.

## Bounds
- Script-test pool: bounded by the slot's job cap (B6), tested by a fake-test run that records the
  maximum concurrency.
- Stub wait loops: bounded by a deadline and by their directory's existence (B7), tested by the
  leaky-child test.
- `merge-pr --update` retries: bounded by `MERGE_PR_UPDATE_TRIES` (default 3, D5), tested by the
  main-keeps-moving case (D9).
- e2e shared fixtures: reads bounded by the existing build/component size caps, tested by the
  corrupted-record case (B3).

## Validation rules for model output
n/a

## Tests to add first
- `scripts/tests/gate-script-pool.test.sh` (or in an existing gate test): a failing fake script test
  fails the phase and names it; the pool never exceeds its bound; a leaky fake test is caught and
  leaves no process (`pgrep -g` empty at once after a normal end; within the stub deadline after
  `kill -9` of the gate); a dead slot holder starts no new test.
- Phase-timing output (B1): a fake gate run prints a duration for each phase and the summary,
  also on failure.
- `e2e_gsm8k` shared fixture: three builds in a fresh run however many tests run; a partial or
  mismatching record is rebuilt or fails by name (B3).
- The per-source build default (B3) and the compiler-crate coverage check (B2) shown in the PR,
  mutation-confirmed.
- git-env-isolation still catches its two control cases when run through the pool.
- `merge-pr --update` and the pre-push skip: the D9 cases, first.

## Platform-specific tests
- Process groups and the pool (B6, B7): macOS (no `setsid`) and Linux behave differently. Evidence:
  `scripts/gate-linux <head-sha> test` (Actions is down) with its result line in the PR.

## Owner decisions (2026-11-23, via the manager)
- **O1: a new option, (d).** `scripts/merge-pr --update` merges the latest `main` into the PR and
  gates and merges that exact head in one step; only its own update push skips the pre-push
  `gate test` (still running `gate fast`). Criteria D1-D9.
- **O2: (a)**, no shared dependency cache.
- **O3: keep** the full git-env-isolation rerun (B6 runs it in the pool).

The options as presented to the owner, for the record:

- **O1. The duplicate run.** The lead's final push (after merging `main` in) runs `gate test` in its
  worktree; `merge-pr` then runs a cold `gate full` on the same head. After this slice the first
  costs about 5 min. A pass-stamp hit already skips it when the tested tree is pushed unchanged.
  Options:
  (a) keep both (lead's recommendation: early feedback on the branch, and the clean run is the
  verdict; ~5 min);
  (b) an explicit approval-push mode that runs only `gate fast` on a stamp miss and says that tests
  are deferred to `merge-pr`, writing no stamp (saves ~5 min per merge; a failure is found ~10 min
  later at merge instead of at push; needs a rule or setting so implementers cannot use it);
  (c) `merge-pr` skips the `test` phases when a matching pass stamp or gate comment exists (not
  recommended: the stamp is a local file its writer controls and covers neither ignored inputs nor
  build provenance; the clean checkout is what catches uncommitted helpers, stale incremental state
  and environment leaks; Codex's draft rejects it too).
- **O2. A shared dependency cache for cold merge gates.** (a) none (recommended now: after this
  slice cold compiling is ~3 min of a ~10 min gate, so the most it can save is ~1-2 min);
  (b) sccache on local disk for registry crates: content-hashed, so not the mtime staleness behind
  the #104 findings, but it is a cache every session writes, so a poisoned object, proc macro or
  build-script output from one PR's build could reach another's merge gate, and sccache does not
  cache proc macros, build-script runs or links; new tool;
  (c) a read-only prebuilt registry-dependency target keyed by `Cargo.lock`, toolchain, profile and
  features, cloned (APFS `cp -c`) into each fresh target: no write path from a PR if a separate
  trusted job builds it, but that job and its key are new machinery to trust. Both (b) and (c)
  partly undo the owner's 2026-11-23 "cold" decision.
- **O3. Narrowing git-env-isolation** to a static check (every script test that runs git unsets the
  GIT_DIR family and the cargo target variables before its first git call) plus one representative
  dynamic rerun. Once B6 runs the reruns in parallel this saves CPU, not much wall time, and weakens
  A14 from "proved for every test" to "checked by pattern". Lead's recommendation: keep the full
  rerun.
## Out of scope
- Linker changes, sccache, wasmtime `parallel-compilation`, nextest thread re-tuning, reusing
  compiled modules in `tests::dispatch`, the slow `source_gate` nesting test (10 s, a binary search
  would do): candidates for a later slice if A1-A3 are missed.
- `merge-pr`'s cold default itself (PR #111).
- The D26 check (item 6, B5): unchanged.

## Alternatives considered
Not a one-way-door slice, but the duplicate-run and cache questions touch what the merge gate
guarantees, so the lead asked Codex for an independent draft from the brief
`docs/slices/tooling/03-gate-speed-brief.md` at `9e8d14f44e8c93b9de5dc0a0f877772de2c0b138`
(`gpt-6.2-astra`, report in the lead's Codex cache). It agrees on the ranking (Cranelift opt-level
first, then the script pool with A14 included and leaks fixed first, then one build per gsm8k
source per run) and on keeping one complete cold `gate full` as the merge condition. Folded in: the
script pool bounded by the job cap and long tests started first; A14's reruns go through the same
pool rather than a nested one; stubs that end on their own after a `kill -9`; shared e2e fixtures
validated before use; before/after counts of test ids and script cases. Its rejected alternatives
match O1 (c) and O2 (b, c). It notes that `merge-pr` at that commit still defaults to the shared
gate-pr target (fixed by PR #111, merging now). Not taken: its 12-minute end-to-end budget for push
plus merge (A1 and A2 are set per run instead, since slot waits make an end-to-end wall time
unguaranteeable).

## Spec review
D1-D9, the owner decisions and the security reviewer were added after the spec review, at the
owner's direction (manager, 2026-11-23); the code review round covers them.
`reviewer-spec` on `cb369a5dcf5e123b8177eaf99660f47d00157a76`:
https://github.com/ofeksp/reasoning-cache/pull/113#issuecomment-7097453699 (0 blocker, 4 major,
8 minor; the measurement table checked consistent). Changed: B5 no longer replaces the
featureless D26 doctest (M1: tooling/02 reverted exactly that; item 6 dropped); the unchanged-set
invariant now needs before/after test ids, doctest commands and script cases in the PR (M2); A14
reruns are jobs of the same pool and A3 is stated as an estimate with the lead deciding on a miss
(M3); B3's arc-build bullet is kept only if cold nextest improves without watchdog kills, its D35
lock risk named in item 4 (M4); B2 gains a compiler-crate coverage check and a no-expectation-change
rule (m1, m2); speed runs are a median of three below a load cap (m3); e2e estimate widened (m4);
B3 says what "per run" means (m5); B7's no-leftover check has a deadline (m6); B4 is optional with
five cold runs and B8 five runs (m7); size ~400 with a split point (m8).

# Slice 02c: compile watchdog (M5)

**Branch:** `m5/02c-compile-watchdog` **Depends on:** M5/02a (PR #150, for A10 in `arc-cli`).
Implementation starts after #150 merges.
**Classification:** code; paper semantics or money: no paper semantics; money only through the
live gate (this slice lifts 02a's A10 refusal); sandbox, generated code, network, secrets, money
or `unsafe`: **yes** (it bounds the host's native compile of generated components and opens live
builds)
**Reviewers:** security, rust, tests, spec, codex (round 1)
**Size:** about 200 production lines, excluding tests and docs: the watchdog and its wiring into
the native compile in `arc-host` (~150), `HostConfig` fields (~20), lifting A10 in `arc-cli`
(~20, mostly deletion).
Crates: `arc-host`, `arc-cli`. **`arc-build`: no edits planned.** Both callers of
`CacheModule::compile` (`arc-build/src/implement.rs:842` for candidates and probes,
`arc-build/src/store.rs:526` at load) reach it through `arc-host`, so the guard lives there. If an
`arc-build` edit turns out to be needed (likely files: `src/implement.rs`, `src/store.rs` and their
tests), the implementer stops, and the lead tells the manager before anyone touches them. M5/03b
(#152) is in `arc-build` now.

**One-way door:** no. This is a fail-closed limit added to an existing step. It changes no WIT,
on-disk format or trust boundary, and no "open" decision. Removing it is reversible.

**Decision:** D60 c, under D60 (M5/02). Manager decision 2026-11-24: D55 (e) option (2).

## Goal
Bound the host's in-process Cranelift compile of a component (`CacheModule::compile`), which
cannot be interrupted, with a wall deadline and a memory cap. Past either one, the process ends
(fail closed) instead of running unbounded. Then lift 02a's A10, so live builds run (container
compile from 02a, bounded native compile from this slice), still behind the user's `ARC_LIVE=1`,
the M2 guard and the D43 cap.

## Paper reference
n/a. The paper's caches are Python. Compiling Wasm components is this project's choice (D5,
D55 e).

## Acceptance criteria
- [ ] A1. Every native compile of a component in the process, generated or stored, through
  `CacheModule::compile`, runs under a watchdog. Validation and the D55 (e) prechecks still run
  first and are unchanged.
- [ ] A2. **Deadline:** if one native compile runs longer than
  `HostConfig::max_compile_time`, the process ends (B1) at most one poll interval after the
  deadline.
- [ ] A3. **Memory:** while any compile runs, if the resident memory of **this process** (not
  its process group) grows by more than `HostConfig::max_compile_rss_growth` over its value when
  the first of the currently running compiles started, the process ends (B1) at most one poll
  interval after the measurement that shows it. Overlapping compiles share one baseline and one
  cap, so the bound does not multiply with the number of compiles. It is measured on growth, not
  total RSS, because the process may already hold the embedder's weights. Growth from other work
  during a compile counts too (conservative, fail closed). Three consecutive failed measurements
  (amended after review round 1: a single transient failure, e.g. a failed `ps` spawn, no longer
  kills a healthy build; deadlines stay enforced throughout, and D60 c states the unmetered
  window), or a watchdog that cannot start, end the process or refuse the compile with an error:
  never an unwatched compile.
- [ ] A4. A compile that finishes within both limits returns exactly what it returns today. The
  watchdog adds no error variant on the success path, and it stops when the compile returns or
  fails, so it cannot fire afterwards.
- [ ] A5. Concurrent compiles in one process are each watched with their own deadline and share
  A3's memory cap.
- [ ] A8. **Overshoot:** D60 c states the effective ceilings (deadline plus one interval; cap
  plus one interval's allocation, with D40's ~2 GiB/200 ms figure), and the interval has a
  tested floor and ceiling.
- [ ] A6. Defaults are recorded in D60 c with a measurement: the slowest and largest compile
  you can produce within the 4 MiB generated and 16 MiB stored caps (D55 e numbers as the
  starting point). The deadline must leave room for the 16 MiB stored-component rows of D55 (e),
  or D60 c states that a stored component that slow is refused and why. A zero value is refused
  by `HostConfig` validation (`InvalidConfig`), and `None` is not offered: the limits are
  mandatory.
- [ ] A7. **Lift A10, only if 02b has already merged** (manager decision 2026-11-24, option 2:
  whichever of 02b and 02c merges last lifts it and carries this criterion; if 02b has not merged,
  A7 moves to 02b's spec and 02c leaves A10 in place). a live `arc build` that passes every 02a container check is no longer
  refused for D55 (e). The A10 message and its test are removed, and a test shows a live build
  with a working fake container environment reaching the client. No other refusal from 02a
  changes.

**B. Ending the process.**
- [ ] B1. "Ends the process" means: a best-effort line on stderr naming which limit, its value
  and the measurement (elapsed time or RSS growth), with no component bytes and no paths. The
  process then ends **within a bounded time even if stderr blocks** (a full pipe, a held stderr
  lock), and runs no destructors, `atexit` handlers or other cleanup while the compile threads
  still run. The exit status is fixed and documented, and differs from 1 (refusals), 130
  (interrupt) and 101 (panic). If the mechanism is an abort, that is the signal's status, and
  `arc build --help` names it.
- [ ] B3. **State left behind**, verified by the implementer and recorded in D60 c:
  - File locks are released by the kernel.
  - Live-build containers end through 02a's C3 (the client's stdin closes), not through C4.
  - A replayed host build's cargo process group ends under its own timeout and `RLIMIT_CPU`.
  - The M2 ledger: say whether a paid request that was answered but not yet recorded can be
    under-counted after an abrupt exit. If it can, say whether that is pre-existing (as after
    `kill -9`) and give the bound.
  - The store: an interrupted save is in the state after a second Ctrl-C (D46).
- [ ] B2. The termination path is reached only through a crate-private seam, so tests inject a
  recording terminator and a fake clock and RSS source (no unit test and no other test binary is
  ended by it), plus one real test in a child process.

**E. Records.**
- [ ] E1. D60 c in `docs/ARCHITECTURE.md`. D55 (e)'s "compile deadline / memory cap: not
  in-process" paragraph is marked resolved by D60 c for the native compile. The 02a spec's
  Escalated item is marked decided. D60 records the A10 decision (option 2: whichever of 02b and
  02c merges last lifts it).

## Bounds
- The watchdog's own cost is one RSS measurement per poll interval. The macOS `ps` costs ~12 ms
  (D40); the interval is a `HostConfig` field with a tested floor.
- Overshoot between polls is bounded by allocation in one interval; D40 measured ~2 GiB within
  200 ms for rustc, so D60 c states the effective ceiling.
- Excluded: memory the compile maps but does not touch (not resident), which is bounded by
  `RLIMIT_AS` on Linux hosts only. On macOS it is bounded by nothing extra; D60 c records it.

## Validation rules for model output
n/a. The component bytes are already validated by D55 (e) before the watched compile.

## Tests to add first
Mutation-confirmed.
- `arc-host` watchdog tests with a fake clock, a fake RSS source and a recording terminator:
  - The deadline fires at the deadline and not before (A2).
  - Growth over the cap fires; growth under it does not; the baseline is taken at compile start
    (A3).
  - A failed measurement fires (A3).
  - The watchdog stops after the compile returns, on success and on error (A4).
  - Two concurrent compiles each get their own deadline (A5).
  - A zero limit and a zero interval are refused (A6).
  - The message text and the exit status (B1).
- A child-process test: run a real compile under limits it is certain to exceed whatever the
  machine's speed (e.g. a deadline far below the time of one poll on a component that takes at
  least several polls, or a growth cap of a few KiB), and assert the documented exit status and
  stderr line (A2, A3, B1). Also run one with stderr closed or a full pipe, to show the process
  still ends (B1).
- `arc-cli`: A7 (A10 gone; a live build with a working fake container environment reaches the
  client), the exit status in `--help` (B1).

## Platform-specific tests
- RSS measurement differs (Linux `/proc/self`, macOS `ps`). The child-process test runs on both.
  Linux evidence: ci.yml at approval (Actions is back) and/or `scripts/gate-linux`.

## Out of scope
- An interruptible or out-of-process compile (D55 e options 3 and 4).
- Changing the D55 (e) caps.
- 02b's staging and cancellation.

## Decided by the manager
- A7: option 2 (2026-11-24). D60 records it (02a's `docs/ARCHITECTURE.md` row, amended when this
  slice lands).

## Alternatives considered
n/a (not a one-way door). Options (1), (3) and (4) of the 02a escalation were rejected by the
manager on 2026-11-24 (`docs/slices/M5/02-container.md`, Escalated).

## Spec review
`reviewer-spec` on `1b88c5dee3a7b25cfe72ca69955751523e093044`: 0 blockers, 4 majors, 6 minors
(https://github.com/ofeksp/reasoning-cache/pull/155#issuecomment-7141915889). Changes:
- M1: A7 is escalated.
- M2: B1 now requires a bounded end with no cleanup while the compile runs.
- M3: A3 measures this process, not the group, with a shared baseline and cap.
- M4: B3 lists the state left behind.
- Minors: test binaries are never ended (B2); a watchdog that cannot start fails closed (A3);
  overshoot is a criterion (A8); the child-process test is speed-independent; E1 covers the
  records.

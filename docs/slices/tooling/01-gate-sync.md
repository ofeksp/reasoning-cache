# Slice 01: gate synchronization (tooling)

**Branch:** `tooling/01-gate-sync` **Depends on:** none (reuses PR #100's `scripts/tests/`
harness once #100 is on `main`)
**Classification:** tooling (scripts + docs, no crate code); paper semantics or money: no;
sandbox, generated code, network, secrets, money or `unsafe`: no
**Reviewers:** tests, rust (script quality), codex (`scripts/codex-review pr <n> --comment`)
**Size:** about 250 lines of bash, excluding tests and docs

## Goal
Concurrent gates on one machine must not test each other's binaries or overload it. Owner
request, 2026-11-22. Evidence (gate-pr logs in `$TMPDIR/gate-pr-*.log`):
- Two `merge-pr` runs shared `GATE_PR_TARGET_DIR` (`scripts/merge-pr:48`); in
  `gate-pr-88.GVpJFM.log` vs `gate-pr-88.5Rbg2b.log` one run executed the other's test binary.
  A gate can pass a SHA it never tested.
- Concurrent gates at full parallelism on 12 cores: 180 s watchdog timeouts (`gate-pr-91`,
  `gate-pr-95` ×3), the `do_guest_time_is_shared` timing flake (`gate-pr-81`), the nextest phase
  going from 350 s to 700 s.
- ENOSPC in a cold release build (`gate-pr-86.bLl2rq.log`).

## Paper reference
n/a

## Acceptance criteria
Scripts run on macOS bash 3.2 (no associative arrays, no `flock`/`timeout` binaries; perl and
`/usr/bin/lockf` exist) and Linux bash 5. A lock whose holders are all dead is free at once:
no stale-lock file to remove, no cleanup step. (`scripts/gate-linux:156-196` has a working
precedent.) Numeric env vars (`GATE_SLOTS` 1..64, `GATE_SLOT_WAIT` and `GATE_MIN_FREE_GB`
non-negative integers) reject anything else with exit 64. With `CI` set none of A4-A11 applies
(CI runners are single-tenant and minutes are scarce).

**Shared gate-pr target**
- [ ] A1. When `GATE_PR_TARGET_DIR` is set, `scripts/gate-pr` holds an exclusive lock on that
  target from before the build until the gate finishes; a second run on the same target waits and
  prints who holds it (PR number, pid, start time) when it starts waiting and every 30 s. Runs
  without `GATE_PR_TARGET_DIR` (fresh target) take no target lock.
  The hold ends when the gate ends; the PR comment and the existing "head moved" re-check run
  after it, so a long wait that outlives the fetched head is still reported.
- [ ] A2. The target lock is free once the `gate-pr` holding it and every process its gate
  started are gone (`kill -9` included). Unlike slots (A7), a leftover build or test process
  keeps it: it is still writing the shared target, and letting the next run in is exactly the
  Goal's bug. A waiter shows the holder's record and whether that pid is still alive, so a wedged
  lock is diagnosable.
- [ ] A3. `gate-pr` runs write no pass stamp (a throwaway worktree has no use for one, and the
  stamp would land in the shared target).

**Machine-wide gate slots**
- [ ] A4. `scripts/gate test|full|live` holds one of N slots (default 2, `GATE_SLOTS`) for the
  whole run; lock files live under `${XDG_CACHE_HOME:-$HOME/.cache}/reasoning-cache/gate-slots/`.
  `fast`, `docs` and `--stamp-key` never take or wait for a slot (`fast` is short and stays
  uncapped). A gate started inside a gate that holds a slot in the same slot directory neither
  takes a second slot nor waits (no self-deadlock at `GATE_SLOTS=1`); one with a different slot
  directory (a test with its own `HOME`) behaves normally.
- [ ] A5. A gate that finds every slot busy waits for any slot, printing the live holders (pid,
  worktree, level, start time) when it starts waiting and every 30 s. A holder is listed only if
  its slot is held and its recorded pid is alive (pid reuse is accepted as a rare false entry); a
  slot that is held but not yet recorded shows as "starting". Waiters are not served in order
  (polling); with two slots and gates of ~10 min, starvation is accepted. The poll and report
  intervals are overridable for tests.
- [ ] A6. `GATE_SLOT_WAIT=<s>` bounds the wait; when it runs out the gate exits non-zero with a
  message that says the gate is busy, lists the holders, and says to rerun. `GATE_SLOT_WAIT=0`
  fails at once when no slot is free. Unset means wait without limit. A malformed value is a
  usage error (exit 64).
- [ ] A7. A slot is freed as soon as its holder dies (`kill -9` included): a waiter gets it within
  about 2 s (at the default poll interval). Processes the gate started that outlive it (an
  orphaned cargo or test binary) do not keep the slot: a dead gate must never wedge the queue,
  and a short overload is the lesser harm.
- [ ] A8. While holding a slot, the gate caps cargo build jobs, nextest test threads and doctest
  threads at `max(1, ncpu / GATE_SLOTS)` (ncpu of the machine the gate runs on: the guest inside
  `gate-linux`), unless the caller already set the corresponding variable. Children (tests that
  build guests) inherit the cap.
- [ ] A9. Lock order is fixed: target lock (A1) before slot (A4); nothing that holds a slot waits
  for a target lock. Document this in the scripts. Known gap, documented: a hand-run gate with
  `CARGO_TARGET_DIR` pointing at the shared target takes no target lock.

**Disk**
- [ ] A10. `scripts/gate test|full|live` refuses to build (non-zero; checked once the slot is
  held, before any cargo call) when the
  filesystem holding the cargo target dir (or its nearest existing parent) has less than
  `GATE_MIN_FREE_GB` free (default 30), with a message naming the free space, the path and what
  to delete (old worktree `target/` dirs, the gate-pr target). `fast`/`docs` don't check.

- [ ] A15. `scripts/gate-linux` passes a disk floor to the in-guest gate: `GATE_LINUX_MIN_FREE_GB`
  (default 5, validated like the others) becomes the guest's `GATE_MIN_FREE_GB`. Reason (found in
  implementation): the Lima guest disk is 38 GB with ~11 GB free and a warm 23 GB `target/`, so the
  host default of 30 refused every Linux gate; the guest target is never cold. Tested in
  `scripts/test-gate-linux` (the floor reaches the fake guest's gate; a malformed value exits 64).

**Hooks**
- [ ] A11. The implementer `SubagentStop` hook (`.claude/hooks/gate-hook.sh`, 600 s timeout in
  `.claude/settings.json`, which this slice must not edit) no longer runs the gate itself, so
  neither the queue nor a ~10 min gate can hit the timeout (a killed hook lets the agent stop
  unchecked). It passes at once when the working tree has a matching pass stamp (same rule as
  `scripts/pre-push-gate`, shared code rather than a copy); otherwise it blocks the stop with a
  message telling the agent to run `scripts/gate test` in the background (it queues), wait for it
  and stop again after it passes. The existing loop guard stays: a second stop after a block is
  let through (the pre-push hook and `merge-pr` are the backstop).
- [ ] A12. The pre-push hook queues like any `gate test` (unbounded unless `GATE_SLOT_WAIT` is
  set); its stamp skip still works.

**Test isolation**
- [ ] A14. Every new script test that runs git clears git's repository environment first
  (`unset $(git rev-parse --local-env-vars)`, as PR #100 does): under a git hook (pre-push in a
  linked worktree) git exports `GIT_DIR`, and a test that then creates or changes a throwaway
  repo would act on the real repository (it happened with `codex-review.test.sh` on 2026-11-22).
  Tested by running the test files with `GIT_DIR`/`GIT_WORK_TREE` pointing at a sentinel repo and
  checking the sentinel is untouched.

**Docs**
- [ ] A13. `docs/ORCHESTRATION.md`, Gates: the slot queue (N, env vars, where holders are
  listed), the gate-pr target lock, the disk floor, the hook behaviour, and that `gate test` takes
  about 10 minutes, so agents run it in the background and wait for its completion. The approval
  request proposes a `SubagentStop` timeout value for the owner to decide.

## Bounds
- Slot wait: unbounded by default; bounded by `GATE_SLOT_WAIT` (A6), tested by the
  `GATE_SLOT_WAIT=0` test. The hook never waits (A11).
- Target-lock wait (A1): unbounded (merge-pr runs in the background and the holder's gate ends);
  bounded by the holder's lifetime and its children's (A2), tested by the kill test.

## Validation rules for model output
n/a

## Tests to add first
Shell tests in `scripts/tests/*.test.sh` (run by `gate test` once PR #100 lands; until then run
by hand), each with a temporary `HOME`/`XDG_CACHE_HOME`, `GATE_SLOTS=1`, and stub `cargo`/
`cargo-nextest`/`gh` on `PATH` so no real build runs. Binding tests are mutation-confirmed
(a hand-made mutant per criterion, named in the PR).
- holder blocks waiter; the waiter's output names the holder's pid and worktree (A4, A5)
- `kill -9` of the holder: the waiter proceeds within about 2 s (A7)
- the holder's background child outlives it: the waiter still proceeds (A7)
- a dead holder's leftover record is not listed as a holder (A5)
- `GATE_SLOT_WAIT=0` with the slot busy: non-zero exit and the "busy, rerun" message (A6);
  a malformed value exits 64
- `gate fast` while the slot is busy finishes without waiting (A4); `CI=1 gate test` likewise
- the cap: a stub cargo records `CARGO_BUILD_JOBS`/`NEXTEST_TEST_THREADS`; preset values are kept (A8)
- two concurrent stub `gate-pr` runs on one `GATE_PR_TARGET_DIR` run one after the other (their
  start/end marks don't interleave) and the second prints the first as holder (A1); no stamp is
  written in the shared target (A3)
- target lock: `kill -9` of a stub `gate-pr` whose stub gate left a child running: the next run
  waits until that child exits, then proceeds; the waiter reports the dead holder pid (A2)
- free space below `GATE_MIN_FREE_GB` (e.g. set it absurdly high) refuses `gate test` before any
  cargo call; `gate fast` is not refused (A10)
- a nested gate under a held slot (same slot dir, `GATE_SLOTS=1`) runs without waiting (A4)
- malformed `GATE_SLOTS`/`GATE_SLOT_WAIT`/`GATE_MIN_FREE_GB` exit 64
- hook: matching stamp passes without calling cargo; no stamp blocks (exit 2) with the
  background-run message and calls no cargo; `stop_hook_active` lets it through (A11)

**gate-linux:** the in-guest gate takes a slot in the guest's own `~/.cache` (native disk, not
virtiofs) while holding gate-linux's lock; it is normally alone there, so it does not wait.

## Platform-specific tests
- The script tests above: macOS (local) and Linux bash 5, evidence: `scripts/gate-linux
  <head-sha> test` result line in the PR (it runs them once #100's harness is in `gate test`;
  otherwise the PR shows them run by hand in the Lima VM).

## Out of scope
- Editing `.claude/settings.json` (owner's call; proposed in the approval request).
- Target size and cleanup (slice 02).
- Nextest test groups for PR #95's `store::tests` (another slice's PR).

## Spec review
reviewer-spec (in-conversation, before the PR existed): 3 majors, 5 minors, all applied. Hook
no longer runs the gate (timeout), loop guard stated; mechanism removed from the preamble;
per-lock orphan rule with rationale (A2 vs A7); CI exempt from everything; nested gates and
`--stamp-key`; A3 as behaviour; doctest threads and ncpu source; listing = held + alive,
fairness, test intervals; gate-linux interaction; A1 hold span.

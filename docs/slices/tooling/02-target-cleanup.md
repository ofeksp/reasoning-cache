# Slice 02: build-folder size and cleanup (tooling)

**Branch:** `tooling/02-target-cleanup` **Depends on:** tooling/01 (gate slots and the gate-pr
target lock define "in use")
**Classification:** tooling (scripts, docs, root `Cargo.toml` profile settings; no crate code);
paper semantics or money: no; sandbox, generated code, network, secrets, money or `unsafe`: no
**Reviewers:** tests, rust (script quality), codex (`scripts/codex-review pr <n> --comment`)
**Size:** about 450 lines of bash, excluding tests and docs

## Goal
Keep the disk from filling with cargo build folders, and make each one smaller. Owner request
and agreed design, 2026-11-22. Measured that day:
- each worktree's `target/` is 5.7-8.4 GB, mostly host artifacts under `target/debug/build`;
  wasmtime/cranelift are compiled 2-3 times per worktree (inferred cause: different feature sets
  in `scripts/gate`, `--all-features` against the no-features `arc-host` doctest kept for D26);
  `debug/incremental` 0.8-1.5 GB; guest wasm only ~0.4 GB (not worth sharing);
- `~/.cache/reasoning-cache/gate-pr-target` is 12 GB and never trimmed;
- `scripts/review-copy` copies keep their own target dirs in `$TMPDIR` forever;
- 65 worktrees under `.claude/worktrees` (24 GB).
- `$TMPDIR` holds 70 GB of `scripts/review-copy` copies (62 `review-*` dirs, 2-3.5 GB each, mostly
  of merged PRs) (manager, 2026-11-23).
- A `scripts/gate-linux` run whose host side died left the in-VM gate holding
  `~/.cache/gate-linux.lock` for 3 h 47 min (nextest hung) (manager, 2026-11-23).

## Paper reference
n/a

## Acceptance criteria
Scripts run on macOS bash 3.2 and Linux bash 5 (as slice 01). Deleting means removing a
`target/` directory or a throwaway copy; **no worktree, branch or uncommitted file is ever
deleted**.

**"In use"** (used by every deleting criterion below): a directory (a worktree's target, a review
copy, a gate-pr dir, the gate-pr target) is in use when any of these holds, comparing physical
paths (`/var` vs `/private/var`):
- a cargo build holds a build lock anywhere in it (every profile and target triple);
- a gate slot (slice 01) is held (the lock, not only a record) by a live pid whose record names
  that worktree;
- it is the gate-pr target and its lock is held, or it is a gate-pr dir whose gate-pr is alive;
- some process's current directory is inside it or inside its worktree (catches hand-run
  `cargo test`, long silent tests, debuggers);
- anything in it was written in the last `CLEAN_RECENT_MIN` minutes (default 15).
An in-use directory is skipped with a line saying why. A cargo build that starts while a target
is being deleted waits for the deletion to finish instead of building into a half-deleted dir.

**Facts fail closed.** Deletion decisions rest on a fresh `fetch --prune` of `origin` and on `gh`
answers. If the fetch fails, `origin/main` is missing, or a `gh` call fails, the deletions that
depend on that fact are skipped with a warning and the run exits non-zero; nothing is guessed.

**Path safety.** Only an existing real directory (not a symlink) is deleted: a `target` directly
under a worktree path from the repository's worktree list, a review copy or gate-pr dir directly
under `$TMPDIR` owned by the user, or the gate-pr target. Empty paths, `/`, `$HOME` and anything
else are refused. A worktree whose `target` is a symlink or that sets a different target dir is
skipped.

**After a merge**
- [ ] B1. After a successful merge of a same-repository PR, `scripts/merge-pr` deletes the
  `target/` of every local worktree that has the PR's head branch checked out at the merged head
  SHA (the worktree running merge-pr included), and that PR's review copies
  (`$TMPDIR/review-*-<n>`), skipping anything in use. A failure here is reported and does not
  change merge-pr's exit status (the merge already happened). Nothing is deleted when the gate
  or the merge fails.

**`scripts/clean-targets`**
- [ ] B2. Deletes the `target/` of worktrees of this repository whose branch is **merged** (`gh`
  reports a merged PR whose head is that branch at exactly its current tip) or **gone** (it has an
  upstream on `origin` that the pruned fetch shows deleted), and of worktrees **idle** for
  `--days N` (default 7: no file in the worktree or its target written and no commit in that
  time). Never one in use, never the main checkout's. A new branch that was never pushed and has
  no PR is neither merged nor gone.
- [ ] B3. Deletes whole review copies (`$TMPDIR/review-*-<n>`, which also hold reviewers' scratch
  files) whose PR is merged or closed or that are idle for `--days`, and leftover `gate-pr` dirs
  (and their `.log`) whose gate-pr is dead, deregistering removed git worktrees. `scripts/gate-pr`
  marks its dir as alive for its whole life (from creation, including while it waits for the
  target lock or a slot), so a waiting run is never cleaned.
- [ ] B4. When the gate-pr target is above a size cap (`--gate-pr-cap-gb`, default 20) it is
  emptied (the next gate-pr run builds cold), holding its lock for the whole deletion; when a
  gate-pr holds the lock it is skipped with a message. Below the cap it is left alone. The lock
  file survives and the next gate-pr run works.
- [ ] B5. Lists, and never deletes, stale worktrees (branch merged or gone, or no commit and no
  build for `--days`), each with its path, branch, last activity and whether it has uncommitted or
  unpushed changes, for the owner to decide.
- [ ] B6. `--dry-run` prints what would be deleted and deletes nothing. Every run ends with the
  space freed (or that would be freed). Unknown options and malformed numbers exit 64.
- [ ] B7. The manager runs it at each milestone-end checkpoint: `docs/ORCHESTRATION.md`,
  Milestone end step 4. It is never run while a slice task is running (documented); the in-use
  rule is the backstop.

- [ ] B3b. The existing copies are not deleted by this slice's work (no agent runs the cleanup on
  the real `$TMPDIR` while implementing or reviewing); `clean-targets --dry-run` output for them
  goes in the PR so the owner can decide.

**gate-linux leftovers**
- [ ] B14. An in-VM gate started by `scripts/gate-linux` does not outlive its run: it is stopped
  when the host side exits (killed or interrupted) and, independently, after
  `GATE_LINUX_TIMEOUT` seconds (default 5400; validated, exit 64 when malformed), so
  `~/.cache/gate-linux.lock` is released. A timeout is reported as a FAIL naming the limit.
  Tested in `scripts/test-gate-linux` with its fake VM: host side killed → fake guest gate gone and
  lock free; a gate past a short timeout → FAIL with the timeout message.

**Smaller targets**
- [ ] B8. A cold `scripts/gate test` compiles wasmtime and cranelift-codegen once each per kind
  of build (check for clippy, build for tests/doctests), counted as distinct units of those crates
  in `target/debug/.fingerprint` after the run, while D26 stays checked: some check in `gate test`
  fails if `arc-host` without features exports its test-support fakes (shown with a hand-made
  mutant). The duplicate compiles likely come from resolver-2 feature unification differing for
  `-p arc-host` without features; the mechanism is the implementer's. Manual evidence in the PR
  (counts before and after); if not achievable, the counts and why, D26 check unchanged.
- [ ] B9. Root `Cargo.toml`: `[profile.dev] debug = "line-tables-only"` and
  `[profile.dev.package."*"] debug = false` (`"*"` = dependencies only, not workspace members),
  provided `gate test` and `gate full` still pass; a failing test's backtrace
  (`RUST_BACKTRACE=1`) still shows file:line for workspace code (manual evidence in the PR).
- [ ] B10. `scripts/gate-pr` runs, and cargo runs inside a review copy made by
  `scripts/review-copy`, write no incremental compilation data, without changing any tracked file
  of the copy (a tracked cargo config, if one is ever added, keeps its settings). Tested by a
  stub-cargo check of the environment or config cargo would see.
- [ ] B11. (manual evidence) The PR reports `du -sh` of a cold `target/` after `scripts/gate test` before and after
  this slice, and of the gate-pr target after a `gate full`, with the commands used.

**Test isolation**
- [ ] B12. Every new script test that runs git clears git's repository environment first
  (`unset $(git rev-parse --local-env-vars)`), uses a temporary `HOME`/`TMPDIR` and throwaway
  repos, and never touches a real worktree or target.

**Open questions (report, don't decide)**
- [ ] B13. (`target/x86_64-unknown-linux-gnu` is now known to come from #101's Linux cross-clippy
  step in `gate fast`; confirm.) The PR answers, with evidence: what produces `target/x86_64-unknown-linux-gnu`
  (~0.5 GB), and the trade-off of keeping a persistent gate-pr target against cold gate-pr runs
  (time and disk, measured or estimated). The owner decides.

## Bounds
- Deletion scope: only `target/` dirs of worktrees of this repository, review copies and gate-pr
  leftovers under `$TMPDIR`, and the gate-pr target; tested by a test that plants a decoy
  directory outside these and checks it survives.

## Validation rules for model output
n/a

## Tests to add first
`scripts/tests/clean-targets.test.sh` (and merge-pr cleanup cases), temporary `HOME`/`TMPDIR`,
a throwaway origin and worktrees, stub `gh`; binding tests mutation-confirmed.
- merged-branch worktree (stub gh merged PR at its tip): target deleted; a merged PR whose head
  differs from the tip: kept; unmerged, recently built one kept (B2)
- branch whose upstream was deleted on origin: target deleted; a never-pushed new branch with no
  PR: kept; idle (`--days`, via set mtimes): deleted (B2)
- fail closed: origin removed, or stub gh failing: nothing deleted for that class, non-zero (facts)
- in use: a real `cargo build` of a one-crate offline fixture whose `build.rs` sleeps (proves the
  lock path against real cargo), a live slot lock naming the worktree, a stale slot record with a
  dead pid (not in use), a process with its cwd inside, a fresh file: each kept with its reason
- path safety: a symlinked `target` and a decoy dir are untouched (path safety)
- the main checkout's target is never deleted (B2)
- review copies: merged PR's deleted, open recent PR's kept (B3)
- a gate-pr dir whose run is waiting for the target lock is kept; a dead run's dir and log are
  removed and the worktree deregistered (B3)
- gate-pr target above the cap is trimmed; with its lock held it is skipped (B4)
- stale worktree with uncommitted changes is listed with that flag and still exists (B5)
- `--dry-run` deletes nothing; bad options exit 64 (B6)
- merge-pr: after a stub merge, the PR branch's worktree target and its review copies are gone,
  others stay; a cross-repository PR, or a worktree on that branch name at a different SHA, is
  untouched; a failed gate deletes nothing (B1)
- a decoy outside the scope survives every run (Bounds)
- sentinel `GIT_DIR` run leaves a sentinel repo untouched (B12)

## Platform-specific tests
- The script tests: macOS (local) and Linux bash 5, evidence: `scripts/gate-linux <head-sha>
  test` result line in the PR.

## Out of scope
- Deleting worktrees (only listed, B5). Sharing guest builds (measured not worth it).
- Deciding B13's questions (the PR gives evidence, the owner decides).

## Spec review
reviewer-spec (in-conversation, before the PR existed): 4 blockers, 5 majors, 5 minors, all
applied: merged/gone defined precisely (never-pushed branches safe), facts fail closed, in-use
adds held-slot+alive, process cwd and physical paths, gate-pr dirs marked alive from creation,
delete holding cargo's build locks, same-repo PRs at the merged SHA, trim = empty under lock,
B8 measurement defined and labelled manual, B13 vs out-of-scope, path safety, B9/B10 testable.

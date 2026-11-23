# Handoff: tooling / 02 build-folder size and cleanup (2026-11-23)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** tooling/02 (`scripts/clean-targets`, post-merge cleanup in `merge-pr`, smaller dev
targets, review copies and gate-pr runs without incremental data, gate-linux leftovers), PR #108
(merged with this handoff). Decisions: none.

## Next
1. The manager runs `scripts/clean-targets` at each milestone-end checkpoint
   (`docs/ORCHESTRATION.md`, Milestone end step 4), `--dry-run` first. The owner decides on the
   55 existing review copies of merged PRs (~62 GB, listed in the PR's dry-run) and on the stale
   worktrees it lists; nothing was deleted by this slice's work.
2. Owner questions (B13): keep a persistent gate-pr target (~18-22 GB, cold run ~21 min vs
   13-28 min warm) or run gate-pr cold? The implementer leans towards cold. And
   `target/x86_64-unknown-linux-gnu` is #101's Linux cross-clippy step in `gate fast` (confirmed).
3. Follow-ups:
   - B8 not achieved: wasmtime/cranelift still compile 3 times per cold target, because the
     featureless `cargo test -p arc-host --doc` (D26) was kept after review; removing it needs a
     crate `Cargo.toml` change (a D26 check that doesn't rebuild arc-host's deps).
   - gate-linux: a reparented process in its own process group can survive host death (the VM
     lock is still freed); host-death handling is shown with the fake VM only.
   - A PR head that tracks its own `.cargo/config.toml` keeps incremental builds in its review
     copy (warned).
   - Six clean-targets guards without a pinning test (reviewer-tests round 2 minors) and Codex
     minors 2-3 (stale-report depth, logs in the freed total).
   - From tooling/01: guest builds' `env_clear()` drops the job cap; PR #95's `store::tests` not
     in the `function-build` group.

## Gotchas
- Cleanup deletes only rebuildable caches and throwaway copies. "Merged" means a merged
  same-repo PR whose head SHA is the worktree's HEAD (any local branch name), since implementers
  push `HEAD:<slice-branch>`.
- Review copies are recognised by `.review-head` (a 40-hex SHA), no `.git` anywhere inside and
  not a registered worktree; gate-pr dirs by gate-pr's `.alive` marker. Copies made before this
  slice have `.review-head` too.
- Never run clean-targets on the real machine from a test or review; the tests use temp
  HOME/TMPDIR and throwaway repos.

## Resume
```sh
git fetch origin && git switch --detach origin/main
scripts/clean-targets --dry-run
for t in scripts/tests/*.test.sh; do "$t" >/dev/null && echo "ok $t"; done
```

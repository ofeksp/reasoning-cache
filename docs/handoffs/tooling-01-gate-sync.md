# Handoff: tooling / 01 gate synchronization (2026-11-23)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** tooling/01 (gate slots, gate-pr target lock, disk floor, stamp-only stop hook), PR #104
(merged with this handoff). Decisions: none.

## Next
1. `docs/slices/tooling/02-target-cleanup.md` (spec reviewed, on branch `tooling/02-target-cleanup`,
   commit afe4f5e): its "in use" rule builds on this slice's slot records (held lock + live pid),
   the gate-pr target lock (`<physical target>.lock`) and needs gate-pr to mark its dir alive from
   creation. Rebase that branch on main first. For its open question B13: `target/x86_64-unknown-linux-gnu`
   comes from #101's Linux cross-clippy step in `gate fast`.
2. Owner, not in the PR: the `SubagentStop` hook now returns in about a second (stamp check
   only), so its timeout can drop from the stopgap 1800 s to 60 s (`.claude/settings.json`).
3. Follow-ups for other slices:
   - Guest/function builds call `env_clear()` (`crates/arc-host/src/guest_build.rs:319`, allowlist
     line 34), so the gate's `CARGO_BUILD_JOBS` cap does not reach them; pass a job count through
     the build options (`--jobs`). Codex M3 (round 1) / M2 (round 2).
   - PR #95's `store::tests` build fixture functions but are not in the nextest
     `function-build` group, so they queue on D35's lock and time out under load.

## Gotchas
- Since #101, `scripts/gate-linux` runs `gate linux` (no slot, no disk floor), so A15's forwarded
  floor only matters if gate-linux is run with `test`/`full`.
- The hook command runs the main checkout's `.claude/hooks/gate-hook.sh`: the new hook behaviour
  starts when that checkout is updated after merge.
- Transition: `gate-pr` runs the PR head's own `scripts/gate`. A branch that doesn't contain this
  slice yet takes no slot, has no cap or disk floor and still stamps the shared target; the target
  lock (main's `gate-pr`) still serialises it. `merge-pr` requires the latest main, so this ends
  once open branches merge main.
- The new script tests (`scripts/tests/gate-*.test.sh`, `git-env-isolation.test.sh`) run inside
  `gate test` only once PR #100's test loop is on main; until then run them by hand.
- Under a git hook, git exports `GIT_DIR`: every script test that runs git starts with
  `unset $(git rev-parse --local-env-vars)`; `git-env-isolation.test.sh` checks it.
- Implementers were cut off twice by the old 600 s stop hook running `gate test`; the
  1800 s stopgap and this slice's stamp-only hook fix that.

## Resume
```sh
git fetch origin && git switch --detach origin/main
for t in scripts/tests/*.test.sh; do "$t" >/dev/null && echo "ok $t"; done; scripts/test-gate-linux
```

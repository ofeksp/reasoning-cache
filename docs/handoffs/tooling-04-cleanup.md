# Handoff: tooling / 04 cleanup (2026-11-25)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** tooling/04 cleanup, PR #175 (merged with this handoff). Decisions: none (D66 unused).

## Next
1. **Install the new pre-push hook on this machine** (manager or user, once, after the merge, from
   the main checkout at the new `origin/main`): `scripts/install-hooks`. Until then the old prek
   hook stays installed: it checks only the first pushed ref (now with a warning), so the A2
   dodge stays open here. `scripts/bootstrap.sh` runs it on new machines.
2. **Crate adoption** (`docs/reviews/crate-assessment-2026-11.md`), one crate per change:
   tracing + tracing-subscriber first (before the first live B build; tries per function and the
   stop rule as counts in the build result, not parsed from logs), then proptest (dev,
   `std` only). Later with a trigger: sysinfo (next arc-host slice, macOS-only), insta (prompt
   tuning), cargo-fuzz (needs an NCSA licence exception in `deny.toml`, which is the owner's call,
   and nightly). schemars: don't (property order vs replay keys, unsupported schema keywords).
3. Deferrals (PR #175 triage comment 7162133291; the manager records them in PLAN Follow-ups):
   - **A5 script-test budget:** re-deferred: 190-244 s against 150 s, bound by total work; about
     half of it is `git-env-isolation.test.sh` rerunning every script test. Options: run the
     isolation rerun only on tests that start git, or give it its own lighter mode. Next tooling
     slice.
   - **prek checks only the first ref while installed** (security M1): until `scripts/install-hooks`
     runs on a machine (item 1), the transition path checks the first pushed ref only, with a
     warning; `merge-pr`'s `gate full` is the backstop. Closed by running item 1.
   - **`audit.yml` cargo-deny version:** it uses `cargo-deny-action`, which brings its own
     cargo-deny, not the `ci.yml` pin A7 checks against. Next tooling slice.
   Also proposed:
   - `clean-targets` doesn't list finished (in `origin/main`) worktrees as stale candidates for
     removal; it only frees their `target/`.

## Gotchas
- prek reads `.pre-commit-config.yaml` from the pushed tree and consumes git's pre-push stdin, so
  no prek-hosted hook can see every ref. Refusing under prek would have blocked every push on the
  machine until `install-hooks` ran, so the transition path warns instead.
- The installed hook is shared by all worktrees (common git dir) and runs the checked-out
  worktree's `scripts/pre-push-gate`; a worktree older than #175 is refused by the native hook
  with a message (merge `main` in).
- `scripts/next-decision` counts a D-number on any changed line, so a reworded line mentioning an
  old decision (here `D63 h` in the Gates table) looks like a new decision.

## Resume
```sh
git fetch origin && git switch --detach origin/main
bash scripts/tests/pre-push-hook.test.sh && bash scripts/tests/clean-targets.test.sh
```

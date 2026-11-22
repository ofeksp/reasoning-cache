# Handoff: M4 / 07b builder residuals and load-robust timing tests (2026-11-22)

**Done:** 07b, PR #97 (merged with this handoff). Decisions: D52 (proposed; D45 b amended).
Slice 07 was split at spec time: 07b (this) and 07a (`docs/slices/M4/07a-pipeline-caps.md`,
spec reviewed, not started).

## Next
1. **07a** (pipeline caps, environment/source build-fault split, escaped transcript bound):
   start from `main` after this merges; append its parts to the D52 row. Also fold in two items
   from slice 13 (manager, 2026-11-22; details in `docs/handoffs/M4-13-host-import-budgets.md`):
   map `ExecError::EntryPayload` to `Stage::Run` feedback (today an oversized model-written
   `test_inputs` value ends the build as a host fault), and check whether any arc-build cost or
   stat assertion depends on embed stats now counting entry-payload keys.
2. **Slice 14**: the path-based accesses to the cache directory recorded in D52 (c) (arc-build
   `*at` calls through the checked handle, arc-host `build_component`'s by-path writes).

## Gotchas
- Cold `scripts/gate test` on this Mac takes 20–30 min under the usual parallel-session load
  (load average 40–100). Timing evidence must state the load.
- The test-only memo lock (`implement/tests.rs` `memo_build`) leaves `<sha>.lock` files in
  `target/arc-build-fn`; harmless.
- Timing tests that calibrate on wall clock pass mutants under heavy preemption; check a
  mutant under load, not only the real code (L1 needed a 1 s budget for this).
- In a worktree-isolated lead, shell commands that mention `git` in text (even in a PR body
  heredoc) are refused; build bodies with a script file.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build store::
cargo nextest run -p arc-host tests::dispatch::do_
```

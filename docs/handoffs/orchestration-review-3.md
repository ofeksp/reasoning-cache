# Orchestration review 3: in-flight checkpoint (2026-11-22)

Written before compacting the session that ran review 3. Rules and reasons: `docs/orchestration-review.md`
(review 3, incl. "Applied"). Delete this file once everything below is merged or decided.

## In flight
- **PR #100** (`claude/apply-orchestration-review-3`): applies review 3 (wait-pr, watch-leads,
  codex-review v3, rules, script tests). Codex round 1 posted 11 findings; 10 confirmed and sent to an
  implementer subagent (B1 refuse API-key Codex login; B2 no log tail on failure; B3
  `--ignore-gitleaks-allow`; B4 cache key over all inputs; B5 stub gitleaks where absent (Lima guest);
  B6 re-check head after marker + `review-copy` expected SHA; M1 deadline first; M2 cached path head
  check; M3 quota from last log lines; M4 `watch-leads --ack`). Dismissed: paper success-path test
  (would need a digest override). Next: check the fix push, then merge with `scripts/merge-pr`.
- **Lead subagent, slice A (urgent): gate synchronization.** Evidence from `$TMPDIR/gate-pr-*.log`:
  concurrent `merge-pr` runs share `GATE_PR_TARGET_DIR`, and in two PR #88 runs one executed the
  other's test binary, so a gate can pass an untested SHA. **Until A merges, don't run two
  `merge-pr` at once.** Also load timeouts (#91, #95), a timing flake (#81), one ENOSPC (#86).
  Design: lock on the shared gate-pr target; machine-wide gate semaphore (2 slots, kernel locks,
  thread caps); free-disk check; script tests.
- **Same lead, slice B: build-folder size and cleanup.** Targets are 5.7–8.4 GB per worktree, mostly
  host artifacts; guest wasm only ~0.4 GB (sharing guest builds rejected). Design: `merge-pr` deletes
  the merged branch's worktree targets and review copies; `scripts/clean-targets` at milestone end
  (trim `gate-pr-target`, list stale worktrees for the owner); one gate feature set where D26 allows;
  smaller dev debug info; `CARGO_INCREMENTAL=0` for throwaway copies; before/after `du`.

## Waiting on the owner
- `.claude/settings.json` implementer `SubagentStop` hook timeout (600 s) once gates queue: the lead
  proposes a value; settings are the owner's call.
- Keep a persistent `gate-pr-target`, or run merge gates cold?

## For other slices
- PR #95: `store::tests` build fixture functions but are not in the nextest `function-build` group,
  so they queue on D35's lock and time out under load.
- Unknown producer of `target/x86_64-unknown-linux-gnu` (0.5 GB per worktree).

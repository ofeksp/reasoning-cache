# Handoff: M5 / 13a reduce false fallbacks, host-side part (2026-11-28)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 13a (spec `docs/slices/M5/13-false-fallbacks.md`, criteria A1-A6), PR #256 (merged
with this handoff). Decisions: D72 (a). 13b (prompt changes) has not started.

**Peak context:** implementer r1 242k, r2 202k; lead about 205k (hands 13b to a fresh lead).

## Next
1. **13b** (same spec, criteria B1, B3-B5, Fixtures), on branch `m5/13b-false-fallbacks` from
   `main` after #256 merges. It needs a fresh lead.
   - B2 (cause 4, `unchecked-condition` ×4) waits for the manager's decision: options (i)-(iii)
     are in the spec.
   - B1 adds a role-swap near-miss variant to a two-person seed. A hit on it in the live sweep
     blocks 13b.
   - The changed B and T requests make the real recordings stale (`crates/arc-cli/tests/fixtures/mvp/`,
     `crates/arc-build/tests/fixtures/q6_spike/`). The manager re-records on the PR head: the
     M5/10c C1 command (hard worst case $12.00, last actual $0.37) and the Q6 command from the
     M5/11 handoff (cap $4.00). A fix-round implementer then copies them in.
2. Follow-ups, After MVP (hardening freeze) (round-2 triage on #256):
   - Feedback that names an unplanned key when the root stores only that key.
   - A6's extra-output count can be cut at the minimum feedback cap.
   - "and 0 more" with exactly 4 extras.
   - Round 1: Codex M3, a pathological output name cutting the offending value.
   13b may take the "and 0 more" text.
3. Not addressed by 13: the 4 rewording refusals of T (garden-fence 03, jacket-discount 03/04,
   phone-bill 04). They need T's reasons from a re-serve with `--log-raw-question` (paid,
   manager), because the sweep did not log them.

## Gotchas
- The lead's worktree once ended up on a detached HEAD at the implementer's head (after a
  Codex run). Check `git branch --show-current` before committing; this is the same as the
  M5/10c gotcha.
- A worktree-isolated lead's compound shell commands that mix `cd`, git and heredocs can be
  refused. Run git commands on their own, and write files with Write.
- Phase 3 already checks a numeric answer contract against Phase 1's expected output, so tests
  that move a bound must also change `expected_output`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build -E 'test(answer) | test(other_output) | test(plan_root) | test(stage)'
cargo nextest run -p arc-serve -E 'test(score)' && scripts/tests/sweep-report.test.sh
```

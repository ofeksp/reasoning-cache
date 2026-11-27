# Handoff: tooling / 07 agent-stats (2026-11-27)

**Done:** tooling/07, PR #229 (merged with this handoff): read-only `scripts/agent-stats`, one token
pattern `^r[0-9]+[a-z]?$` for `mark-ready` and `wait-pr` (shared table `scripts/tests/tokens.txt`),
per-worktree `/.scratch/` for agents' own files, `codex-review` per-run failure log and atomic
report write. Decisions: none (no ARCHITECTURE row).

**Peak context** (`docs/ORCHESTRATION.md`, Context budget): implementer r1 258k, r2 257k, r3 170k;
lead about 180k.

## Next
1. The manager: run `scripts/agent-stats --since <milestone start>` at M5's end and paste the
   totals into `docs/orchestration-notes.md` (Milestone end step 4, new text); the two "Re-measure"
   bullets now point at it.
2. Follow-ups proposed in the PR description: `codex-review` failure logs can hold tool output with
   secrets (pre-existing; redact or drop secret-shaped lines before keeping, with a security
   review); old failure logs never cleaned; `gh pr view` calls are sequential (~100 s of a ~120 s
   run); project-key collisions between sibling checkouts (Codex M1, dismissed); a
   `manager-status` one-liner if wanted.

## Gotchas
- A4's PR attribution is a best-effort majority vote over shell text (spec amended in round 2).
  Codex keeps finding exotic shell shapes; don't grow the parser for them.
- PR totals cover code PRs only (`[gate:full]`, or markers with no gate comment): docs/handoff PRs
  made the medians 0 markers and a 1 s gate on real data.
- The disk floor (30 GB) blocked the r3 implementer's gate mid-slice while `clean-targets` is
  forbidden during slices; the lead freed the `target/` of its own two finished implementer
  worktrees by hand (11 GB). See `docs/orchestration-notes.md`.
- A real run: about 2 min wall over ~690 transcripts and ~230 PRs, almost all of it `gh pr view`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
bash scripts/tests/agent-stats.test.sh
scripts/agent-stats --since 2026-11-20
```

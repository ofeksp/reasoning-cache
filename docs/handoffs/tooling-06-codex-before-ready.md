# Handoff: tooling / 06-codex-before-ready (2026-11-26)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** tooling/06 Codex before `ready` and in round 2, PR #214 (merged with this handoff).
Decisions: none (tooling).

**Peak context** (`docs/ORCHESTRATION.md`, Context budget): implementer r1 169k (47 turns), r2
(fresh fix round) 160k (40 turns), r3 (round-2 minors cleanup) 101k (15 turns); lead 175k at the
approval request.

## Next
1. Manager: tell the user Codex now runs 2 to 4 times per code slice on the ChatGPT plan quota
   (proposal header); watch for exit 75 and apply the existing limit to the pre-`ready` runs first
   if it becomes frequent.
2. Manager (R9 rule): after the next 5 code slices, compare `ready` markers per PR and round-2
   majors with the 2026-11-26 baseline (median 3 markers) in `docs/orchestration-notes.md`.
3. Manager: set the proposal's status to `done` (only the manager changes it).
4. Leads from now on: name the reviewed head in every fix brief (the implementer's `--since`), and
   triage the implementer's rejected pre-`ready` Codex findings.
5. Possible follow-up: `scripts/mark-ready` could refuse without a "Codex before ready" entry for
   the token, if implementers skip the rule.

## Gotchas
- The rule lands with this PR, so no implementer ran the pre-`ready` run here; the lead's
  round-2 run with `--since 808ed69…` was the first real use of the new option.
- A merge from `main` with a resolved conflict between rounds makes `--since` refuse (the
  synthetic merge conflicts), so that round-2 run falls back to the full diff (triage row 21,
  accepted: safe, one full run). If it gets common, derive the focus from the PR's own merge
  history instead.
- Dismissed Codex findings (triage rows 13, 16, 17, 22): whole-second cap granularity, a cache key
  missing a base change only when a PR merges a non-`main` branch, fresh reports bypassing
  already-posted (pre-existing). Known limits now in the script header: a SIGKILL to the caller
  leaves Codex (own process group) running; a Codex child that moves to another group survives
  the stop.
- The S7 timing tests use real sleeps; the tightest now has ~2.6 s slack before the cap and an
  11 s bound (reviewer-tests measured it under load, row 19).
- A round-1 reviewer ran `git checkout --detach` in the lead's worktree; tell reviewers to use
  `git show`/`git diff` or a review copy, never to switch the lead's checkout.

## Resume
```sh
git fetch origin && git switch --detach origin/main
bash scripts/tests/codex-review.test.sh
scripts/codex-review 2>&1 | head -30
```

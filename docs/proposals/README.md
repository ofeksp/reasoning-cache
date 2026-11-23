# Proposals

Ideas the user worked out with a **discussion session** (a session that isn't the manager,
`docs/ORCHESTRATION.md`, Discussion sessions), written down for the manager to schedule. A
proposal is the handoff: the chat it came from is gone once that session is archived, so
everything the manager needs is in the file.

How this differs from the neighbours:
- `docs/ideas.md`: the owner's parked ideas, not yet discussed. A proposal may start from one
  (it cites `I<n>`).
- `docs/owner-questions.md`: questions for the user. A proposal carries the user's answers from
  the discussion instead.
- `docs/slices/`: the lead's spec. A proposal is input to the spec, not the spec.

## Files
One file per proposal: `docs/proposals/<yyyy-mm-dd>-<slug>.md` from `TEMPLATE.md`, so parallel
sessions never edit the same file. `/propose` (`.claude/skills/propose/`) writes it, opens the
PR and tells the manager.

## Status
The `**Status:**` line is one of:
- `proposed`: waiting for the manager. `scripts/manager-status` lists these.
- `accepted`: the manager scheduled it; the line names the `PLAN.md` row or slice.
- `needs-user`: the manager needs the user first (a must-wait item in
  `docs/owner-questions.md`, or a conflict with an earlier decision); the line says what.
- `declined`: with the reason.
- `done`: with the PR or slice that implemented it.

The discussion session sets `proposed`; after that only the manager changes the status, in its
`PLAN.md` PR. A proposal changed after `accepted` goes back to `proposed`.

## Merging
A PR that only adds or edits files in `docs/proposals/` may be merged by the session that
wrote it, through `scripts/merge-pr` (gate `docs`), without manager review (standing approval in
`CLAUDE.md`). Merging records the idea; it approves nothing. The manager still decides what is
built, and confirms with the user anything reserved for them.

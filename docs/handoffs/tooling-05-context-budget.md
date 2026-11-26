# Handoff: tooling / 05-context-budget (2026-11-26)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** tooling/05 subagent context budget, PR #204 (merged with this handoff). Decisions: none
(tooling).

**Peak context** (`docs/ORCHESTRATION.md`, Context budget): implementer r1 147k (43 turns), r2
(fresh fix round) 187k (57 turns); lead 117k at the approval request (a fresh lead after a machine
pause; the first lead's spec work is not counted). Measured with `scripts/context-budget <id>` and,
for the lead, `scripts/context-budget` in its worktree: the C1/C2 paths worked on real transcripts.

**Spike (R10):** feasible. Inside a subagent the hook input carries `agent_id` and the main
session's `transcript_path`; the subagent's transcript is
`<dirname(transcript_path)>/<session_id>/subagents/agent-<agent_id>.jsonl`, and its last assistant
record's `message.usage` gives the context (input + cache read + cache creation). Evidence: the
spec's "Spike" section (cited from the 2.1.330 bundle, ran on a lead transcript). Not yet observed:
the hook's line actually reaching a live subagent (H7, below).

## Next
1. Manager, once after merge (H7): confirm a subagent started after the merge that passed 250k got
   the warn line (its transcript shows the `additionalContext`). If it never arrives, the
   ORCHESTRATION.md fallback applies (parents run C1 when they wait) and open a follow-up.
2. Manager (R8): after two code slices under these rules, re-measure subagent peaks from
   transcripts and note the result in `docs/orchestration-notes.md`.
3. Follow-ups proposed in the PR: the two older hook commands in `.claude/settings.json` are
   unquoted too (break on a checkout path with spaces; left alone because H7 said unchanged);
   the hook starts python on every main-session tool call (~40 ms, silent); `manager-status`
   could show live agents' context with the CLI.

## Gotchas
- Codex found two blockers and six majors that both Claude reviewers missed (stop-condition
  conflict between R5 and `mark-ready`, unquoted hook path, lock without deadline, state readback);
  it earned its slot on a tooling slice.
- A resumed reviewer works fine for round 2; implementers are fresh per round now (R2).

## Resume
```sh
git fetch origin && git switch --detach origin/main
bash scripts/tests/context-budget.test.sh
scripts/context-budget --help
```

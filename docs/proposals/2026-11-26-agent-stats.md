# Proposal: `scripts/agent-stats`, measuring the orchestration

**Status:** accepted 2026-11-26 as slice tooling/07 (`docs/PLAN.md` M5 row), queued until tooling/05 merges (shared rules files)
**Date:** 2026-11-26 **From:** discussion session "orchestration review since the /manager update"
**Area:** new `scripts/agent-stats` (+ its test), `docs/ORCHESTRATION.md` (Manager, milestone end),
maybe `scripts/manager-status`
**Starts from:** the measurements behind the two other proposals of 2026-11-26
(`2026-11-26-subagent-context-budget.md`, `2026-11-26-codex-before-ready.md`), all done by hand
**Size guess:** one small tooling slice
**Reserved for the user:** none. The script reads local transcripts and GitHub only and makes
no paid calls.

## Problem
The orchestration has had several rounds of changes, but nothing measures whether a change helped.
On 2026-11-26 a discussion session wrote one-off Python over the transcripts in
`~/.claude/projects/-Users-ofeks-dev-reasoning-cache/*/subagents/*.jsonl` and over `gh pr view`
comments to find:
- each agent's peak context (implementers median 389k, max 712k; nobody compacts);
- context at the first `ready` marker (median 295k) and the share of tokens spent in fix rounds (57%);
- review timing per source after `ready` (reviewer-tests median 14 min, Codex 5, reviewer-rust 5,
  reviewer-security 7, reviewer-spec 2) and per round (round 1 median 18 min, later rounds 12);
- `ready` markers per PR (median 3);
- which source raised the findings that got fixed (from the lead triage tables);
- time from the last `ready` to merge: median 38 min, p75 63 min, n=30. `gate full` itself
  takes about 14 min (gate-pr comment on #186), so a median of ~25 min of that is handoff and
  approval latency that nobody tracks.

Both other proposals end with "re-measure after N slices". Without a script, that means someone
redoing this by hand, and nobody will. The lead rule about large context
(`docs/ORCHESTRATION.md:284`) and the manager's context checkpoint (`:328`) also lack a way to read
the size.

## Proposal
A read-only `scripts/agent-stats` that reports, for a date range or a list of PRs:
1. **Per agent** (from transcripts): role (lead / implementer / reviewer type, from the brief),
   slice or PR, peak and final context, turns, wall time, and the context at each `ready` comment
   it posted.
2. **Per PR** (from GitHub comments): number of `ready` markers, time from each marker to each
   review source's report, time from the last marker to merge, and how long the merge gate took.
3. **Per finding source** (from the lead triage tables): findings raised, only-source findings,
   dispositions. This needs a stable triage table format: the lead agent file pins the columns
   `# | Source | Finding | Disposition`, which the leads mostly use already.
4. **Totals** per role and a comparison of two date ranges ("before/after a change").

The manager runs it at milestone end and after an orchestration change lands, and pastes the
summary into `docs/orchestration-notes.md`. It can also print one agent's current context, for
the context-budget proposal's visibility part, if that proposal picks a transcript-based
mechanism.

## User's decisions
- 2026-11-26: asked for anything that would make the orchestration "of higher quality and
  faster", then chose to write this idea up as a proposal.

## Considered and rejected
- **Measure by hand when needed**: done once on 2026-11-26. It took a session most of an hour and
  the parsing rules would drift between sessions.
- **Put the stats in `scripts/manager-status`**: that runs on every manager start and should stay
  fast. A separate script, maybe with a one-line summary in `manager-status`, is enough.

## Open questions
- Transcripts are per-user files under `~/.claude/projects/` and their format is not a stable
  interface. The script should fail clearly (not silently report zeros) when fields go missing.
- Should transcript paths be configurable for a second machine or user? Probably only an env
  var.
- Privacy: the output must not include brief or message text beyond the first ~60 characters
  used to name the agent, and never anything that looks like a secret (run gitleaks on the
  output, or print numbers only).

## Draft acceptance criteria
- [ ] `scripts/agent-stats --since <date>` prints per-role context, timing and finding-source tables.
- [ ] `scripts/agent-stats --pr <n>` prints that PR's rounds, review times and merge latency.
- [ ] A test over a small fixture transcript and fixture PR JSON checks the numbers, including a
      transcript with a missing field (clear error).
- [ ] The lead agent file pins the triage table columns.
- [ ] `docs/ORCHESTRATION.md` says when the manager runs it and where the summary goes.

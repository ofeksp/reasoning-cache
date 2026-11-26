# Proposal: Keep subagent context under ~300k (fresh implementer per fix round)

**Status:** accepted 2026-11-26 as slice tooling/05 (`docs/PLAN.md` M5 row); part 1 applied to running leads at once
**Date:** 2026-11-26 **From:** discussion session "orchestration review since the /manager update"
**Area:** `docs/ORCHESTRATION.md` (Slice cycle steps 3 and 5, Lead mechanics), `.claude/agents/implementer.md`,
`.claude/agents/lead.md`, possibly a hook in `.claude/settings.json` + a script
**Starts from:** a measurement of subagent transcripts (below)
**Size guess:** docs only for parts 1, 2 and 4; one small tooling slice for part 3 if the spike says it is feasible
**Reserved for the user:** none. The ~300k target is the user's stated goal (below); the mechanism
is the manager's to choose. No API spend.

## Problem
Measured on 2026-11-26 from the 239 subagent transcripts written since the 2026-11-23
orchestration update (`/manager`, manager lease, proposals; commits 8f8baba, 833d87b), in
`~/.claude/projects/-Users-ofeks-dev-reasoning-cache/*/subagents/*.jsonl`. "Context" here is
`input_tokens + cache_read_input_tokens + cache_creation_input_tokens` of each assistant turn.

| role | n | peak context, median | p75 | max | share of all subagent input tokens |
|---|---|---|---|---|---|
| implementer | 31 | 389k | 504k | 712k | 62% |
| lead | 24 | 202k | 276k | 430k | 14% |
| reviewer | 168 | 89k | 137k | 344k | 21% |

- **Subagents never compact.** Zero compactions in all 239; they grow into the 1M window. The
  manager sessions compacted 2–6 times each (peaks 238k–386k).
- **25 of 31 implementers peaked above 300k.** 7 of 24 leads peaked above 250k.
- **First build alone is large.** Context at the implementer's first `ready <sha> <token>`
  comment: median 295k (min 202k, max 486k), after a median ~300 turns.
- **Fix rounds reuse the same implementer.** Slice cycle step 5 says to resume it with
  `SendMessage` (`docs/ORCHESTRATION.md:258-259`), so every fix round starts on 300–700k of
  context. Turns after the first `ready` (fix rounds, cleanup pushes, early-stop resumes) are
  **57% of all implementer input tokens** (1.83B of 3.24B), median 127 turns. Examples: M5/02a
  ready at 405k → 597k → 710k; M5/02b 486k → 658k → 706k; M5/07 409k → 577k → 658k.
- **What fills the context.** In the four implementers above 600k: ~0.6–1.1M output tokens,
  mostly retained thinking (about half the context), tool results ~0.5–0.77M chars and tool
  inputs ~0.43–0.55M chars (together the other half). Hook output, reminders and attachments
  are minor (~75k tokens incl. the system prompt; start-of-run context is ~56k). Tool-result
  volume is spread across `sed`/`cat`/`Read`/`grep`/`git diff`; no single command dominates.
- **No agent can see its own size.** The lead rule "If context grows large mid-slice, write an
  interim handoff and ask to be replaced" (`docs/ORCHESTRATION.md:284`) has no trigger; the
  manager has the same blind spot (`docs/ORCHESTRATION.md:328`). `implementer.md` has no rule.
- Most of these tokens are cache reads, so the money cost is lower than the raw count. The
  stronger reasons are answer quality at 400k–700k (long-context attention degrades) and usage
  limits.

Simulation on the same data (a capped agent hands off and its successor starts at ~90k):
cap 400k → 85% of today's subagent input tokens; 300k → 73%; 250k → 67%; 200k → 60%.
A fresh implementer per fix round alone (starting at ~90k) would cut fix-round tokens by ~56%,
~32% of implementer tokens, ~20% of all subagent tokens.

## Proposal
Goal (the user's): **keep every subagent's context at about 300k or below.** To get there:

1. **Fix rounds go to a fresh implementer**, not a `SendMessage` resume of the round-1
   implementer. Its brief: the spec, the PR and head SHA, the triaged findings with
   dispositions, and the notes from part 2. Resuming stays only for the case where the
   implementer stopped before its own gate or `ready` comment (the "stops before the background
   gate finishes" note in `docs/orchestration-notes.md`). Reviewers' round 2 may keep resuming
   (median peak 89k), unless a reviewer is already large.
2. **The implementer leaves notes for its successor.** Before its `ready` comment, it adds a short
   "Notes for the next implementer" section to the PR description: design choices and why, traps
   met, where the main pieces live, what it would check first if a finding lands. This keeps the
   fresh fixer's start cheap.
3. **Make context size visible to agents (spike first).** For example, a hook that reads the running
   agent's transcript usage and injects one line at ~250k ("finish the current step, write
   notes, prepare to hand off") and ~300k ("hand off now"). Implementers then write their notes,
   push and end with a handoff report so the lead spawns a fresh implementer. Leads at the
   threshold write an interim handoff and ask the manager to replace them (the existing rule,
   now with a trigger). Whether a hook running inside a subagent can see that subagent's own usage
   is unverified; a spike settles it before anyone builds on it. Without the hook, use a turn
   count proxy (a first build reached ~300k after ~300 turns), or the manager's
   `scripts/manager-status` reporting each live agent's context from its transcript.
4. **Size slices for the budget.** A slice whose first build would not fit in ~300k is split at
   spec time (the a/b/c splits already done in M5 are the model). The handoff template records
   the implementer's peak context, so the manager can see which slices ran over and learn
   from it.

Accepted costs: a fresh fixer re-reads the diff and findings (included in the ~90k start
estimate); a new worktree may start with a cold cargo `target/`, adding minutes to its first
gate. The lead or implementer may pick a mechanism that reuses the slice worktree to avoid that.

## User's decisions
- 2026-11-26: asked to review the conversations since the latest major orchestration update,
  "one thing i want to check is how big subagents context usually get, and whether or not we
  should hand them off quicker to keep their context smaller."
- 2026-11-26: "i think trying to limit the subagents context to about 300k~ should be our goal."
- 2026-11-26: approved writing this proposal with parts 1–4 as outlined in the discussion.

## Considered and rejected
- **Rely on auto-compaction for subagents**: none of 239 compacted; compaction also loses
  detail unpredictably, while a written handoff note is reviewable.
- **Cap at 200k**: saves more (60% of today's tokens) but forces a handoff in the middle of most
  first builds (median 295k at first `ready`), adding re-reading and coordination cost. 300k is
  the user's goal and is reachable mostly by part 1 plus splitting the largest slices.
- **Cut tool-output volume first**: no single command dominates tool results, and retained
  thinking is about half the context, so trimming outputs alone would not reach the target.
- **Shorter lead polling**: waiting/polling is 12% of lead turns and 14% of lead tokens; worth a
  look some day, not the lever here.

## Open questions
- Can a hook see a subagent's own usage (transcript path or agent id in the hook input)? If not,
  which fallback: turn count, or `manager-status`/the lead watching transcripts?
- Should a fresh fixer reuse the round-1 worktree (warm `target/`) or get a new one?
- Exact thresholds (warn 250k, hand off 300k?) and whether leads use the same numbers.

## Draft acceptance criteria
- [ ] `docs/ORCHESTRATION.md` Slice cycle step 5 says fix rounds go to a fresh implementer, with
      the brief contents above, and names the only case where resuming is allowed.
- [ ] `implementer.md` requires the "Notes for the next implementer" section before `ready`.
- [ ] The ~300k subagent context goal is written in `docs/ORCHESTRATION.md` with how an agent
      or its parent learns the current size (hook, or the chosen fallback).
- [ ] The spike's result (feasible or not, with evidence) is recorded in the slice's handoff.
- [ ] `docs/handoffs/TEMPLATE.md` records the implementer's and lead's peak context.
- [ ] After two code slices under the new rules, the manager re-measures peaks from transcripts
      and notes the result in `docs/orchestration-notes.md`.

# Proposal: Park three lessons from ReTrace (arXiv:2611.14492) until their milestone

**Status:** accepted: linked from `docs/PLAN.md` (M5 "Roadmap from the architecture review" notes and the M6 row) as spec inputs; nothing built now
**Date:** 2026-11-25 **From:** discussion session "ReTrace paper review"
**Area:** M6 master-cache merge (`arc-build`), M5/M6 serve accept-or-miss decision, M6 judge
ablation; docs only for now **Starts from:** discussion of Hou et al., *ReTrace: Distilling
Tool-Using Agents into Planner-Free Workflows*, arXiv:2611.14492v1 (10 Nov 2026, unreviewed
preprint)
**Size guess:** docs only (a research note; nothing to build now)
**Reserved for the user:** none. This asks for no build, spend or design change. Any idea
picked up later goes through the normal spec and, where it changes behaviour, a `D` row.

## Problem
ReTrace is adjacent to CPU-ARC: it turns logged LLM agent runs into code that runs with no
model at run time and stops as "incomplete" when no rule applies. Its evidence bears on three
parts of our design that are not designed yet or still open. If nobody records it, the people
who design those parts later won't see it. The user asked (2026-11-25) to keep these ideas
and research them against our own when they become relevant, not to build anything now.

What ReTrace does (§3.2): it extracts a condition → action record from each step of *k* logged
runs. It merges the runs and the written procedure into a compact IR: a completion test plus an
ordered decision list, each rule citing its evidence, and alternatives no run took marked
*unwitnessed*. An LLM then writes code from the IR, not from the raw runs. Up to three
candidates are checked in a sandbox, the one that reproduces the most logged steps is kept,
and up to three repair rounds follow.

Headline results (Table 1): τ²-bench success 75.8% vs the agent's 80.6% at 1.3 s vs 170 s per
task; SOP-Bench 80.6% vs 85.5%; enterprise 93.8% vs 96.8% and 24% cheaper per task. Their
caveats (§7): the checks don't establish correctness, recovered conditions are unverified, and
results vary by up to 50 points depending on which traces were sampled.

## Proposal
Record three lessons, each with the point at which to research it against our own design.
None changes behaviour today.

1. **Merge seeds through a compact IR, not raw transcripts.** *Pick up when:* the M6
   per-sample → master cache merge is specified (`docs/PLAN.md` M6 row; roadmap item 10 in
   `docs/proposals/2026-11-25-review-gaps-roadmap.md`).
   *Evidence:* more full traces in the code writer's prompt help at first, then hurt; at k=32 the
   τ²-bench build rate falls to 31%, and on the enterprise set nine full traces drop completion
   to 81.4% (§5.1). The IR at k=16 is 24.5k tokens against 101.4k for the full traces (§3.2).
   *Our analogue:* B's Phases 1–4 analysis (D37) is already a structured, per-seed
   representation. The research question is whether the master cache should be merged at that
   level, with each function or entry point citing the seeds that support it, instead of handing
   B several transcripts.
2. **Record which parameter values each cache has been tested on, and treat others as less
   trusted.** *Pick up when:* the serve-time answer check (roadmap item 2) and the per-entry
   thresholds (item 11) are specified.
   *Evidence:* ReTrace marks alternatives that no trace took as *unwitnessed* and stops, with no
   model call, when no rule applies (§3.2, Eq. 2).
   *Our analogue:* record the parameter region actually exercised by the seed, the Stage 2
   round-trips (D44, D56) and G's variants (M6). On a hit whose extracted values fall outside it,
   serve with a lower confidence, or miss to S. This bears directly on false hits.
3. **A check with no model: does the cache reproduce S's intermediate numbers?** *Pick up
   when:* the M6 judge-independence ablation (roadmap item 13) runs.
   *Evidence:* ReTrace keeps the candidate that reproduces the most logged steps (§3.2).
   *Our analogue:* today only J (an LLM) compares a helper's work with the seed transcript;
   helpers run on the transcript's intermediate values as `test_inputs` (D39). A CPU check that
   the narrated intermediate values match the transcript would be cheap and gives the ablation a
   baseline that uses no model.

Also worth noting (no action): ReTrace's reasoning ablation (+6.2 points on τ²-bench, +8.8 on the
enterprise set, §5.2) supports D20's choice to have S write out its full step-by-step working
for B. Its 3–5 point accuracy gap against the live agent is a reference point for the success
targets (roadmap item 4).

## User's decisions
- 2026-11-25: "keep these in mind, and come back to them later to research against our own
  ideas when it's more relevant", recorded as a proposal file (user, same day: "Yes, write
  it").

## Considered and rejected
- **Propose one of the three for building now:** the user preferred to park them. Idea 1 is the
  closest to relevant, because the M6 merge design is next.
- **Add them to `docs/ideas.md`:** that file holds the owner's ideas and is edited with manager
  review. A proposal file can be merged without review and shows in `scripts/manager-status`.
  The manager may move it there.
- **Adopt ReTrace's IR wholesale (decision lists, written procedures as input, typed graphs):**
  our classes are math problems with straight-line solutions, and we have no written
  procedures. Only the merge principle carries over, not the format.

## Open questions
- Manager: where should these pointers live so the M6 merge spec, the serve-check spec and the
  judge ablation each see theirs: cross-references from `docs/PLAN.md` M6 notes, or an entry in
  `docs/ideas.md`?
- For whoever picks up idea 1: does B's Phases 1–4 output carry enough to merge seeds, or
  does it need per-function citations to the seeds?

## Draft acceptance criteria
- [ ] Each of the three ideas is linked from the place where it becomes relevant (M6 merge
  spec, serve-check / per-entry threshold spec, judge-independence ablation), so the lead who
  writes that spec reads it.
- [ ] When the M6 merge spec is written, it says whether it merges at the analysis (IR) level
  or from transcripts, with a reason that refers to this evidence.

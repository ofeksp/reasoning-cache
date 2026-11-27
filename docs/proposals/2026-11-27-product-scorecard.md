# Proposal: A standing one-page product scorecard for the owner

**Status:** accepted 2026-11-27; first version before M5/10c
**Date:** 2026-11-27 **From:** discussion session "understanding the project (owner view)"
**Area:** docs, `docs/ORCHESTRATION.md` (Milestone end, live runs), a private Artifact page
**Starts from:** discussion
**Size guess:** docs only (a template, one ORCHESTRATION.md rule, then the manager keeps the page)
**Reserved for the user:** none

## Problem
The owner acts as product manager but has no short, current answer to "does the product work?"
- The docs are too big to read. There are 69 decisions in `docs/ARCHITECTURE.md`, about 60
  handoffs, triage files and orchestration notes. Most of them describe what was *built*.
- The milestone report (`docs/milestones/TEMPLATE.md`, used for `docs/milestones/M4.md`) has the
  right ingredients: "Still not possible" and "Untested bets" (`docs/milestones/M4.md:98-106`).
  But they sit inside a long report (data flow, decisions, money, next milestone) that only comes
  out at milestone end. They go stale between milestones, and live runs happen between milestones.
- Nothing separates "works on real model output" from "works on replayed fixtures and fakes".
  That difference is the central fact today: no live end-to-end B build has run yet.

## Proposal
A separate, private Artifact page, **one screen long**, that the manager keeps current: the
**product scorecard**. It is updated after every milestone end **and after every live run**
(live-lite, spikes, showcase, evaluation runs). It answers three questions in plain words:
1. **What works, and on what evidence.** Each capability is marked *real output* (a live run, with
   its date and cost), *fixtures only* (replayed or fake), or *not built*. Examples: S solves the
   seed, B Phases 1–4, B writes compiling functions, root validation, IS1 match, T extraction, a
   variant served correctly, a near miss refused.
2. **What we measured.** The latest numbers, each with its run and date. A blank stays blank, never
   an estimate. Numbers to cover:
   - build success, and tries per function (median, and the share still failing after 5);
   - build cost and time;
   - per question: hit, miss or near miss, and whether the answer was correct;
   - accuracy (SAcc/CAcc once M6 exists);
   - cost per serve vs. per S solve;
   - the IS1 score margin between hits and misses.
3. **What's still unproven.** The untested bets, each with how and when we find out. This is the
   "Untested bets" table, moved here and kept current.

The milestone report links to the scorecard instead of repeating sections 1–3. The scorecard is
for the owner: no process numbers, slice IDs or review funnels.

## User's decisions
- 2026-11-27 (on the session's suggestion to "ask the manager for a one-page 'state of the
  product' after each milestone: what works, what's measured, what's still unproven"): "let's do
  that as well please".
- 2026-11-27: after the session pointed out that the milestone report already has "Still not
  possible" and "Untested bets", the user chose a "Standing scorecard": a separate one-page
  artifact, updated after each milestone and each live run, that the milestone report links to.

## Considered and rejected
- **Tighten the milestone report only** (move works / measured / unproven to its top). Rejected by
  the user: it still goes stale between milestones and misses the live runs.

## Open questions
- Where the template lives (`docs/milestones/SCORECARD.md` or similar) and whether a markdown
  copy is kept in the repo next to the Artifact page: the manager's call.
- First version: build it now from the current state (live-lite and Q6 data), so it is ready
  before 10c? The session suggests yes.

## Draft acceptance criteria
- [ ] A scorecard template exists with the three sections above, and `docs/ORCHESTRATION.md` says
      the manager updates the page after every milestone end and every live run.
- [ ] Every capability row is marked real output (with run, date and cost), fixtures only, or not
      built.
- [ ] Every number names the run and date it comes from; unmeasured numbers are blank.
- [ ] The page fits one screen and contains no slice IDs or process metrics.
- [ ] The milestone report template links to the scorecard instead of its own "Untested bets" table.
- [ ] A first version exists before the 10c live run, and is updated right after it.

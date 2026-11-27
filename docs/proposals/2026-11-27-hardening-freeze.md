# Proposal: Freeze hardening until the MVP passes on real output; drop any guardrail that blocks

**Status:** accepted 2026-11-27 (user confirmed "As written" to the manager); see `docs/handoffs/manager.md` Decided by the user
**Date:** 2026-11-27 **From:** discussion session "understanding the project (owner view)"
**Area:** priorities for the rest of M5 and the `docs/PLAN.md` Follow-ups table; any crate whose
guardrail turns out to block the 10c live run **Starts from:** discussion
**Size guess:** docs only (re-prioritisation), plus one small revertible PR per guardrail dropped
**Reserved for the user:** security rules and the budget guard. The user's decision below lets
the manager drop *any* guardrail that blocks progress, including the budget guard, secret
handling and the wasm sandbox, without asking first. That decision is the user's own (CLAUDE.md
"Disagreeing is not overriding"). The manager should still confirm with the user that the decision
reads as written, once, before acting on it the first time.

## Problem
The core bet of the project has never been tested on real model output. B writing a cache from a
real S transcript, then variants hitting it with correct answers: no part of that loop has run
live end to end.
- The paid runs so far are `live-lite` (formats only, on Haiku) and the Q6 spike (S, B Phases 1–4,
  J; no Phase 5 code generation, no root validation, no serves) (`docs/handoffs/M5-06-q6-spike.md`).
- The M4 report's "Untested bets" (`docs/milestones/M4.md:98-106`) are mostly still untested.
  Examples: "Opus writes Rust that compiles within 5 tries per function", "The cache works on new
  numbers and wording" and "A similarity threshold separates hits from misses".
- Meanwhile a large share of open follow-ups and recent work is hardening, not product. Examples
  from the `docs/PLAN.md` Follow-ups table: macOS extended ACLs on the key dir, ledger and serve log
  (line 136); scanning Phase 5 candidate sources for key-shaped text before compiling (line 132);
  glued-slot templates in caches saved before D68 c (line 133); a flaky watchdog test (line 138);
  API key visible in `ps -E` during live runs (line 126); cargo `--config` env injection (line 123).
  Each of these is reasonable on its own. Together, they put robustness ahead of learning whether
  the design works at all.
- At least one guardrail already blocked the product directly. D67 b's input scan counted LaTeX
  prose (`\frac{1}{2}`) as a possible API key, so it would have refused every showcase math
  question before any call (line 135; fixed in 08g #227).

If B can't write working caches from real transcripts, much of this hardening protects a design
that will change.

## Proposal
1. **The M5/10c live showcase run is the top priority.** Work that isn't needed to get 10c run
   waits.
2. **Freeze hardening.** No new hardening, guardrail or safety slices, and no work on hardening
   follow-ups, until the MVP passes on real model output. The one exception: work that 10c actually
   needs in order to run.
3. **Drop blocking guardrails.** If an existing guardrail blocks progress (refuses legitimate work,
   stops a run, or costs more effort to satisfy than the run is worth), drop it rather than spend a
   slice making it smarter. Each drop is its own small PR that only removes or disables that one
   guardrail, with a title saying what it reverts, so it is easy to restore later. The manager logs
   each drop (what, why, the PR) in a list it keeps until the MVP passes.
4. **Re-target the open hardening follow-ups** in `docs/PLAN.md` to "after MVP (hardening
   freeze)". Revisit them together once the MVP has passed, with the real-run data in hand.
5. Existing guardrails that don't block anything stay as they are. Removing them is not the goal:
   that would be more work before 10c, not less.

## User's decisions
- 2026-11-27 (on "effort is going into hardening before the product is proven … make the 10c live
  run the top priority"): "you are right. and i think we should try to act upon it now."
- 2026-11-27: the user first asked to remove all guardrails, cost ones included, in ordered PRs.
  After the session advised a freeze instead, they answered: "i don't mind freezing, but if any
  hardening blocks us from continuing that we should drop it."
- 2026-11-27: asked whether dropping the budget guard, secret handling or the sandbox needs a
  case-by-case check with them, the user chose "Manager drops any blocker" (no case-by-case
  check; the manager may drop any blocking guardrail, budget guard and sandbox included, and
  tells the user afterwards).

## Considered and rejected
- **Remove every guardrail now, in ordered revertible PRs** (the user's first idea). The session
  advised against it, and the user moved to the freeze. The guardrails already exist, so removing
  them is several new PRs before 10c, not fewer. It would also remove the only hard spend cap and
  the sandbox right before the first run of model-written code on the owner's Mac.
- **Case-by-case user confirmation for budget, secrets and sandbox drops.** The session
  recommended this; the user chose otherwise. For the record, the session's concerns:
  - Without the budget guard, a live B build has no hard per-run cap. The remaining backstop is the
    Anthropic account balance with auto-reload off (owner-questions Q2), which caps total spend at
    whatever credit is loaded (about $200 once the included credit arrives).
  - Without the sandbox, B's generated Rust runs natively on the owner's machine.
  The session suggests the manager prefers dropping a narrower check over a whole guard where both
  would unblock the run.

## Open questions
- Which follow-up rows count as "hardening"? The manager decides; rows that fix a correctness bug
  in the product path (for example D68 d's seed matching) are not hardening.
- Does anything currently planned for 10b/10c fall under the freeze? The manager should check the
  10b1/10b2 specs for hardening that isn't needed to run.

## Draft acceptance criteria
- [ ] `docs/PLAN.md` states the freeze and that 10c is the top M5 priority.
- [ ] Every open hardening follow-up row targets "after MVP (hardening freeze)".
- [ ] No hardening slice is started between this proposal's acceptance and the MVP passing live,
      unless the manager records why 10c needs it.
- [ ] Each guardrail dropped under this rule has its own PR that only removes or disables it, and
      a line in the manager's drop list (what, why, PR).
- [ ] The user is told after each drop.

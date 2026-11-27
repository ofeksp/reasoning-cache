# Proposal: Give B a coding-agent harness for Phase 5 and root repair

**Status:** parked 2026-11-27 until after the M5 live run, to be decided with the agentic-roles proposal
**Date:** 2026-11-27 **From:** discussion session "reasoning cache creation as a coding agent"
**Area:** `arc-build` (Phase 5 loop, root validation, `build_cache` retries), `arc-host`
(diagnostics, a cheap check step), `arc-llm` only through the agentic-roles proposal
**Starts from:** discussion; extends `docs/proposals/2026-11-24-agentic-roles.md`
**Size guess:** several slices
**Reserved for the user:** cross-milestone design (changes D39e's fresh requests and D46/D52 h's
whole-pipeline retry, same decision point as "B as a multi-turn agent", `docs/PLAN.md`
Post-M4 design review); API spend (a live comparison against the fresh-request baseline of
the M5 live run).

## Problem
Phase 5 is already a coding task: B writes one Rust file against an SDK contract, the host
compiles it, runs it and returns failures (`crates/arc-build/src/prompts.rs:129`). But B
works without what any coding agent (Claude Code, Codex, SWE-agent, Aider, OpenHands) relies on:

- **No memory between attempts.** Each candidate is a fresh request (D39e). B sees only its
  latest attempt and that attempt's feedback, so it can repeat a fix that already failed.
  (Also in the agentic-roles proposal.)
- **No way to run its own code before submitting.** B gives one `test_inputs` case, S's
  values (`prompts.rs`, IMPLEMENT "test_inputs"), and waits for the host's and J's verdict.
- **A failure late in the build is not repaired.** A failed root validation or an exhausted
  function ends the build by default (`build_attempts` default 1,
  `crates/arc-build/src/config.rs:206`). With more attempts allowed, the build restarts
  from Phase 1 with an empty library, and B is not shown the failure
  (`crates/arc-build/src/driver.rs:477`, D46 c, D52 h). Suppose one callee stores its output
  under the wrong description. Today that costs the whole build. A coding agent would edit
  that one file.
- **The SDK contract is prose.** The `arc_guest` API is described in sentences inside the
  prompt (`prompts.rs:138`). B gets no typed signatures and no worked example, although the
  repo has example guests (`guests/gsm8k`, `guests/template`).
- **No live B build has run yet** (`docs/handoffs/manager.md`: M5/10c is next), so there is
  no data on where B's attempts fail. Review-roadmap item 3 (tries per function, per-phase
  timings, a stop rule) is the planned way to get it.

## Proposal
Treat **Phase 5 and root-level repair** as a coding-agent task, and design B's harness the
way coding agents are designed. Phases 1–4 stay as they are: they analyse S's reasoning,
and that is not a coding task. This builds on the agentic-roles proposal (one append-only
conversation, tools `search_functions`, `read_function`, `compile`, `run`, `submit`) and
adds:

1. **The cache as a small workspace.** B sees every function of the build, plus the root,
   as files it can read and edit. A root-validation failure, or a callee mismatch found
   while writing a caller, starts a **local repair loop** over the affected files, with the
   failure shown to B. It no longer goes to a blind restart from Phase 1. A file B edits
   goes through the same gates (source gate, narration check, build, J) as a new one, and
   functions that depend on it are re-checked.
2. **An interface designed for the agent (SWE-agent's "agent-computer interface").**
   Compiler diagnostics are compact and structured, not raw rustc output. The contract comes
   as a typed `arc_guest` API reference with one worked example guest. A cheap check step
   runs before the full wasm component build, so a type error costs less than a full build.
3. **Tests B can run.** Before submitting, B can run its function on inputs it chooses, not
   only S's values. This is the agentic-roles `run` tool, used to test values beyond the
   seed's.
4. **A hidden check behind every visible one.** Coding agents learn to make the tests they
   see pass, for example by hardcoding expected values. For us the risk is a cache that only
   works for the seed numbers. Every check B can see has a counterpart it cannot see or
   steer: Stage 2 extraction round trips, J's independent judgement and, in M6, the
   build-time variant check (`docs/PLAN.md` Follow-ups, E4). B is never shown the values of
   the hidden checks before it submits.
5. **Per-attempt logs.** For each attempt: which stage failed (gate, compile, narration,
   run, J, root), how many tokens it used, and the change from the previous attempt. Kept so
   a build can be reviewed afterwards and its replay inspected. This gives the measurement
   that decides whether items 1–3 pay for themselves. It overlaps with review-roadmap
   item 3; the lead should reuse that and not build it twice.

**What stays:** the sandbox and import allowlist, the budget guard and the D43/D52 caps
(now counted per conversation and repair loop), record/replay, J's independence from B,
whole-file replies.

**Timing (session's suggestion):** decide this together with "B as a multi-turn agent",
after the M5 live run. The baseline is that run's fresh-request results: tries per
function, failure stages, cost. Nothing is built before that decision.

## User's decisions
- 2026-11-27: asked "do you think we should start looking at the reasoning cache creation as
  a coding agent specifically? and if so, what should we change or take from other coding
  agents?", and approved the outline above as written ("Yes, as outlined"). The timing and
  the scope (Phase 5 and root repair only) are the session's suggestions, which the user
  accepted as part of the outline.

## Considered and rejected
- **General shell or filesystem tools and open-ended autonomy (Claude Code / Codex style):**
  they would get around the sandbox, the budget guard and record/replay. B's tools stay
  host-implemented and narrow.
- **Hosted agent harnesses (Claude Agent SDK, Managed Agents, Codex):** same reason;
  already rejected in the agentic-roles proposal. There is also no Rust SDK (D22).
- **Diff or search-replace edit formats (Aider):** our files are single and small, so
  whole-file rewrites are simpler and fail less often.
- **The whole pipeline as a coding task:** Phases 1–4 analyse reasoning. J checks that the
  code follows S's reasoning, and "tests pass" does not measure that, so optimising only for
  tests would hurt the paper's fidelity metric.
- **A repo map (Aider) for context:** the workspace is a handful of functions that B can list
  and read directly; `search_functions` covers lookup.

## Open questions
- What counts as "affected" in the repair loop: only the failing function, or also its
  callers and callees? And when does an accepted function have to be judged again?
- A cap for the repair loop separate from the per-function attempt cap, and how the two
  share the D43 build budget.
- Can B's own tests on non-seed values have expected outputs at all? Without S's answers,
  only properties or metamorphic relations are available (for example, doubling a quantity
  doubles a cost). Is that worth offering, or do runs only check that the function doesn't
  crash and that its narration is present?
- Whether the check step (item 2) is `cargo check` for the guest target or something
  lighter, and its cost relative to the container build.
- Order relative to the M6 master-cache merge (§3.4). A workspace that spans seeds changes
  what "the build's functions" means.

## Draft acceptance criteria
- [ ] A root-validation failure caused by one function is repaired by editing that
      function: B is shown the failure, the build does not restart from Phase 1, and the
      edited function passes the source gate, narration check, build and J again (replayed
      test).
- [ ] Every edit B makes, including one to an already accepted function, passes the same
      gates as a new candidate. A replayed test shows an edit that would break a caller
      being caught.
- [ ] B receives compiler errors as compact structured diagnostics, with a cap on their
      size. A test with a known type error checks the format.
- [ ] B's prompt includes a typed `arc_guest` API reference and one example guest, both
      generated from or checked against the real SDK, so they cannot drift.
- [ ] B never sees Stage 2 values or variant-check values before it submits (test: none of
      them appear in any request B receives before the check).
- [ ] Each attempt is logged with the stage that failed, its tokens and its cost, and the
      log can be read for a replayed build.
- [ ] A live comparison (the user's OK) against the M5 fresh-request baseline: build success,
      tries per function, cost per build.

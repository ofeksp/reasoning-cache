# Proposal: Roadmap for the architecture review's gaps and growth options

**Status:** accepted: `docs/PLAN.md` M5 notes ("Roadmap from the architecture review"), M6 and M7 rows; item 7 is Q7 in `docs/owner-questions.md`
**Date:** 2026-11-25 **From:** discussion session "architecture review follow-up (/propose)"
**Area:** M5 serve spec (IS1–IS4, `serve()`), `arc-build` store manifest, `arc-llm` (Batch API),
M6 and M7 scope, `docs/PLAN.md` **Starts from:** the architecture review of 2026-11-24
(`docs/overview/architecture-review.html`, https://claude.ai/artifact/FEEoW1ZNFFNcHh5vNsCjkg),
sections 1 ("What you should know"), 5 ("Gaps") and 6 ("Growth options")
**Size guess:** docs only for the plan itself; it schedules items that range from spec text to
whole slices
**Reserved for the user:** API spend and a possible budget raise (item 7); success targets
(item 4, open decision); the source of truth for builds without a golden answer (item 14,
cross-milestone design); moving items between milestones (items 8, 9, 16: Batch API M7 → M6,
the harder seed class in M6, the agent-callable service in M7)

## Problem
The review lists 6 "unasked" points, 8 gaps and 10 growth options, but none of them has a
place, size or rank in `docs/PLAN.md`. Several land in the IS1–IS4 / `serve()` spec, which is
frozen after the Q6 spike (`docs/PLAN.md:76`), so they must be decided before then or they are
missed. The user asked (2026-11-25) for initial research on each one, a ranking by effort and
importance, and a schedule.

What the research found in the repo (state of `origin/main` at 591b6b7, 2026-11-25):
- **Review point 6 is mostly resolved.** The compile watchdog merged (#155, D60 c), build
  staging too (#159). CI runs on `ubuntu-latest` (x86, `.github/workflows/ci.yml:32`) and
  passes again (CI run of 2026-11-25 06:09 UTC). What's left is already in Follow-ups: aarch64
  Linux candle (`docs/PLAN.md:113`) and `/bin/ps` RSS (`docs/PLAN.md:108`).
- **Prompt caching is already on for B:** `cache_ttl` is `FiveMinutes` for `Role::Builder`
  (`crates/arc-llm/src/config.rs:108`). Nothing yet shows that cache reads happen in a real
  build.
- **The Batch API helps less than "50% off" suggests.** B's Phase 5 loop
  (implement → compile → judge → fix) is sequential, so builds, the largest cost, can't be
  batched. It helps the independent calls only: S baselines over the eval set, T rounds, G
  generation and J committees on perturbations. No batch support exists in `arc-llm` today.
- **No answer check is designed.** `docs/PLAN.md:48-49` lists "failed answer check" as a
  fallback cause and says an unchecked answer is never served, but no D-row or spec says what
  the check is. The hooks exist: every Phase 3 parameter carries a type and range
  (`docs/PLAN.md:59-61`), and IS1 logs the top two scores and the margin between them.
- **The manifest records no provenance.** `Manifest` holds `format`, `version`, `functions`,
  `entry_points` (`crates/arc-build/src/store.rs:70-75`): no model IDs, no embedder profile
  (the latter is already a Follow-up, `docs/PLAN.md:115`).
- **The thresholds are still placeholders:** 0.5 in `crates/arc-core/src/context.rs:41` and
  `crates/arc-build/src/driver.rs:136`.
- **Embedding a query is fast:** the M5/01 handoff measured ~160 ms for a query plus 4
  documents (`docs/handoffs/M5-01-real-embedder.md:23`), so a hit's latency is likely the T
  call over the network. This is unmeasured.
- **The judge is a same-model committee:** J defaults to Opus like B
  (`crates/arc-llm/src/config.rs:99`). The live-lite run shows the per-role model override
  already works.
- **Builds need a golden answer:** `arc build --golden FILE` (`crates/arc-cli/src/args.rs:15`).
  Nothing yet covers inputs without one.
- **The build driver counts root attempts** (`crates/arc-build/src/driver.rs:173`), but no
  per-function try count or per-phase timing is reported. `tracing` is on the crate-assessment
  Follow-up as "highest value before the Q6 spike" (`docs/PLAN.md:117`).

## Proposal
Schedule the items below. The ranking is importance first, then effort: S = spec or docs text,
or under a day of slice work; M = one slice; L = several slices. "When" is the earliest point
that fits the dependencies.

| # | Item (review ref) | Importance | Effort | When |
|---|---|---|---|---|
| 1 | Q6 spike: first real B/J/S output (point 1) | critical | S (~$2–5) | Now, already next in M5 |
| 2 | Serve-time answer check (point 3): extracted values must have the right type and fit their range; the template re-rendered with them must match the question (D-row picks exact or normalised); the top score must beat the runner-up by a margin (from the dev set). Any failure → S. The MVP's main number is false hits on the near misses. | critical | M, part of the serve slice | M5, in the IS1–IS4 spec before it is frozen |
| 3 | Count tries per function and time each build/serve step (gap "Rust that compiles", gap "how fast is a hit"), using `tracing` from the crate assessment; set a stop rule, e.g. median tries > 3 or > 30% of functions failing after 5 tries → stop live builds and revisit B's prompt or the agentic-B proposal | critical | S | M5, before the first live B build |
| 4 | Success targets (gap "what result means it works"): MVP = 0 of the near misses served; M6 = false-hit rate < 1% on G variants, break-even < 50 reuses on the harder class | high | S, docs only | Now, before the serve spec is frozen (user's decision) |
| 5 | Provenance in the manifest (gap "how does a cache age"): S/B/J/T model IDs and the embedder profile, in one manifest version bump together with the Follow-up at `PLAN.md:115` | medium | S | M5 serve slice |
| 6 | Miss-log retention (gap "what do caches keep"): local only, size-capped, raw question text kept only when a setting enables it; write it down before any real user data | medium | S | M5 serve slice (it adds the miss log) |
| 7 | Size the evaluation and its cost (point 5): builds × seeds × reruns against $200/month, and whether to ask for a one-time raise | high | S, docs only | Before M6 starts (user's decision on spend) |
| 8 | Batch API (growth 1) for S baselines, T, G and J on the eval set; not for B's loop | high | M | M6 start (moved from M7) |
| 9 | Harder problem class (point 2): 2 of the 5 M6 seeds from MATH-500 or AIME-like, so GSM8K, the paper's costliest class (~90 reuses to break even, §3.6), doesn't decide the economics alone | high | S, plan change | M6 |
| 10 | Many seeds, one master cache (growth 5; §3.4) | critical for M6 | L | M6 (already planned) |
| 11 | Per-entry thresholds plus a minimum margin to the runner-up (gap "threshold as caches grow") | med–high | M | M6, with item 10 |
| 12 | Seed coverage (gap "does one seed cover its class"): G-generated variants, scored by false hits as well as passes | high | M | M6 (already planned; this sets the measure) |
| 13 | Judge independence (gap "is the judge independent"): replay the same recorded candidates through a judge on another model (e.g. Sonnet) and compare verdicts; this may also lower J's cost | medium | S | M6 ablation |
| 14 | Source of truth without a golden answer (point 4): e.g. two independent S solves must agree, or a person confirms | high before real traffic | M | Design at the end of M6, build in M7 (user's decision) |
| 15 | A way to retire a cache, e.g. an `arc cache rm` subcommand (gap "how does a cache age"); arrives with the clap switch (`PLAN.md:118`) | medium | S | M6 |
| 16 | A service agents can call, e.g. MCP or a local server (growth 3) | high | M | M7; needs 6 and 14 first |
| 17 | I1 regex fast path (growth 2): reuses item 2's re-render check as its round-trip test | medium | S–M | M7 |
| 18 | Learn from misses (growth 6) | medium | M | M7, after 16 |
| 19 | Small local T model (growth 4): an off-the-shelf ~1B model on candle, **no training**; needs JSON-constrained decoding written by us | medium | L | M7, if kept |
| 20 | B as an agent (growth 7), no model on a hit (growth 8, I4) | n/a | n/a | Unchanged user decisions: after the M5 live run, and after M6 numbers |
| 21 | Share caches (growth 9), domains beyond math (growth 10) | low for now | L | After M7 |

Not scheduled: the review's section 4 ("Limits"). Those are by design or covered by the rows
above.

## User's decisions
- 2026-11-25: "do the initial research on every gap stated and 'where the project can go next'
  bullet … rank them by effort and importance, and plan when they can be implemented."
- 2026-11-25: "the one thing I want you to skip is training our own model for T", so `docs/PLAN.md`
  M7's "T fine-tuning" is dropped from this roadmap.
- 2026-11-25: the user approved writing this proposal with the ranking and schedule above
  ("Yes, write it"). Everything in the table besides the T-training skip is the session's
  suggestion, not the user's decision. Items reserved for the user are listed in the header.

## Considered and rejected
- One proposal per item: 20 files for one review would scatter the ranking, which only makes
  sense as a whole. Items that grow into real designs (2, 14, 16) can get their own proposal or
  slice spec later.
- Batch API for builds: B's loop is sequential, and batch results take up to 24 h.
- Agent-callable service right after the MVP: every miss calls S on Opus, so with no source of
  truth (item 14) and no retention rule (item 6) it would spend budget and keep user data
  before either is designed.

## Open questions
- Item 19: the user skipped *training* a T model. Does an off-the-shelf local T stay in M7, or
  go too? (The session read the skip as training only; confirm with the user.)
- Item 2: exact re-render or normalised? The margin value comes from the dev-set calibration.
- Item 3: the stop-rule numbers are a starting guess; the manager may adjust them after the
  first live build.
- Item 7: whether a one-time budget raise for M6 is wanted (user).

## Draft acceptance criteria
- [ ] Items 2, 5 and 6 appear as acceptance criteria in the IS1–IS4 / `serve()` slice spec, with D-rows.
- [ ] Item 3: a live build reports tries per function and per-phase wall time, and the stop rule is recorded.
- [ ] Item 4's targets and item 7's evaluation sizing are recorded in `docs/PLAN.md` before M6 starts, with the user's answers.
- [ ] `docs/PLAN.md` M6 and M7 rows list items 8–18 (and 19 if kept), with M7's "T fine-tuning" removed.
- [ ] Each "user's decision" item has a row in `docs/owner-questions.md` or a recorded answer.

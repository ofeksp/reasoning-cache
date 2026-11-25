# Handoff: M5 / 07 tracing, build summary and stop rule (2026-11-25)

**Done:** M5/07, PR #180 (merged with this handoff). Decisions: D66.

## Next
1. **First live B build:** read the summary `arc build` prints to stderr (per function: attempt,
   id, outcome, tries; phase times; verdict). Exit 3 means a saved cache whose verdict is `stop`
   (a failed build exits 1 whatever its verdict; read the printed verdict). Then stop live builds
   and revisit B's prompt or the agentic-B proposal (PLAN roadmap item 3). `--trace info` (or
   `ARC_TRACE=info`) adds the span trail with busy/idle times; `debug` adds the
   `candidate_build`/`compile`/`run` spans.
2. **IS1–IS4 + `serve()` (M5/08):** adopt the same pattern: `tracing` spans with ids, counts,
   durations and fixed names only, model names through `arc_llm`'s checked label, async spans
   via `.instrument`, and carry span + dispatcher into `spawn_blocking` (see `implement.rs`
   `blocking`) or a scoped trace loses them. The CLI subscriber is per invocation
   (`arc-cli/src/trace.rs`), not global: a new subcommand runs under it the same way.
3. **Proposed Follow-up (A7):** spans inside `arc-host` for candidate compile (incl. the compile
   watchdog's wait) and component runs; today `arc-build` wraps those calls in `debug` spans.
   Target: next arc-host slice (with sysinfo).

## Gotchas
- **Flaky span capture under `cargo test`** (not nextest): with only one dispatcher registered,
  tracing caches per-callsite interest from whichever thread hits it first, so a scoped capture
  can miss events. The test helpers keep a second, never-default dispatcher alive; keep doing
  that in new capture tests.
- The summary stays empty until a model call is reserved (`BuildBudget::reached_a_call`), so a
  build refused before any call prints no summary.
- **The rule never stops a build.** The manager withdrew the mid-build early stop before merge:
  within one attempt at most one function fails (D52 h ends the attempt at the first
  `Exhausted`), so it only cancelled D52 h's retry. Both arms are judged at the end, over the
  functions of all attempts.
- GitHub returned 502s/GraphQL write errors during this slice: a push can leave the PR head
  stale (an empty commit re-triggered the sync) and reviewer comments can fail to post (the
  security round-2 result is in the lead's triage comment instead).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build -p arc-llm -p arc-cli -E 'test(/summary|trace|stop/)'
```

# Handoff: M5 / 09c Phase 3 seed render (2026-11-27)

**Done:** 09c, PR #225 (merged with this handoff). Decisions: D68 d (seed match: the template
rendered with the seed values must give back the raw query exactly, apart from trimmed ends;
Stage 2 tuples are witnesses only when they render it back too), D68 e (the fast accept is exact
apart from trimmed ends; amends D67 c).

**Peak context:** implementer r1 270k (handed off), r2 176k, r3 205k, r4 270k, r5 162k; lead 260k.

## Next
1. **M5/10 (showcase):** the seed must write its numbers in shortest form (`2.5`, not `2.50`;
   `1000`, not `1,000`) and have scalar values only, or Phase 3 refuses every template (D68 d;
   the line is in `docs/slices/M5/10-showcase.md` B2).
2. **Caches built before 09c** are not re-checked by the loader (D68 d). Rebuild any demo store
   built earlier.
3. Proposed deferrals (PR description, "Proposed deferrals"): `-{{1}}` over `-5` builds but never
   serves (next `arc-serve`/Phase 3 slice); `duplicate parameter description` quotes B's text
   unscanned (next `arc-build` phases slice); the renderer serialises nested strings before its
   cap check (next `render.rs` change).
4. The numeral tolerance the manager asked for (`2.50` seeding `2.5`) was tried and dropped: it
   reopens B1 when a number's spelling carries meaning (round-1 Codex #2; the spec's
   Alternatives). The safe variant needs an entry-record change.

## Gotchas
- Since D68 d, an entry's `tested` list is in practice only the seed tuple. D68 b's drop of a
  secret-flagged Stage 2 tuple is close to unreachable through a build. Only a unit test covers
  it.
- Many hand-written test fakes had sentinel templates that did not render back to their query.
  `test_support::seed_query` and `phases::tests::seed_of` build matching ones.
- The excerpts in the seed-match problem are budgeted by their escaped size, so the problem fits
  the 1 KiB minimum reply cap.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build seed && cargo nextest run -p arc-serve
```

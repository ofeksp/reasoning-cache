# Handoff: M5 / 08e1 serve model calls, dispatch, per-serve budget (2026-11-26)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** 08e1 (first half of 08e, split for the context budget), PR #213 (merged with this
handoff). Decision: D67 (d), 08e1's part; 08e2 completes it.

**Peak context:** implementer r1 265k (handed off at the threshold with tests only), r2 200k,
r3 267k, r4 187k; lead ~185k.

## Next
1. **08e2** (`serve()` wiring, spec "### 08e" Split paragraph; E1, E2 order, E7, tests (1)–(13)
   end to end). Build on the API as merged (PR #213, "Notes for the next implementer"):
   - `ServeBudget::new(cap, question, client, config)` prices and owns S's call; `send_source(self)`
     is the only way to send it (once).
   - The session executor must come from `ServeMeter::executor`; `dispatch(checked, library, env,
     &meter, &budget)` refuses any other and returns `Result<Result<_, Fallback>, ServeError>`.
   - The equivalence call takes the `Answered` it judges; the question lives in `Checked`.
   - `Fallback::detail` carries a `cache-fault` cause (escaped, ≤ 1 KiB) for 08f's log.
   - Security notes for 08e2 and 08g: report `MeterBusy` after a cancelled run clearly; escape
     model and guest text when printing (G2).
   - The run-cap-below-serve-cap and `ARC_RECORD` refusals at open are 08e2's (E1).
2. Follow-ups proposed in PR #213 for `docs/PLAN.md`:
   - a model refusal inside a primitive ends the serve with an error instead of going to S
     (accepted gap in D67 d). Needs `arc-host`'s `MeterTicket::settle` to carry the client error.
     Next slice touching arc-host LLM primitives.
   - `Phase::Equivalence` (errors labelled `Phase::Extraction { round: 0 }` today; `error.rs`).
   - Check whether `SourceAnswer.cost` can be zero when S's reply names an unpriced model.

## Gotchas
- 08e1 as first scoped (~350 lines) still cost the first implementer its whole budget on
  exploration. A fresh implementer briefed with the predecessor's API notes did the code in
  ~200k. Brief 08e2's implementer with the PR #213 notes, so it doesn't re-explore.
- A reviewer checked out the PR head inside the lead's worktree, which left the lead's branch
  detached. Brief reviewers to use only `scripts/review-copy`.
- Implementers that end their turn with `gate test` in the background lose the run (r4 did).
  Resume them per step 5 and insist on bounded foreground waits.
- `rt2_a_timed_out_primitive_ends_the_serve` depends on timing (an 800 ms delay against a
  100 ms timeout); watch it under load.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-serve
```

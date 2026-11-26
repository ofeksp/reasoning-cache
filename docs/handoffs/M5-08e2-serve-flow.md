# Handoff: M5 / 08e2 serve() wiring (2026-11-26)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** 08e2, PR #217 (merged with this handoff). 08e is complete (08e1 #213, 08e2 #217).
Decision: D67 (d), completed.

**Peak context:** implementer r1 ~280k, r2 ~290k, r3 ~85k; lead ~230k (it led 08e1 and 08e2).

## Next
1. **08f** (serve log): the spec's F1 now owns the T-refusal cost over-report (the per-role
   cost must be what the guard settled; needs `arc-build` `phases.rs`/`cost.rs`). Reviewer-rust
   (#217) found that `serve()`'s result doesn't fit the log yet: an error result drops IS1's
   numbers, the per-key scores are discarded, and `Hit` lacks per-role cost, model ids and check
   results. 08f reshapes it. `Fallback::detail` holds a `cache-fault` cause.
2. **08g** (CLI): G1 now owns the client/environment rule. Build the client and call `open`
   from the same environment, or add `LlmClient::is_recording()`/`run_cap()` in `arc-llm` and
   check the client itself. Escape every model and guest string (G2). `ServeError::Busy` gets
   its own message.
3. **Follow-up (proposed):** load a primitives cache once (needs a `CacheStore` API in
   `store.rs` to read the provenance first). Peak memory is already one load.

## Gotchas
- PR #217's description was overwritten with slice 09a's text by another lead's `gh pr edit`
  (the second time this happened, after #192). Brief every agent to check the title before
  `gh pr edit`. A script guard is worth considering.
- The real-store `open` tests (`crates/arc-serve/src/tests/serve/opened.rs`) save an empty
  cache with `CacheStore::save`, then add the entry and re-sign the manifest by hand. arc-build's
  `test_support` isn't public, and making it public needs `lib.rs` and `Cargo.toml`. A manifest
  format change must update that test's signing copy.
- `guests/seed-half` and `guests/lm-once` are test-only fixtures, the second for test (10).
- Timing-based tests: the Busy test (500 ms against a 2 s guest budget) and 08e1's
  `rt2_a_timed_out_primitive_ends_the_serve`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-serve
```

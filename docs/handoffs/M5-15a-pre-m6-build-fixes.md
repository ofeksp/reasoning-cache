# Handoff: M5 / 15a pre-M6 build fixes (2026-11-28)

**Done:** M5/15a, PR #269 (merged with this handoff). Decisions: D74 (a-c).

**Peak context** (`docs/ORCHESTRATION.md`, Context budget): implementer r1 280k, r2 131k, r3 110k;
lead 220k.

## Next
1. **Rebuild the container image after the merge, before the next live `arc build`.** The
   template's release profile now sets `overflow-checks = true`, so the image's inputs label
   changes and `arc build` refuses the old image as stale until `scripts/container-image` runs
   (nobody rebuilt the shared tag before merge: main's binary would have refused it). Then run
   the ignored real-engine test
   `cargo test -p arc-host --all-features --lib container::tests::real_engine -- --ignored --nocapture`
   (it includes `real_engine_a_candidates_integer_overflow_traps`).
2. **Manager decisions, escalated in the spec** (`docs/slices/M5/15a-pre-m6-build-fixes.md`):
   - The Phase 3 seed match (brief item 2) is not fixed: the requested equal-value
     normalisation reopens D68 d's recorded wrong hit. Options A (spelling-carrying slots,
     recommended, M6 before the GSM8K harness), B (keep exact, measure in M6), C (rejected).
     The PLAN Follow-ups row about D68 d stays open.
   - Stores built before D74 b keep wrapping integer arithmetic (Codex spec B1): options (i)
     record the guest profile in the manifest and refuse older stores (recommended, together
     with option A's manifest change), (ii) accept as a residual for the showcase caches.
3. No recorded request changed; no re-record is needed.

## Gotchas
- A library caller's live build now needs `FunctionBuildConfig::for_container`, then
  `ContainerBuild::check`, then `with_container`; `for_container` alone is refused (D74 a).
  M6's harness must do the same as `arc-cli`'s `live_build_config`.
- `Builder::implement` tests that need a paid fake B use a `#[cfg(test)]` seam; the
  production-build tests are `crates/arc-build/tests/paid_b_refusal.rs` and
  `paid_b_implement_refusal.rs`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build -p arc-host
```

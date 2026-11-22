# Handoff: M4 / 03c per-build cost cap, failed-candidate cleanup (2026-11-22)

**From:** M4 lead (subagent, slice 03c) **To:** next lead (via manager)

## Done
- 03c: PR #84, merged with this handoff. Spec `docs/slices/M4/03c-cost-cap.md` (amended in
  review round 1). Decision **D43** (proposed, M4/03c).

## Design (short; full text D43)
- `BuildBudget` (`crates/arc-build/src/cost.rs`): one per build, cap `max_build_cost`
  (`BuilderConfig`, default $10, zero and above `MONTHLY_CEILING` rejected). Every B and J call
  (`Asker::ask`, so format re-asks too) reserves `PriceTable::max_cost` (bundled table) before
  `LlmClient::complete`; check + reserve is one locked step. A reply settles at
  `PriceTable::cost` before it is inspected; any `LlmError` or a dropped call keeps the
  estimate. Saturating arithmetic. The M2 guard is still on every call; this cap only refuses
  more.
- `Builder::new` / `Judge::new` take the budget and reject a config whose `max_build_cost`
  differs from its cap (`ConfigError::BudgetCapMismatch`); `implement` refuses a judge whose
  budget is not the builder's. A refusal is `PhaseError`'s cost-cap variant /
  `ImplementError::CostCap`, never feedback to B.
- Cleanup: on every `implement` return path and on drop, component files this call built are
  removed unless accepted or in the library; a file that existed before (probe fails closed:
  only NotFound counts as absent) is kept; removal is best-effort.

## Review
- Round 1: 2 majors (re-asks unmetered by any test; cap had two sources of truth) plus minors
  (existence probe failed open, saturation and removal-continuation untested, docs claimed
  "every model call"); all fixed. Spec amended: drop-mid-build leftover (one file) and two
  builds on one `cache_dir` in one process are accepted bounds; Primitives calls out of scope.
- Round 2 (all four, money slice): minors only (saturation of `spent + reserved` with a
  reservation in flight; untested fail-closed probe, accepted); fixed in one lead-checked push.
- Size: about 350 production lines.

## Next
1. **04** (root Stage 1/2, entry points): route T's extraction calls through `BuildBudget`.
2. **06** must meter model calls a dispatched candidate makes through the caller's
   `Primitives` during Phase 5 (they go through the guard but not the build cap; until then the
   build's reported spend is a lower bound). 06's build report reads `spent`/`reserved`.
3. 05: the store owns any sweep of leftover `.wasm` files (drop mid-build, failed removals) and
   should give each build its own `cache_dir` or make cleanup library-aware across builds.

## Gotchas
- Unknown model IDs are now refused before sending: test fakes must use real IDs from
  `config/prices.toml` (e.g. `claude-haiku-5-5`).
- Each implement test environment needs its own `cache_dir`, or cleanup removes files that
  parallel tests share.
- Polling the PR head with `gh api .../git/ref/...` is refused by the worktree-isolation check
  (looks like git); `gh pr view <n> --json headRefOid` works.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-build
```

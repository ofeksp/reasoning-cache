# Handoff: M1 / 01-embedder (2026-11-20)

**From:** M1 lead (app session, worktree `m1-runtime-core-a5a4d9`) **To:** next lead (via manager)

## Done
- Specs: `docs/slices/M1/01..05` and decisions D6 (decided), D10–D13 (PR #3, merged).
- 01-embedder: `Embedder` trait, unit-norm `Embedding`, deterministic `FakeEmbedder` in
  `crates/arc-embed` (PR #5, merged at `d23d98e`, manager-approved).

## In flight
- 02-flat-index: implementer running; branch `m1/02-flat-index`, stacked on `m1/01-embedder`.
  Rebase onto `main` and retarget the PR to `main` (01 is merged now).

## Next
1. `docs/slices/M1/02-flat-index.md`: unblocks 03 and 05.
2. `03-value-and-layer.md` and `05-description-registry.md` in parallel after 02; then `04-context-stack.md`.

## Public API added (arc-embed root; modules are private)
- `Embedding::new(Vec<f32>) -> Result<Embedding, EmbedError>` (normalises; rejects empty/non-finite/zero),
  `as_slice`, `dim`, `dot` (cosine, clamped to [-1, 1], `DimensionMismatch` on mismatch).
- `trait Embedder: Send + Sync + Debug { fn dim(&self) -> usize; fn embed(&self, &[&str]) ->
  Result<Vec<Embedding>, EmbedError>; fn embed_one(&self, &str) -> ... }`. Sync and CPU-bound:
  async callers (M2/M5) wrap it in `spawn_blocking`. Empty input → empty output; outputs have
  length `dim()`.
- `FakeEmbedder::new(dim)` (1 ≤ dim ≤ `FakeEmbedder::MAX_DIM` = 65 536): FNV-1a feature hashing,
  case/order-insensitive. Use dim ≥ 64 in ranking tests (fewer bucket collisions).
- `EmbedError` (`#[non_exhaustive]`): `EmptyVector`, `NonFinite`, `ZeroNorm`,
  `DimensionMismatch { expected, got }`, `InvalidDimension(usize)`,
  `BadOutputCount { expected, got }`, `Backend(Box<dyn Error + Send + Sync>)` (helper
  `EmbedError::backend(msg)`; never put input text in it).

## Decisions made (and why)
- D6, D10–D13 (see ARCHITECTURE.md). Recorded? yes. Numbers ≥ D21 for any new M1 decision
  (D14–D20 were taken by M2/manager); check `main` before claiming.
- Accepted spec deviations in 01: `InvalidDimension` for dim 0 or > `MAX_DIM` (else
  `usize::MAX` panicked on first embed); texts whose tokens cancel to a zero vector fall back to the
  empty-text vector (keeps "embed never fails on valid input"); `embed_one` returns
  `BadOutputCount` instead of panicking. Recorded in ARCHITECTURE.md? no (slice-level detail).

## Coordination with M2
- M2's EmbeddingGemma ONNX backend should implement `Embedder` in a new module of `arc-embed`,
  not change the trait.
- Shared workspace deps: M1 added `thiserror = "2"`; slice 03 adds `serde_json = "1"` and internal
  `arc-embed`. If M2 adds the same, keep one line each, same major version.

## Gotchas
- The SubagentStop gate hook runs the script under `CLAUDE_PROJECT_DIR` (not the lead's worktree
  copy) but gates the **subagent's cwd**: verified with a probe implementer that left an unformatted
  line ("gate 'test' FAILED in …/worktrees/agent-…").
- clippy's `chunks_exact_with_const_size` rejects `chunks_exact(8)`; use `as_chunks::<8>()`.
- The ~400-line slice guideline counts production code; tests don't count.
- Merges need the manager's "approved" (CLAUDE.md, lead.md step 3).

## Resume
```sh
git fetch origin && git switch m1/02-flat-index
cargo nextest run -p arc-embed
```

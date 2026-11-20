# Handoff: M1 / 02-flat-index + 05-description-registry (2026-11-20)

**From:** M1 lead (app session, worktree `m1-runtime-core-a5a4d9`) **To:** next lead (via manager)

## Done
- 02-flat-index: `FlatIndex<K>` + `Hit` in `crates/arc-embed` (PR #10, merged at `2f2ddb9`).
- 05-description-registry: `DescriptionRegistry<T>` in `crates/arc-core` (PR #13, merged at `edbcd82`).
- Earlier: 01-embedder (PR #5), handoff `M1-01-embedder.md`.

## In flight
- 03-value-and-layer: PR #12, round-1 fixes done, rebasing onto main after #13 (both touch arc-core
  `lib.rs`/`Cargo.toml`). Needs a green CI re-run on main, then manager approval.
- 04-context-stack: implementer running on branch `m1/04-context-stack`, stacked on
  `m1/03-value-and-layer`; PR will be retargeted to main after #12 merges.

## Next
1. Merge #12 (after CI + approval), retarget slice 04 to main, review it.
2. Final M1 handoff with the public API for M2/M3.

## Public API added
**arc-embed** (`FlatIndex`, `Hit` at crate root):
- `FlatIndex::<K>::new(dim)`, `dim`, `len`, `is_empty`, `iter` (insertion order),
  `insert(key, Embedding) -> Result<(), EmbedError>` (`DimensionMismatch` on wrong dim; duplicate keys
  are the caller's concern), `remove_where(pred) -> usize` (order-preserving),
  `search(&q, k) -> Result<Vec<Hit>, _>` (score desc, ties by insertion order, len `min(k, len)`),
  `best(&q) -> Result<Option<Hit>, _>` (single pass, no allocation, earliest wins ties).
- `Hit<'a, K> { key: &K, score: f32, position: usize }`; `Copy` for every `K`.

**arc-core** (`DescriptionRegistry`, `Resolved`, `RegistryError` at crate root):
- `DescriptionRegistry::<T>::new(Arc<dyn Embedder>, min_score) -> Result<Self, RegistryError>`.
- `register(description, item)`, `resolve(query) -> Option<Resolved>` (best ≥ `min_score`),
  `search(query, k)` (top-k, no threshold), `get_exact`, `len`, `is_empty`, `iter`, `min_score`.
- `RegistryError` (`#[non_exhaustive]`): `Duplicate { description }`,
  `InvalidThreshold { min_score }`, `Embed(EmbedError)`.
- `register`/`resolve`/`search` block on the sync embedder (D10): use `spawn_blocking` from async.

## Spec deviations (code is authoritative; spec files were not edited)
- **Slice 05** (`docs/slices/M1/05-description-registry.md` still shows the old shape):
  - `new(..)` returns `Result<Self, RegistryError>` instead of `Self`, rejecting NaN or `min_score`
    outside [-1, 1] with the new `InvalidThreshold` variant. Reason: a NaN from config silently
    missed every `do`/IS1 lookup. Manager-confirmed.
  - Storage is `FlatIndex<(String, T)>` (payload in the index); the spec's separate `entries` vector
    was dropped so index and payload cannot desync.
  - `resolve`/`search` on an empty registry, and `search(_, 0)`, return without embedding.
- **Slice 02:** `Hit` has hand-written `Clone`/`Copy` (no `K: Copy` bound); `new(0)` is allowed and
  rejects every insert; scores are normalised `-0.0 → +0.0` before ranking (guard; `dot` can't
  produce -0.0 today).

## Follow-ups
- `FlatIndex::search`: bounded heap of size k instead of the O(N) scratch vector, if profiling
  shows large indexes with small k.
- Optional `indexmap` for O(1) exact lookup in registries/layers if they grow past ~10^4 entries.
- Callers that parse thresholds from config (M3/M5) get validation for free from
  `DescriptionRegistry::new` / `Context::new` (slice 04).

## Decisions
- None new. D10–D13 unchanged. Any new M1 decision uses **D23+** (D21/D22 claimed by M2 PRs #14/#7);
  tell the manager the number when claiming.

## Gotchas
- With ≤ 8 entries Rust's unstable sort/select falls back to (stable) insertion sort, so tie-order
  tests need many entries to detect an unstable comparator.
- Parallel slices 03 and 05 both edit arc-core `lib.rs`/`Cargo.toml`: the second to merge needs a
  rebase and a fresh CI run on main before approval.

## Resume
```sh
git fetch origin && git switch m1/03-value-and-layer   # or m1/04-context-stack
cargo nextest run -p arc-core
```

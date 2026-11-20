# Slice 02: flat cosine index (M1)

**Branch:** `m1/02-flat-index` **Depends on:** 01
**Reviewers:** spec, rust, tests

## Goal
A brute-force cosine-similarity index over `Embedding`s in `crates/arc-embed`, the CPU analogue of
the paper's FAISS flat index, used by context layers (slice 03) and registries (slice 05).

## Paper reference
§3.4 "Embedding and retrieval": FAISS flat index for CPU similarity lookup. Similarity = cosine
(D10; vectors are unit-norm so cosine = inner product).

## Design (binding)
- `crates/arc-embed/src/index.rs`:
  - `pub struct FlatIndex<K> { dim: usize, entries: Vec<(K, Embedding)> }` (fields private).
  - `FlatIndex::new(dim: usize) -> Self`; `dim()`, `len()`, `is_empty()`.
  - `insert(&mut self, key: K, embedding: Embedding) -> Result<(), EmbedError>`: appends;
    `DimensionMismatch` if `embedding.dim() != self.dim`. Duplicate keys are the caller's concern
    (layers and registries handle overwrite / rejection themselves).
  - `remove_where(&mut self, pred: impl FnMut(&K) -> bool) -> usize`: removes matching entries,
    keeps the relative order of the rest, returns how many were removed.
  - `search(&self, query: &Embedding, k: usize) -> Result<Vec<Hit<'_, K>>, EmbedError>`: the top
    `min(k, len)` entries by score, descending. **Ties broken by insertion order (earlier first)**,
    so results are deterministic. `k == 0` → empty. Dimension mismatch → error.
  - `best(&self, query) -> Result<Option<Hit<'_, K>>, EmbedError>` = `search(query, 1)` first.
  - `pub struct Hit<'a, K> { pub key: &'a K, pub score: f32, pub position: usize }` where
    `position` is the insertion index at search time. Derive `Debug, Clone, Copy` (bounds as needed).
  - `iter()` over `(&K, &Embedding)` in insertion order.
- Must not sort NaN-unsafely: use `f32::total_cmp` (scores are finite by the `Embedding` invariant).
- No new dependencies.

## Acceptance criteria
- [ ] `search` returns results in descending score order, length `min(k, len)`.
- [ ] Equal scores come back in insertion order (deterministic).
- [ ] Dimension mismatches on `insert` and `search` return `EmbedError::DimensionMismatch`.
- [ ] `best` on an empty index returns `Ok(None)`.
- [ ] `remove_where` removes exactly the matching entries and preserves order of the rest.
- [ ] Works with `FakeEmbedder` end to end: indexing three descriptions and querying a paraphrase
      returns the expected one first.
- [ ] Doc comments cite §3.4 and D10.

## Tests to add first
- `arc_embed::index::tests::search_orders_by_score_desc`
- `arc_embed::index::tests::ties_break_by_insertion_order`
- `arc_embed::index::tests::k_larger_than_len_and_k_zero`
- `arc_embed::index::tests::dimension_mismatch_is_error`
- `arc_embed::index::tests::best_on_empty_is_none`
- `arc_embed::index::tests::remove_where_preserves_order`
- `arc_embed::index::tests::fake_embedder_paraphrase_ranks_first`

## Out of scope
- Approximate search, persistence, SIMD, threshold logic (callers apply thresholds).

# Slice 05: description registry (M1)

**Branch:** `m1/05-description-registry` **Depends on:** 02 (parallel with 03/04)
**Reviewers:** spec, rust, tests

## Goal
A vector-indexed registry mapping natural-language descriptions to items, used for the function
registry (`do` resolves callees by description) and, later, the entry-point registry (IS1).

## Paper reference
§2.1: `do` "dispatches to the callee found by semantic search over the function registry". §2: an
ARC is "a set of semantic functions combined with a many-to-one map of problem instances to the
natural language descriptions". §2.2.1 Phase 5: the builder "searches the existing registry for
semantically equivalent functions" (needs top-k). §2.2.2 IS1: best match must exceed a configurable
threshold. Threshold, duplicates and ties are unspecified: see D13.

## Design (binding)
- `crates/arc-core/src/registry.rs`:
  - `pub struct DescriptionRegistry<T> { embedder: Arc<dyn Embedder>, min_score: f32,
    index: FlatIndex<usize>, entries: Vec<(String, T)> }` (fields private).
  - `new(embedder: Arc<dyn Embedder>, min_score: f32) -> Self`.
  - `register(&mut self, description: impl Into<String>, item: T) -> Result<(), RegistryError>`:
    `RegistryError::Duplicate { description }` if the exact description already exists (no
    silent overwrite); many descriptions may map to equal items (many-to-one).
  - `resolve(&self, query: &str) -> Result<Option<Resolved<'_, T>>, RegistryError>`: best entry
    with score ≥ `min_score`; ties → earlier registration.
    `Resolved<'a, T> { pub description: &'a str, pub item: &'a T, pub score: f32 }`.
  - `search(&self, query: &str, k: usize) -> Result<Vec<Resolved<'_, T>>, RegistryError>`: top-k
    with no threshold (for B's reuse check).
  - `get_exact(&self, description) -> Option<&T>`, `len`, `is_empty`, `iter()` in registration order,
    `min_score()`.
  - `#[derive(Debug, thiserror::Error)] #[non_exhaustive] pub enum RegistryError
    { Duplicate { description: String }, Embed(#[from] arc_embed::EmbedError) }`.
- Same embedder-held-as-`Arc<dyn Embedder>` pattern as `Context`.
- Re-export `DescriptionRegistry`, `Resolved`, `RegistryError` from the arc-core root.
- If slice 03 has not merged yet, this slice adds the `serde_json`-free subset of the deps it needs
  (`thiserror`, `arc-embed`); whichever merges second rebases and keeps one line per dep.

## Acceptance criteria
- [ ] `resolve` returns the semantically closest description's item above threshold, `None` below
      it and on an empty registry.
- [ ] Exact duplicate description → `Duplicate` error, registry unchanged.
- [ ] Many-to-one: two descriptions mapping to the same item both resolve.
- [ ] Ties resolve to the earlier registration.
- [ ] `search` returns up to k results, descending, ignoring the threshold.
- [ ] `register` embeds once per call; `resolve` embeds the query once (counting embedder).
- [ ] Doc comments cite §2, §2.1, §2.2.1, §2.2.2 and D13.

## Tests to add first
- `arc_core::registry::tests::resolve_finds_closest_above_threshold`
- `arc_core::registry::tests::resolve_below_threshold_or_empty_is_none`
- `arc_core::registry::tests::duplicate_description_rejected`
- `arc_core::registry::tests::many_to_one_mapping`
- `arc_core::registry::tests::ties_prefer_earlier_registration`
- `arc_core::registry::tests::search_top_k_ignores_threshold`
- `arc_core::registry::tests::embed_call_counts`

## Out of scope
- Persistence/serialisation of the registry, entry-point template handling (M4/M5), function
  execution (M3).

# Slice 03: Value type and memory layer (M1)

**Branch:** `m1/03-value-and-layer` **Depends on:** 02
**Reviewers:** spec, rust, tests

## Goal
Introduce the semantic-function value types (D6) and a single memory `Layer`: a vector store of
description → value entries with similarity lookup. Slice 04 stacks layers into a `Context`.

## Paper reference
§2.1: a semantic function is `f: Context → dict[str, Any]`, "a dictionary mapping natural-language
descriptions to values". Each memory layer is "backed by a CPU-powered vector store". `do` pushes a
layer "pre-populated with the given payloads" (description → value), and the callee "stores its
outputs into the same layer". Figure 2 also calls `load` on a returned output dict, which
`Layer::from_map` + `Layer::load` support. What a layer stores is unspecified: see D11.

## Design (binding)
- `crates/arc-core/src/value.rs`: `pub use serde_json::Value;` and
  `pub type Outputs = serde_json::Map<String, Value>;` (the `dict[str, Any]` a semantic function
  returns and a payload `do` receives). Doc comment cites §2.1 and D6.
- `crates/arc-core/src/layer.rs`:
  - `pub struct Layer` holding a `FlatIndex<usize>` over the embeddings of entry descriptions and a
    `Vec<Entry>` (`Entry { description: String, value: Value }`). Fields private.
  - `Layer::new(dim: usize) -> Self`.
  - `Layer::from_map(embedder: &dyn Embedder, map: &Outputs) -> Result<Self, ContextError>`:
    embeds all keys in **one** `embed` call (batch), inserts in map iteration order.
  - `store(&mut self, embedder: &dyn Embedder, description: &str, value: Value) -> Result<(), ContextError>`:
    if an entry with the **exact same description** exists, replace its value in place (no
    re-embedding, position unchanged); otherwise embed and append.
  - `get_exact(&self, description: &str) -> Option<&Value>`.
  - `load(&self, query: &Embedding, min_score: f32) -> Result<Option<LoadHit<'_>>, ContextError>`:
    the best entry by cosine score if `score >= min_score`, else `None`. Ties → earlier entry.
  - `LoadHit<'a> { pub description: &'a str, pub value: &'a Value, pub score: f32 }`.
  - `len`, `is_empty`, `iter()` over `(&str, &Value)` in insertion order, `into_outputs(self) -> Outputs`.
- `crates/arc-core/src/error.rs`: `#[derive(Debug, thiserror::Error)] #[non_exhaustive]
  pub enum ContextError` with `Embed(#[from] arc_embed::EmbedError)` and room for slice 04
  variants. Messages must not echo stored values.
- Deps: add `serde_json = "1"` and internal `arc-embed = { path = "crates/arc-embed" }` to root
  `[workspace.dependencies]`; arc-core uses `serde_json`, `thiserror`, `arc-embed` via `.workspace = true`.
- Record D6 as **decided** and add D11 (see `docs/ARCHITECTURE.md`) — already done in the specs PR;
  the implementer only cites them.

## Acceptance criteria
- [ ] `Value` / `Outputs` are re-exported from `arc_core` root.
- [ ] `from_map` embeds keys with a single `embed` call (verified with a counting fake embedder in
      the test) and preserves map order.
- [ ] `store` with an existing exact description replaces the value without growing the layer or
      calling the embedder.
- [ ] `load` returns the best-scoring entry above `min_score`; returns `None` below it and on an
      empty layer.
- [ ] Equal scores resolve to the earlier entry.
- [ ] Embedder dimension ≠ layer dimension surfaces as `ContextError::Embed(DimensionMismatch)`.
- [ ] Doc comments cite §2.1, D6, D11.

## Tests to add first
- `arc_core::layer::tests::from_map_batches_and_preserves_order`
- `arc_core::layer::tests::store_overwrites_exact_description`
- `arc_core::layer::tests::load_returns_best_match_above_threshold`
- `arc_core::layer::tests::load_below_threshold_or_empty_is_none`
- `arc_core::layer::tests::ties_prefer_earlier_entry`
- `arc_core::layer::tests::dimension_mismatch_is_error`
- `arc_core::layer::tests::into_outputs_round_trips`

## Out of scope
- The layer stack, push/pop, `Context::load` (slice 04). `d_type` coercion (M3, with `convert`).

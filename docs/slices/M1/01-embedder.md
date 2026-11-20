# Slice 01: embedder (M1)

**Branch:** `m1/01-embedder` **Depends on:** none
**Reviewers:** spec, rust, tests

## Goal
Define the `Embedder` trait, the `Embedding` vector type and a deterministic `FakeEmbedder` in
`crates/arc-embed`, so that everything above (layers, registries, IS1) and the real EmbeddingGemma
backend (M2) share one interface.

## Paper reference
§2.1: each memory layer is "backed by a CPU-powered vector store using a small semantic embedding
model". §3.4: EmbeddingGemma, 768-d. The paper does not specify normalisation or the similarity
measure for the index; see Decision D10.

## Design (binding)
- `crates/arc-embed/src/embedder.rs`:
  - `pub struct Embedding(Vec<f32>)` (private field). Invariant: non-empty, all finite, L2 norm 1
    (within 1e-4). `Embedding::new(Vec<f32>) -> Result<Self, EmbedError>` normalises; rejects empty,
    non-finite, or zero-norm input. `as_slice(&self) -> &[f32]`, `dim(&self) -> usize`,
    `dot(&self, other: &Embedding) -> Result<f32, EmbedError>` (cosine, since both are unit;
    `DimensionMismatch` on different dims). Derive `Debug, Clone, PartialEq`.
  - `pub trait Embedder: Send + Sync + std::fmt::Debug` with
    `fn dim(&self) -> usize;` and
    `fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError>;` (one output per input,
    same order; every output has length `dim()`). Provided method
    `fn embed_one(&self, text: &str) -> Result<Embedding, EmbedError>`. Must be object-safe
    (`Arc<dyn Embedder>` is how arc-core holds it).
  - `#[derive(Debug, thiserror::Error)] #[non_exhaustive] pub enum EmbedError` with at least
    `EmptyVector`, `NonFinite`, `ZeroNorm`, `DimensionMismatch { expected: usize, got: usize }`,
    `Backend(String)` (for M2's ONNX errors). Error messages never include input text in full
    (input may be user data); length/counts are fine.
- `crates/arc-embed/src/fake.rs`: `pub struct FakeEmbedder { dim: usize }`,
  `FakeEmbedder::new(dim) -> Result<Self, EmbedError>` (dim ≥ 1). Feature hashing:
  lowercase, split on non-alphanumeric chars, for each token hash with a hand-written FNV-1a 64
  (not `DefaultHasher`, which is not stable across Rust releases) to a bucket and a sign, add ±1.
  Then normalise via `Embedding::new`. Text with no tokens (empty / only punctuation) maps to a
  fixed unit vector (e.g. bucket 0 = 1.0) so `embed` never fails on valid input.
  Consequences tests rely on: identical text → identical vector; same words in a different order
  or case → identical vector; texts sharing more words → higher similarity.
- Keep the existing `EMBEDDING_DIM` and `cosine_similarity` in `lib.rs` (re-export new items from
  the crate root).
- Add `thiserror = "2"` to root `[workspace.dependencies]`; `thiserror.workspace = true` in arc-embed.

## Acceptance criteria
- [ ] `Embedding::new` normalises to unit length and rejects empty / NaN / inf / zero vectors with
      the matching `EmbedError` variant.
- [ ] `Embedding::dot` returns cosine similarity and errors on dimension mismatch.
- [ ] `Embedder` is object-safe; `Arc<dyn Embedder>` compiles and is `Send + Sync`.
- [ ] `FakeEmbedder` is deterministic across calls and instances, order- and case-insensitive,
      and returns vectors of length `dim`.
- [ ] `FakeEmbedder` ranks "the length of the side" closer to "side length" than to
      "number of apples" (shared-token property).
- [ ] Empty and punctuation-only input embed successfully to a unit vector.
- [ ] Golden test: the fake's output for a fixed string and dim is pinned (first few components),
      so an accidental hash change fails CI.
- [ ] Doc comments cite §2.1 / §3.4 and D10.

## Tests to add first
- `arc_embed::embedder::tests::new_normalises_to_unit_length`
- `arc_embed::embedder::tests::new_rejects_empty_nonfinite_and_zero`
- `arc_embed::embedder::tests::dot_is_cosine_and_checks_dims`
- `arc_embed::embedder::tests::dyn_embedder_is_send_sync` (compile-time assertion)
- `arc_embed::fake::tests::deterministic_across_instances`
- `arc_embed::fake::tests::order_and_case_insensitive`
- `arc_embed::fake::tests::shared_tokens_increase_similarity`
- `arc_embed::fake::tests::empty_and_punctuation_input_ok`
- `arc_embed::fake::tests::golden_vector_is_stable`
- `arc_embed::fake::tests::embed_preserves_order_and_count`

## Out of scope
- EmbeddingGemma / ONNX backend (M2). Vector index (slice 02). Matryoshka truncation.

# Slice 06: onnx-embedder (M2)

**Branch:** `m2/06-onnx-embedder` **Depends on:** M1 slice 01 (`Embedder` trait) merged to `main`
**Reviewers:** spec, rust, tests, security

## Goal
An EmbeddingGemma 2 backend for M1's `arc_embed::Embedder` trait, running in-process on CPU
via ONNX Runtime (D3). Implements the trait; does not change it.

## Paper reference
§2.2.2 / §3.4: EmbeddingGemma (768-d) for entry-point and description matching (IS1, `load`).
D3 and "D3 notes" in `docs/ARCHITECTURE.md`.

## Design
New module `crates/arc-embed/src/gemma.rs`, behind a cargo feature `onnx` (off by default so
`gate test` stays fast and offline; CI builds `--all-features`, so it must compile there).
- `ort` crate (check current version and that `cargo deny` passes; prefer the
  `load-dynamic` feature or document the runtime download per D3 notes) + `tokenizers`
  (rustls only, no `onig` if it pulls C deps that break deny; check).
- `GemmaEmbedder::from_dir(models/embeddinggemma-2/)` loads `model.onnx` + `tokenizer.json`.
  **No automatic download in library code.** A separate `scripts/fetch-model.sh` (or an
  `arc` CLI subcommand later) downloads into `models/` (gitignored) from the official
  source over HTTPS with a pinned SHA-256; the library only verifies the checksum.
- Task prompts: EmbeddingGemma expects task prefixes (query vs document). Make the prefix
  configurable per call site (`EmbedPurpose::{Query, Document}`), defaults from the model
  card. Record the choice as a decision.
- Output: mean-pooled/normalised per the model card, Matryoshka truncation to the configured
  dim (768 default, D3), returned as M1's `Embedding` (L2-normalised).
- Real-model tests `#[ignore = "needs model weights in models/"]`; unit tests cover config,
  checksum mismatch, missing files (no weights needed).

## Acceptance criteria
- [ ] Implements M1's `Embedder` unchanged; `dim()` = configured dim.
- [ ] Missing model dir / bad checksum → `EmbedError`, no panic, no download.
- [ ] Feature `onnx` off by default; `cargo deny` passes with it on.
- [ ] Ignored real-model test: two paraphrases score higher cosine than an unrelated pair.
- [ ] Decision recorded (task prefixes, pooling, dim) in `docs/ARCHITECTURE.md`.

## Tests to add first
- `arc_embed::gemma::tests::missing_model_dir_is_an_error`
- `arc_embed::gemma::tests::checksum_mismatch_is_an_error`
- `arc_embed::gemma::tests::truncation_dim_is_configurable`
- `arc_embed::gemma::tests::paraphrases_closer_than_unrelated` (ignored)

## Out of scope
- Vector index (M1), GPU, batching beyond what the trait offers.

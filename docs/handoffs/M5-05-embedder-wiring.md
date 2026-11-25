# Handoff: M5 / 05 embedder wiring (2026-11-25)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** slice 05: PR a (`arc-embed`) #160, merged; PR b (`arc-cli`) #163. Decision: D63.
Spec `docs/slices/M5/05-embedder-wiring.md` covers both PRs (brief, both drafts, amendments).
`arc build` now embeds with EmbeddingGemma v1 live (`--embedder gemma`, the default) and with
recorded real vectors on replay (`recorded`, the default with `--replay`); the fake has no CLI
spelling. `gemma` is a default `arc-cli` feature, target-gated off aarch64 Linux.

## Next
1. IS1–IS4 / `serve()`: embed with the same `arc-cli` embedder setup (`crates/arc-cli/src/embedder.rs`),
   log top-2 scores against the profile id; record the profile in the signed manifest
   (accepted follow-up) and refuse a load under another profile.
2. Dev-set calibration and `e2e_mvp`: record their query texts with `RecordingEmbedder`
   (replayed run, real weights) into the fixture's `embeddings/`; `do`/`load` at 0.5 can
   resolve paraphrases (accepted follow-up).
3. The guest embedding bound is 02b's (D60 e, `max_embed_text_bytes`, `max_embed_time`); worst
   case measured here: one 2048-token text 1.38–1.66 s in release (PR #160 comment 7147489506).

## Gotchas
- A live build's recorder is write-only (refuses a non-empty `--record-embeddings` dir, never
  reads records); only replayed recording reuses records (spec (f) amendment, round-2 triage).
- macOS extended ACLs on a records directory are not checked (residual in D63; no `unsafe` FFI);
  they only matter for replayed recording, at replay-directory trust.
- `gate-linux` (aarch64 VM) is broken for `--all-features` by candle's `gemm-f16` (follow-up).
- My lead worktree was found detached at the implementer's head once (after round 2); check
  `git status` before committing.
- Records are not secret-free (unsalted hash names, invertible vectors): record only committed
  test inputs.
- `gate` runs `--all-features` only; the featureless `arc-embed` tests were run by hand.

## Regenerating the committed embedding records (PR b, B9)
After a change that moves vectors (a new profile) or the texts a build embeds, regenerate
`crates/arc-cli/tests/fixtures/build/embeddings/` with the real weights (no API call):
```sh
ARC_GEMMA_DIR=<repo>/models/embeddinggemma-300m \
  cargo test --release -p arc-cli --test regenerate_embeddings -- --ignored --nocapture
```
It runs `arc build --replay <committed fixtures> --embedder gemma --record-embeddings <empty
dir>` on the three inputs into a fresh store, compares with the committed records (cosine
≥ 0.9999), and prints where it kept the new records; copy that directory over `embeddings/`.
Regenerating the LLM fixtures (`build::tests::fixtures::regenerate_the_committed_build_fixtures`)
replaces the whole directory, so run this after it.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-embed -p arc-cli --all-features
ARC_GEMMA_DIR=<repo>/models/embeddinggemma-300m cargo test --release -p arc-embed --features gemma -- --ignored --nocapture real_
```

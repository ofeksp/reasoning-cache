# Handoff: M5 / 05 embedder wiring, PR a (2026-11-25)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** slice 05 PR a (`arc-embed`), PR #160. Decision: D63 (PR a parts). Spec
`docs/slices/M5/05-embedder-wiring.md` covers both PRs; brief and both drafts recorded there.

## In flight
- **PR b (`arc-cli`) not started.** It waits for the manager's word that 02b (PR #159) has
  merged (02b edits `arc-cli` `build.rs`, `args.rs`, `build/tests/guards.rs`). Criteria B1–B10,
  files listed in the spec. Branch `m5/05b-embedder-cli` from `main` after PR a merges.
- **Guest embedding bound is 02b's** (manager, 2026-11-25): per-call text cap tied to the model
  context and embedding wall time counted against the guest's D29 deadline. 05 relies on it.
  Measured with the real model (release, Apple M-series, 12 threads; PR comment 7147489506): one
  2048-token text alone 1.38–1.66 s (1.84–2.14 s under load); a batch of 8 such texts 12.85 s
  (~1.6 s per text, batching saves nothing at that length).

## Next
1. PR b: use `RecordingEmbedder::gemma` (the only public recorder constructor; it takes the
   profile from the loaded `GemmaEmbedder`), `RecordedEmbedder` for `--embedder recorded`,
   `GemmaConfig::pinned()` for the weights. The CLI must never call `with_checksum_file` or
   `with_sha256` (they can still override pins; security r1 info). Create the
   `--record-embeddings` directory if missing (the library requires it to exist). Committed
   fixtures: generate `embeddings/` with the B9 command into an empty directory.
2. Follow-ups accepted by the manager (PLAN): embedder profile in the signed manifest (first
   IS/`serve()` slice); `do`/`load` at 0.5 can resolve paraphrases (calibration slice); kitoken
   pin closed here.

## Gotchas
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
cargo nextest run -p arc-embed --all-features
ARC_GEMMA_DIR=<repo>/models/embeddinggemma-300m cargo test --release -p arc-embed --features gemma -- --ignored --nocapture real_
```

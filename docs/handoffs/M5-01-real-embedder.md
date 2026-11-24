# Handoff: M5 / 01 real embedder (2026-11-24)

**Done (offline part):** slice 01, PR #145. Decision: D59. EmbeddingGemma v1 on candle behind
`arc-embed`'s `gemma` feature; ONNX backend removed. Reviews: round 1 (tests, rust, security,
spec, Codex) and round 2 (all four) are clean at `02b4882`; the round-2 cleanup at `acc2941` was
checked by the lead. Triage: PR comment 7132125824.

## In flight
- **Real-weight evidence is blocked on the Hugging Face token** (401 on `whoami-v2`; the
  `HF_TOKEN` in `.env` is 74 characters, probably pasted twice; PR comment 7130960009). The
  manager was told. Still open: A16 (real-weight run output), the A17 fixture generation and
  commit, and the real halves of A8 (model-card parity) and A10. The ignored tests and the
  fixture script (`scripts/embedding-reference/make_fixture.py`, hash-pinned requirements, venv
  outside the repo) are committed and compile.
- To finish once the token works:
  1. `scripts/fetch-model.sh` with `.env` loaded (never echo it). This also checks the four LFS
     pins against real bytes for the first time.
  2. Run `make_fixture.py` from the venv and commit the fixture chunks.
  3. Run the ignored tests in release (`cargo nextest run -p arc-embed --features gemma --release
     --run-ignored only`) and paste the output in the PR.
  4. Run round 2 again for reviewer-tests and reviewer-spec on the fixture only.
- **Open question:** if `real_fixture_token_ids` fails only on `<start_of_turn>`-style texts,
  that is spec-review m6: the token is not marked special in v1's `tokenizer.json`. Then fix the
  fixture's list of literal texts, not the Rust tokenizer.

## M5/01b: real weights (PR #148)
- `scripts/fetch-model.sh` with the fixed token verified all eight pins, including the four LFS
  digests and the four reconstructed small configs, against real bytes.
- `make_fixture.py` wrote the A17 fixture from `models/` in about 19 s (197 texts with the review-round `<unk>` and `<end_of_turn>` texts, 4.9 MB, files
  under 1 MB).
- Two bugs found by the real weights, fixed with offline tests:
  `<image_soft_token>` (special, id 262144) was past the 262,144-row table and failed every load;
  kitoken split text at literal `<bos>`/`<eos>`/`<pad>`/`<start_of_turn>`, so 9 of 10
  literal-special texts got other ids than Hugging Face. `<start_of_turn>` is special in v1, so
  spec-review m6 did not apply.
- Measured (release, Apple M-series): card scores 0.30082 / 0.63610 / 0.49270 / 0.48888 (max
  diff 3.0e-4, same order), top-2 margin 0.1434; load 1.07 s; card query + 4 documents ~160 ms;
  197 texts ~40 s; ids 197/197; final cosine, Matryoshka 512/256/128 worst 1.000000; top-1
  197/197; batched vs alone 1.0000000.
- **Open:** the per-layer 1e-4 absolute tolerance is not reachable in f32 (residual stream up to
  1.2e5; diffs 1.8e-4 to 7.4e-2, relative at most 1.0e-6). Waiting for the manager; the threshold
  is unchanged, so `real_fixture_vectors_and_layers` fails on that check alone.

## Next
1. Wire the real embedder into `arc` (arc-cli) and `arc-build`, after M4/15b merges. `embed` is
   CPU-bound and blocking, so async callers use `spawn_blocking`.
2. Follow-ups, not in this slice:
   - `CLAUDE.md` layout line still says the ONNX loader is disabled (manager).
   - `.env.example` still describes EmbeddingGemma 2 (agents here can't open `.env*`).
   - `.gitignore` still lists `*.onnx`.
   - The local gate doesn't check the cargo-deny version (security n6; fails closed).
   - D59 records a directory-rename race during load as a residual; integrity is unaffected.

## Gotchas
- Reviewers spawned without isolation once ran `git checkout` in the lead's worktree and left it
  detached; tell them explicitly to use `scripts/review-copy`.
- candle-core 0.11.1 pulls in `tokenizers`, `zip`, `memmap2` and `gemm` unconditionally (about
  900 Cargo.lock lines). We use `load_buffer` on verified bytes, never mmap.
- The pre-commit end-of-file hook would rewrite the committed config JSONs and break their pins;
  `.pre-commit-config.yaml` excludes them.
- The large-file hook rejects files over 1 MB, so the fixture is split into chunks.

## Resume
```sh
git fetch origin && git switch --detach origin/m5/01-real-embedder
cargo nextest run -p arc-embed --features gemma
```

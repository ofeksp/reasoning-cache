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

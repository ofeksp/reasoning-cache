# Handoff: M5 / 01 real embedder (2026-11-24)

**Done (offline part):** slice 01, PR #145. Decision: D59. EmbeddingGemma v1 on candle behind
`arc-embed`'s `gemma` feature; ONNX backend removed. Reviews: round 1 (tests, rust, security,
spec, Codex) and round 2 (all four) are clean at `02b4882`; the round-2 cleanup at `acc2941` was
checked by the lead. Triage: PR comment 7132125824.

## In flight
- The real-weight part (M5/01b, PR #148) is done apart from the per-layer tolerance
  decision below. The token works; the 01 blocker is gone.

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
- **Decided (manager, option a):** the per-layer 1e-4 absolute tolerance is not reachable in f32
  (residual stream up to 1.2e5, one f32 step 7.8e-3 there; diffs 1.8e-4 to 7.4e-2, worst relative
  1.0e-6), so the bound is now max abs diff ≤ 1e-5 × the state's max |ref| for every traced state
  (the long text's layer 0 included); the final norm keeps 1e-4 absolute. Recorded in D59 as an
  amendment to the D33 notes. All five real-weight tests pass.

## Next
1. Wire the real embedder into `arc` (arc-cli) and `arc-build`, after M4/15b merges. `embed` is
   CPU-bound and blocking, so async callers use `spawn_blocking`.
2. Follow-ups, not in this slice:
   - `CLAUDE.md` layout line still says the ONNX loader is disabled (manager).
   - `.env.example` still describes EmbeddingGemma 2 (agents here can't open `.env*`).
   - `.gitignore` still lists `*.onnx`.
   - The local gate doesn't check the cargo-deny version (security n6; fails closed).
   - D59 records a directory-rename race during load as a residual; integrity is unaffected.
   - Pin `kitoken` to an exact version (`=0.11.1`): the D21 guard relies on its internals
     (#148 security nit; root `Cargo.toml`, left out while M4/15b merged).
   - `id_bound` could read kitoken's parsed specials instead of the raw JSON (#148 rust nit;
     declined for now, see PR comment).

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
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-embed --features gemma
```

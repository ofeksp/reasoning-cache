# Slice 01: real embedder, EmbeddingGemma v1 on candle (M5)

**Branch:** `m5/01-real-embedder` **Depends on:** none (runs in parallel with M4/15b, which owns
`arc-build`, `arc-core`, `arc-cli` and `arc-llm`; this slice edits none of them)
**Classification:** code; paper semantics: yes (§3.4 embedder, used by §2.1 `load` and §2.2.2
IS1); sandbox, generated code, network, secrets, money or `unsafe`: yes (secrets and network:
`scripts/fetch-model.sh` sends `HF_TOKEN`; untrusted-file loading; a `deny.toml` advisory ignore)
**Reviewers:** tests, rust, security, spec, codex
**Size:** about 500 production lines (Gemma 3 text encoder about 300, loader and config changes
about 150, fetch script and pins about 50), less the ONNX code it deletes. Over the 400 target: the
encoder is only testable with its loader, and the parity test needs both, so the split would leave
a half that cannot be checked.

**One-way door:** no. No WIT or on-disk format of ours changes (the checksum file keeps its
`sha256sum` format), and no "open" decision is touched: D33 (user, 2026-11-20) fixed the model,
the runtime, the safe loaders, the tokenizer and the `paste` ignore. The file-loading trust
boundary already exists (D3 notes) and is narrowed here (pinned revision, every file hashed);
the security reviewer covers it.

## Goal
`arc_embed::GemmaEmbedder` works: it embeds text with EmbeddingGemma v1
(`google/embeddinggemma-300m`) in-process on the CPU with `candle`, from model files that are
pinned and verified before anything is parsed, and matches the model card's reference output. The
disabled ONNX backend (D3, D49 a) is removed. The default build, CI and every gate stay offline
and need no weights.

## Paper reference
§3.4 (EmbeddingGemma embeddings, FAISS flat index on CPU), used by §2.1 (`load` over memory
layers and registries) and §2.2.2 (IS1: embed the incoming problem, match it against the problem
templates). Each public item of the backend cites the section it serves in its doc comment.

## Binding inputs
- D33 (user, 2026-11-20) and "D33 notes": v1 on candle 0.11.x (`default-features = false`, CPU
  only); safetensors only through candle's safe buffered/slice loaders, never the `unsafe` mmap
  loader; tokenizer stays `kitoken` with the D21 literal-special-token rule; symmetric
  sentence-similarity prompt by default; 768-d with Matryoshka 512/256/128; no float16; the
  carry-over loader rules (pinned SHA-256 of every file, read once and loaded from the same
  bytes, non-blocking open plus a regular-file check through the handle, the D49 e bounded prefix
  copy, weights only in `models/`, no download from the library).
- Q1 (answered 2026-11-24): the Gemma terms are accepted, `HF_TOKEN` is in `.env`, the ~1.2 GB
  download into `models/` is approved. The token is never printed, logged, committed or written
  anywhere but `.env`. An auth failure stops the slice (the lead tells the manager); nobody asks
  the user for the token.
- M5 spec decisions (user, 2026-11-24): IS1 will log the top-2 scores and their margin, and its
  threshold is calibrated later on a dev set. This slice chooses **no** IS1 threshold default and
  changes no threshold (D8, D12 stay as they are).
- The pinned revision is `57c266a740f537b4dc058e1b0cda161fd15afa75` (the repo's `main` on
  2026-11-24, from the Hugging Face API). Its Git LFS SHA-256 digests, which the pinned digests of
  these files must equal:
  - `model.safetensors` (1,211,486,072 bytes): `cbf5a78393b6a033e0b8a63a57549964f7ed5c6fbeb4ba0694214f36123f2fd2`
  - `2_Dense/model.safetensors` (9,437,272): `c327f2acb00149676ade24a75e11eb6ebbd367f9ee050267ba56829d2979f702`
  - `3_Dense/model.safetensors` (9,437,272): `ffb6cc5162e11e2ce6bc2367e121ee3bbbc4e82e1ee26826bd7573d4948d81b8`
  - `tokenizer.json` (33,385,008): `6852f8d561078cc0cebe70ca03c5bfdd0d60a45f9d2e0e1e4cc05b68e9ec329e`
  Small non-LFS files the backend reads (for example `config.json`, `1_Pooling/config.json`) are
  pinned with the digest of the bytes downloaded from that same revision.

## Acceptance criteria
State of the default build:
- [ ] A1. `cargo build`, `scripts/gate test` and `scripts/gate full` pass on a machine with no
  `models/` directory and no network. Tests that need the real weights are `#[ignore = "..."]`
  with a reason that names `scripts/fetch-model.sh`; nothing in the default test run reads
  `models/` or `.env`.
- [ ] A2. The ONNX backend is gone: no `onnx` feature, no `ort` dependency (workspace or crate),
  no `BackendDisabled` path for the real backend. The backend sits behind one cargo feature of
  `arc-embed` (off by default, so crates that do not ask for it do not build candle); the gates'
  `--all-features` runs compile, lint and test it.

Loading (§3.4; D33 notes):
- [ ] A3. `GemmaEmbedder::from_dir(dir, config)` loads only when every file it reads is pinned in
  the config and its SHA-256 matches, and the directory holds no other regular file (`*.part`
  ignored, as today). A missing pin, a digest mismatch, an unpinned extra file, a missing file, a
  non-regular file (FIFO, directory, device) and a file over `max_file_bytes` are each a typed
  error naming the file, returned before any model bytes are parsed. A FIFO in the directory does
  not block the loader (the test returns, it does not hang).
- [ ] A4. Each model file is opened once and the bytes that were hashed are the bytes that are
  parsed; no path is re-opened after its digest check, and the safetensors are loaded through
  candle's safe buffered/slice loaders (no `unsafe`, no mmap).
- [ ] A5. `config/embeddinggemma-300m.sha256` pins every file the backend reads, at the revision
  above; the LFS digests equal those listed in Binding inputs. `scripts/fetch-model.sh` downloads
  exactly those files from that revision by default (a 40-hex revision is still required for any
  other one), verifies them before moving them into place, and keeps the token off argv and out
  of every output. The old EmbeddingGemma 2 pins and file list are removed.
- [ ] A6. `GemmaConfig::with_checksum_file` reads at most a fixed small cap (for example 1 MiB),
  through a non-blocking open with a regular-file check; an oversized file or a FIFO is an error
  and does not block (M4/12 residual).
- [ ] A7. The model's architecture values (layers, heads, head dim, hidden size, sliding window,
  RoPE bases, vocabulary, max positions, Dense shapes, pooling mode) come from the pinned
  configuration files and tensor shapes, and anything the backend does not implement (an unknown
  pooling mode, `include_prompt` other than the supported value, a tensor with an unexpected
  name, shape or dtype, float16 weights) is an error at load, not silently ignored.

Embedding (§3.4, §2.1, §2.2.2; D10, D21):
- [ ] A8. Parity with the model card (real weights, `#[ignore]`): with the card's asymmetric
  prompts (`task: search result | query: ` for the query, `title: none | text: ` for documents),
  the card's query "Which planet is known as the Red Planet?" against its four documents gives
  cosine scores within 2e-3 of `[0.3011, 0.6359, 0.4930, 0.4889]` and in the same order. The test
  prints the four scores and the top-2 margin.
- [ ] A9. Output vectors are L2-normalised `Embedding`s of the configured dimension; Matryoshka
  512/256/128 truncates the 768-d vector and then normalises (D21), so the truncated vector equals
  the normalised prefix of the full one.
- [ ] A10. Batching and padding do not change results: a text embedded alone and inside a batch of
  texts of different lengths gives vectors whose cosine is at least 0.99999; repeating the same
  call gives bit-identical vectors. Shown on a small model offline, and on the real weights in an
  ignored test.
- [ ] A11. The existing limits keep their meaning, with the model's own maximum: a text longer than
  `max_tokens` is truncated (default and cap = the pinned config's max positions, 2048 for v1); a
  batch over `max_batch` is an error; sub-batches stay within `max_batch_tokens` padded tokens;
  the D49 e bounded prefix copy holds; literal `<bos>`/`<eos>`/`<pad>` in input are plain text
  (D21).
- [ ] A12. The default prompt for both purposes is the symmetric `task: sentence similarity |
  query: ` (D21); prefixes stay configurable per purpose.
- [ ] A13. IS1 hook: the similarity API returns scores, not only hit or miss. A test shows that
  `FlatIndex::search(query, 2)` returns the two best scores in descending order, from which the
  top-2 margin follows; no new API is needed if the existing one already does this.

Supply chain and docs:
- [ ] A14. `cargo deny check` passes with the candle tree: at most the one reviewed `paste` ignore
  that D33 notes allow (RUSTSEC-2024-0436, reason and review date), `unmaintained = "all"` set
  explicitly, and any new license only if already on the allow list or justified in the PR. The
  workspace floor `url = "2.5.9"` is raised (M4/12 residual). New dependencies are declared in
  `[workspace.dependencies]`.
- [ ] A15. `docs/ARCHITECTURE.md`: a D59 row records this slice's choices (feature name, pinned
  revision and file set, pooling and Dense head, max tokens, parity tolerance, offline test
  model, ONNX removal); D21, "D3 notes", "D33 notes", the arc-embed layout line and the crate
  description say v1 on candle where they still say EmbeddingGemma 2 or ONNX; D3's ONNX-only
  rules are marked as no longer applying.
- [ ] A16. Real-weight evidence: the implementer downloads the weights with
  `scripts/fetch-model.sh` (token from `.env`, never echoed), runs the ignored real-weight tests,
  and pastes their command and output (scores, margin, timings) into a PR comment. An auth
  failure is reported, not worked around.

## Bounds
- Model file reads: bounded by `max_file_bytes` per file (default 8 GiB) and by the pinned file
  set (no unpinned file is read); tested by A3's oversize and extra-file tests.
- Checksum file read: bounded by its fixed cap; tested by A6.
- Per-call compute and memory: bounded by `max_batch`, `max_tokens` and `max_batch_tokens`
  (activation memory per sub-batch); tested by A11's tests on the small model.
- Peak load memory (file bytes plus tensors, about twice the 1.2 GB weights while loading): bounded
  by the pinned file sizes; not separately tested.

## Validation rules for model output
n/a (no LLM output is parsed). Untrusted-file rules for the model directory are A3, A4 and A7.

## Tests to add first
Binding tests are mutation-confirmed (`scripts/mutants`, or a hand-made mutant shown in the PR).
Names are indicative; the behaviour is binding.
- Offline (default run): a tiny Gemma 3 encoder (a few layers, small hidden size, deterministic
  weights) written as safetensors plus configs into a private 0700 temp dir, with its digests
  pinned, so the real load and forward paths run without the weights:
  - load succeeds; each A3 refusal (missing pin, mismatch, extra file, missing file, FIFO,
    directory, oversize) returns its error before parsing;
  - A7 refusals (unknown pooling, wrong tensor shape or dtype, float16);
  - A9 normalisation and Matryoshka prefix rule; A10 batch/padding invariance and repeatability;
  - A11 truncation, batch cap, sub-batch budget, literal special tokens;
  - a reference check of the forward pass on the tiny model against values computed independently
    in the test (for example one attention layer or the pooling + Dense head by hand), so a wrong
    mask, window, RoPE base or norm in the encoder fails offline, not only in the ignored test.
- `with_checksum_file` cap and FIFO tests (A6).
- `FlatIndex` top-2 score test (A13), if none exists.
- Ignored, real weights: A8 parity; A10 on the real model; a smoke test that one load embeds two
  related and one unrelated sentence with the related pair scoring highest, printing all scores.

## Platform-specific tests
None. candle runs on the CPU in pure Rust; the non-blocking open is Unix code already covered on
macOS, and `gate fast` cross-lints Linux.

## Out of scope
- Wiring the real embedder into `arc` (arc-cli) or `arc-build`: a follow-up for after M4/15b
  (recorded in the handoff).
- Any IS1 threshold, `load_min_score` change, or calibration (dev-set slice).
- IS1 logging itself (IS1 slice); the asymmetric per-side prompt API (D21 known limitation).
- GPU, bf16/int8 variants, EmbeddingGemma 2.

## Alternatives considered
n/a (not a one-way door; the runtime choice is D33's).

## Spec review
<to be filled after `reviewer-spec` runs on the committed spec>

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
  The four small non-LFS files the backend reads have no LFS digest; their bytes must hash (as a
  git blob, `git hash-object`) to the blob ids the Hugging Face API lists for that revision, and
  their SHA-256 is then pinned:
  - `config.json` (1,488 bytes): blob `aca32ef8dacddfbe15dc12c0427a9153d5c2b0f4`
  - `1_Pooling/config.json` (312): blob `70ac42bce1699d89f19c011133cf97dfada83127`
  - `2_Dense/config.json` (134): blob `be375637bcca11d03dbf71bf83914fd48e8c55ee`
  - `3_Dense/config.json` (134): blob `732de4b90bee82e9050fd5467c4aa5e9d088d004`
  These eight files are the whole pinned set. The model directory is flat: the fetch script
  stores each under a fixed plain local name (the implementer picks the names, e.g.
  `dense1.safetensors`), so the loader never walks subdirectories.
- D33 notes, "Verification before trusting it" (decided with D33): a committed reference fixture
  from pinned sentence-transformers (f32, CPU) with token ids, final vectors and a few per-layer
  hidden states; tokenizer id parity except the D21 literal-special-token difference; per-layer
  max abs diff ≤ 1e-4; final cosine ≥ 0.9999; batched vs single and padded vs unpadded agree;
  Matryoshka truncation matches; 100% top-1 neighbour agreement. This slice implements that plan
  (A17), with the card scores (A8) as an extra check.

## Acceptance criteria
State of the default build:
- [ ] A1. `cargo build`, `scripts/gate test` and `scripts/gate full` pass on a machine with no
  `models/` directory and no network. Tests that need the real weights are `#[ignore = "..."]`
  with a reason that names `scripts/fetch-model.sh`; nothing in the default test run reads
  `models/` or `.env`.
- [ ] A2. The ONNX backend is gone: no `onnx` feature, no `ort` dependency (workspace or crate),
  no `BackendDisabled` refusal (the public `EmbedError::BackendDisabled` variant is removed; no
  other crate uses it). The backend sits behind one cargo feature of
  `arc-embed` (off by default, so crates that do not ask for it do not build candle); the gates'
  `--all-features` runs compile, lint and test it.

Loading (§3.4; D33 notes):
- [ ] A3. `GemmaEmbedder::from_dir(dir, config)` loads only when every file it reads is pinned in
  the config and its SHA-256 matches, and the directory holds no other entry (`*.part` files
  ignored, as today; a subdirectory or symlink is an unexpected entry). A missing pin, a digest
  mismatch, an unpinned extra file, an unexpected subdirectory, a missing file, a model file that
  is a symlink, a non-regular file (FIFO, directory, device) and a file over `max_file_bytes` are
  each a typed error naming the file, returned before any model bytes are parsed. A FIFO in the
  directory does not block the loader (the test returns, it does not hang). The default
  `max_file_bytes` drops to 2 GiB (the largest real file is 1.21 GB).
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
  configuration files and tensor shapes, and anything the backend does not implement (a pooling
  mode other than mean, an `include_prompt` value other than the one in the pinned
  `1_Pooling/config.json`, a Dense layer with bias or a non-identity activation, a tensor with an
  unexpected name, shape or dtype, float16 weights, a tokenizer vocabulary larger than the
  embedding table) is an error at load, not silently ignored.
- [ ] A7b. Attention follows D33 notes: bidirectional (no causal mask), padding positions masked,
  and on the sliding-window layers a symmetric window as in Hugging Face's bidirectional Gemma 3
  (`sliding_window // 2 + 1` per side, or whatever the pinned transformers code does, cited in
  the doc comment); the other layers attend globally. RoPE base, query scaling and norms per layer
  type come from the config. Shown offline on a tiny model whose sequence is longer than its
  window, against an independent naive reference computed in the test.

Embedding (§3.4, §2.1, §2.2.2; D10, D21):
- [ ] A8. Parity with the model card (real weights, `#[ignore]`): with the card's asymmetric
  prompts (`task: search result | query: ` for the query, `title: none | text: ` for documents),
  the card's query "Which planet is known as the Red Planet?" against its four documents gives
  cosine scores within 2e-3 of `[0.3011, 0.6359, 0.4930, 0.4889]` and in the same order. The test
  prints the four scores and the top-2 margin. It loads the weights once and gets the query and
  document embedders from that one load (`with_purpose` handles share the weights).
- [ ] A9. Output vectors are L2-normalised `Embedding`s of the configured dimension; Matryoshka
  512/256/128 truncates the 768-d vector and then normalises (D21), so the truncated vector equals
  the normalised prefix of the full one. A forward pass that yields a NaN, infinite or zero-norm
  vector is a typed error, never an `Embedding`.
- [ ] A10. Batching and padding do not change results: a text embedded alone and inside a batch of
  texts of different lengths gives vectors whose cosine is at least 0.99999. Within one process,
  the same embedder on the same input twice gives bit-identical vectors. Shown on a small model
  offline, and on the real weights in an ignored test.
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
  cargo-deny version CI installs is pinned to the local one (`.github/workflows/ci.yml` installs
  it unpinned today; D33 notes assign this to this slice). The workspace floor `url = "2.5.9"` is
  raised (M4/12 residual). New dependencies are declared in `[workspace.dependencies]`.
- [ ] A15. `docs/ARCHITECTURE.md`: a D59 row records this slice's choices (feature name, pinned
  revision and file set, pooling and Dense head, max tokens, parity tolerance, offline test
  model, ONNX removal); D21, "D3 notes", "D33 notes", the arc-embed layout line and the crate
  description say v1 on candle where they still say EmbeddingGemma 2 or ONNX; D3's ONNX-only
  rules are marked as no longer applying.
- [ ] A16. Real-weight evidence: the implementer downloads the weights with
  `scripts/fetch-model.sh` (token from `.env`, never echoed), runs the ignored real-weight tests,
  and pastes their command and output (scores, margin, timings) into a PR comment. An auth
  failure is reported, not worked around.
- [ ] A17. Reference fixture (D33 notes' verification plan): a committed script with pinned
  versions (sentence-transformers, transformers, torch; f32, CPU, run once in an isolated
  virtualenv outside the repo's build) writes a committed fixture of about 200 texts (short and
  long, including several longer than the 512-token sliding window and some with literal
  `<bos>`/`<eos>`), with their token ids, final 768-d vectors, and per-layer hidden states for a
  few short texts. Ignored real-weight tests check: token ids equal the fixture's except the D21
  literal-special-token texts (listed in the test); per-layer max abs diff ≤ 1e-4; final cosine
  ≥ 0.9999 per text; Matryoshka 512/256/128 against the fixture's truncated-then-normalised
  vectors; 100% top-1 nearest-neighbour agreement over the fixture. The fixture stays small (a
  few MB at most; per-layer states only for the few short texts) and holds no secret. If the
  reference environment cannot be set up on this machine, the implementer stops and reports to
  the lead, who escalates the deviation from D33 notes to the manager; it is not silently
  dropped.

## Bounds
- Model file reads: bounded by `max_file_bytes` per file (default 2 GiB) and by the pinned file
  set (no unpinned file is read), so at most 8 × `max_file_bytes` is read before a tampered file
  is refused (its digest needs all its bytes); tested by A3's oversize and extra-file tests.
- Checksum file read: bounded by its fixed cap; tested by A6.
- Per-call compute and memory: bounded by `max_batch`, `max_tokens` and `max_batch_tokens`;
  tested by A11's tests on the small model. Attention scratch grows with the square of the
  sequence length, so rows × longest row alone does not bound it (round-1 review measured 1.1 GB
  for 8 × 2048 tokens against 292 MB for 32 × 512 at the same budget): the implementation bounds
  the attention scratch per call too (mechanism the implementer's), and the config docs and D59
  state the bound in bytes for the defaults (amended after round 1).
- RoPE tables and other buffers sized from config values: built only for the effective
  `max_tokens` (which is capped before anything is allocated), with checked arithmetic; an
  oversized config value is a typed load error, never a panic (amended after round 1).
- Peak load memory (file bytes plus tensors, about twice the 1.2 GB weights while loading):
  bounded by `max_file_bytes` per file as above; not separately tested.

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
  - a reference check of the whole forward pass on the tiny model (at least one sliding and one
    global layer, a sequence longer than the window, a padded batch) against a naive reference
    computed independently in the test, so a wrong mask, window, RoPE base, scaling or norm fails
    offline, not only in the ignored tests (A7b).
- `with_checksum_file` cap and FIFO tests (A6).
- `FlatIndex` top-2 score test (A13), if none exists.
- Ignored, real weights: A17 fixture checks; A8 parity; A10 on the real model; a smoke test that one load embeds two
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
`reviewer-spec` on `docs/slices/M5/01-real-embedder.md` at
`a87a6b4747af92f109c11ac78b3e00d41b89bbc5`: 0 blockers, 3 majors, 6 minors
(https://github.com/ofeksp/reasoning-cache/pull/145#issuecomment-7130866047). All taken:
- M1 (no attention rule; the card texts never reach the window): added A7b and a whole-pass
  offline reference with a sequence longer than the window; A17's fixture has long texts.
- M2 (D33 notes' verification plan dropped): added it as A17, with an escalation path if the
  reference environment cannot be set up.
- M3 (A3 refused the Dense subdirectories): the directory is flat with fixed local names; a
  subdirectory or symlink is an unexpected entry.
- m1 memory bound restated (`max_file_bytes`, default lowered to 2 GiB); m2 the eight files are
  listed, small files cross-checked against the API's git blob ids; m3 cargo-deny CI pin added to
  A14; m4 one load with `with_purpose` handles, `include_prompt` from the pinned config; m5
  bit-identity scoped to one process and input; m6 non-finite/zero-norm output and vocabulary
  size checks added. `BackendDisabled` is removed (A2).
Size grows by the fixture script and tests, not by production code.

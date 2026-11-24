# Slice 05: wire the real embedder into `arc` (M5)

**Branch:** `m5/05-embedder-wiring` (PR a = #160: this spec and the `arc-embed` part), then
`m5/05b-embedder-cli` (PR b: the `arc-cli` part) **Depends on:** 01 and 01b (merged); PR b also
on 02b (PR #159), which edits the same `arc-cli` files
**Classification:** code; paper semantics or money: yes (§2.1 `do`/`load`, §2.2.1 Phase 5 reuse
search and §2.2.2 IS1 now see real similarities; a live build must never pay for B and J calls
made with a noise embedder); sandbox, generated code, network, secrets, money or `unsafe`: yes
(the weight trust path: where the pinned digests come from at run time; a new on-disk format read
from replay directories)
**Reviewers:** spec, tests, rust, security, codex (round 1). Spec review: `reviewer-spec` and
`scripts/codex-review spec`.
**Size:** PR a about 250 production lines (`arc-embed`); PR b about 200 (`arc-cli`), plus the
recorded vectors of the committed build fixtures.

**One-way door:** yes: trust boundary (which weights `arc` accepts) and on-disk format (recorded
embedding fixtures). Brief `docs/slices/M5/05-embedder-wiring-brief.md` at `b23d14f`.

## Goal
`arc build` embeds with EmbeddingGemma v1 (D33, D59) instead of the fake, everywhere `arc-build`
embeds: B's reuse search (D41 b), entry-point registration (D44 h), the store loader (D45 d) and
the `do`/`load` primitives of dispatched functions. Which embedder, which weights, which
dimension and what happens when they are missing are explicit and configurable. Replayed builds
need no weights: they replay the real vectors recorded next to the LLM fixtures, so `gate test`
and CI need no 1.2 GB download and later slices (IS1–IS4, the dev-set calibration, `e2e_mvp`)
get real-embedder scores on replayed fixtures. Decision **D63**.

## Paper reference
§3.4 (EmbeddingGemma, 768-d, flat index on the CPU); §2.1 (`do` and `load` resolve by
description similarity); §2.2.1 Phase 5 (B "first searches the existing registry for
semantically equivalent functions"); §2.2.2 IS1 (embedding match of the problem against entry
points). The paper gives no CLI, weight handling, replay or identity rules; all of D63 is this
project's choice.

## Facts this spec relies on (`main` at 0744f5d)
- `arc-build` takes `Arc<dyn Embedder>` everywhere (`BuildEnv.embedder`, `LoadEnv.embedder`);
  the only place that picks one is `arc-cli` `build::build_env` (`FakeEmbedder::new(768)`). So
  **no `arc-build` file changes** in this slice.
- No vectors are persisted: the store loader re-embeds every description and key (D45 d).
- Live builds are refused today by `LIVE_COMPILE_BOUNDED = false` (D55 e) until 02c merges; the
  only builds that run are replayed ones.
- The 9 committed `arc-cli` build fixtures are a one-function build: B's reuse list is empty, so
  no committed LLM request key depends on the embedder. Every build still embeds at least the
  root description, the template and the raw query (registration, entry points, store load).
- `gate test` and clippy use `--all-features` (gemma is compiled and tested there); the
  `gate full` release build uses default features.

## Decisions (D63)
- **(a) Embedder sources.** `arc build --embedder <gemma|recorded>`.
  - `gemma`: the real model from local, pinned weights (b). Valid with or without `--replay`.
  - `recorded`: the real vectors recorded in `<replay DIR>/embeddings/` (e). Only with
    `--replay`; a usage error otherwise.
  - Default: `gemma` for a live build, `recorded` for a replayed one.
  - The fake has **no CLI spelling**: `arc` never embeds with noise, and nothing falls back to
    it. Rust tests keep `FakeEmbedder` through the injected build environment.
  - Why a flag and not an env var: the LLM mode is already a flag (`--replay`), the two are
    checked together at parse time, and a stray variable cannot change a run.
- **(b) Weights and trust.** Weights come from `ARC_GEMMA_DIR` (the name `fetch-model.sh` and
  the real-weight tests use), else `models/embeddinggemma-300m` relative to the working
  directory. The pinned digests are **compiled into the binary** from
  `config/embeddinggemma-300m.sha256` (still the one source the fetch script reads too); no file
  read at run time and no flag can add or change a pin, so whoever can write the model directory
  cannot also redirect the pins. Moving to another revision is a code change (D59). `arc` never
  downloads anything and never reads `HF_TOKEN`. `GemmaEmbedder::from_dir`'s checks (D59: exactly
  the eight pinned files, one non-blocking no-follow open each, size cap, digest before parse)
  are unchanged.
- **(c) Dimension.** `--embedding-dim <768|512|256|128>`, default 768 (D21 Matryoshka). It is
  part of the embedding profile (d), so recorded vectors of another dimension are refused.
- **(d) Embedding profile.** Every setting that changes a vector (model and pinned revision, the
  sorted file pins, dimension, task prefix of each purpose, token limit, backend version) has one
  canonical encoding and a SHA-256 id, computable without the weights (so a binary built without
  the `gemma` feature can check recorded vectors). `arc build` prints one stderr line naming the
  source, the profile id (short), the dimension and, for `gemma`, the absolute weight directory
  and load time. It replaces the D53 e "the embedder is a fake" notice.
- **(e) Recorded vectors.** One file per embedded text in `<DIR>/embeddings/`, named by the
  SHA-256 of (profile id, exact text). Content: a format tag and version, the profile id, the
  text, the dimension and the vector as the hex of its little-endian f32 bytes (bit-exact, no
  float text round trip). Replay returns, for each requested text in caller order (duplicates
  included), exactly the recorded vector; scores computed from replayed vectors are therefore the
  same on every machine. A text with no recording is an error naming the key and a clipped,
  escaped text. Never a fallback to computing or to the fake.
- **(f) Recording.** `--record-embeddings DIR` (only with `--embedder gemma`) writes the vectors
  of every text the run embeds into `DIR` in the (e) format. It works with `--replay`, so
  fixtures are (re)generated locally with the real weights and replayed LLM replies, with no paid
  call. A file that already exists with the same bytes is kept; with different bytes it is an
  error (delete the directory to regenerate). Files are written whole (temporary file, then a
  rename that does not replace), so a crash leaves no half file under a final name.
- **(g) Order and failure.** The embedder is set up after the inputs, the store path and the
  signal handlers, and **before** the container probe of a live build, the client, the toolchain
  check, the store key and the store-vs-key check. Any setup failure (bad combination, missing or
  tampered weights, missing `gemma` feature, unreadable embeddings directory) exits 1 (a usage
  error exits as other usage errors do) with nothing sent, no spend reserved, no store directory
  and no key file created. A signal during the model load exits 130 once the load returns, before
  anything later starts. An embedding failure after the build started (a recorded miss in the
  reuse search, a registration, a guest `do`/`load` or the store load) is a host fault: the build
  fails closed, never as B feedback or a `NotFound` the guest can handle, and no cache is saved.
- **(h) Cargo features.** `arc-cli` gets a `gemma` feature (`arc-embed/gemma`), **on by
  default**. Profile, pins and the recorded embedder are outside the feature. A binary built
  with `--no-default-features` refuses `--embedder gemma` (so every live build) with a message
  naming the feature; `recorded` replays still work. The extra release-build time is measured in
  PR b and reported (expected a few minutes in CI).
- **(i) Not in this slice** (follow-ups, see Out of scope): recording the profile in the signed
  manifest so a later load refuses a different profile (needs a manifest v3 in `store.rs`, edited
  by 02b, and nothing loads a cache outside tests yet: the first IS/`serve()` slice does it); any
  threshold (D8: `do_min_score` and `entry_min_score` stay 0.5).

## Acceptance criteria
PR a (`arc-embed`):
- [ ] A1. The pins compiled into `arc-embed` equal `config/embeddinggemma-300m.sha256` and pin
  exactly the eight D59 files; a `GemmaConfig` made from them loads the real weights (ignored
  test) and refuses a directory whose file differs from its pin, naming the file (offline test
  with a temp directory of wrong bytes).
- [ ] A2. The profile id changes when any one of model revision, any pin, dimension, either
  prefix, the token limit or the backend version changes, and is the same for equal settings;
  it is the same with and without the `gemma` feature.
- [ ] A3. A recording embedder wrapped around any embedder returns the inner vectors unchanged
  and writes one file per distinct text; replaying that directory gives bit-identical vectors in
  caller order, duplicates included. Re-recording equal bytes succeeds; different bytes fail and
  leave the existing file unchanged.
- [ ] A4. Replay refuses, each with a typed error naming the file (escaped): a missing record; a
  record of another profile; a file whose name is not the key of its own profile and text; wrong
  dimension or vector length; a non-finite component; a norm not within 1e-3 of 1; unknown or
  missing fields; a wrong format tag or version; a file over the size cap (at the cap accepted,
  one byte over refused); a symlink, FIFO (without blocking), directory or other non-regular
  entry; an embeddings directory that is itself a symlink or not a directory.
- [ ] A5. A replay that asks only for recorded texts succeeds even when the directory also holds
  unrelated or malformed files; every file it does read is read within the cap.
- [ ] A6. With the real weights (ignored, release): `gemma` vectors for the model-card texts
  recorded and replayed are bit-identical, and their cosine scores equal the live ones.

PR b (`arc-cli`):
- [ ] B1. `arc build --replay <committed fixtures>` with no `--embedder` and no weights anywhere
  succeeds with the same outcome lines as today, prints the `recorded` line with the profile id,
  and the saved store loads with a recorded embedder; the committed fixtures gain their
  `embeddings/` records and keep every LLM key.
- [ ] B2. `--embedder recorded` without `--replay`, `--record-embeddings` without `gemma`, an
  unknown `--embedder` value, a `--embedding-dim` outside {768, 512, 256, 128}, and a repeated
  flag are usage errors, before any input is read.
- [ ] B3. `--embedder gemma` with a missing or empty weight directory (live and replayed): exit 1,
  the message names the absolute directory, `ARC_GEMMA_DIR` and `scripts/fetch-model.sh`; nothing
  sent, no store, no key file (no weights needed for the test). The same with a directory of
  wrong bytes names the failed pin.
- [ ] B4. A live build without weights fails at the embedder step, before the container probe
  runs (fake engine records no probe) and before the client is built.
- [ ] B5. A replayed build whose embeddings lack a text the build embeds fails closed with the
  recorded-miss error: no cache saved, exit 1, the error not turned into B feedback.
- [ ] B6. `--embedding-dim 256` with 768-d records is refused with the profile mismatch named.
- [ ] B7. `--no-default-features` build: `--embedder gemma` fails naming the `gemma` feature;
  B1 still passes (a test or a documented gate step that builds `arc-cli` without default
  features).
- [ ] B8. `--help` and `arc build --help` describe `--embedder`, `--embedding-dim`,
  `--record-embeddings`, `ARC_GEMMA_DIR` and that thresholds are not yet calibrated (D8); the
  "fake embedder" text is gone.
- [ ] B9. With the real weights (ignored, release): `arc build --replay <committed fixtures>
  --embedder gemma --record-embeddings <tmp>` succeeds, and its records equal the committed ones
  within cosine 0.9999 (bit equality is not required across machines); the same command is the
  documented way to regenerate the committed records.
- [ ] B10. A signal during the model load (scripted signal source, slow fake loader) exits 130
  with nothing sent and no key file.

## Bounds
- Weight files: unchanged, D59 (`max_file_bytes` 2 GiB per file; the eight files are read whole,
  about 1.2 GB of memory plus the parsed tensors).
- Recorded files: each read within a cap sized so the largest text a build embeds (the raw
  query, `max_query_bytes`, JSON-escaped) plus the vector fits; tested at the cap and one byte
  over (A4). Files are read only on request (A5), so a directory with many files costs nothing
  until a text is asked for.
- Model load time is not bounded by a timer (local CPU work, about 1 s in release); a signal is
  honoured when it returns (B10).
- Embedding inside guest `do`/`load` calls: bounded by D29's existing wall-clock and fuel limits;
  the real model makes each call slower (about 40 ms per short text in release). PR b reports the
  committed build's wall time with `gemma` (B9) so a limit that becomes tight is visible.

## Validation rules for model output
n/a: no model output is parsed. Recorded embedding files are fixture input, validated per A4.

## Tests to add first
- `arc_embed::recorded::tests::{record_then_replay_is_bit_identical,
  rerecord_different_bytes_is_refused, each_malformed_record_is_refused,
  cap_edge_and_non_regular_entries, profile_mismatch_is_refused}` (A3, A4).
- `arc_embed::profile::tests::id_changes_with_each_setting` (A2).
- `arc_embed::gemma` pinned-config tests (A1); ignored real-weight `real_recorded_roundtrip` (A6).
- `arc-cli` `e2e_build_cli`: `b1_replay_uses_recorded_vectors_without_weights`,
  `b2_embedder_usage_errors`, `b3_missing_weights_send_nothing`, `b4_live_without_weights_stops_before_probe`,
  `b5_recorded_miss_fails_closed`, `b6_dimension_mismatch`, `b8_help`; unit tests in
  `build/tests` for B10; ignored `b9_regenerate_with_real_weights`.
- Mutation-confirmed: the profile id fields, each A4 refusal, the order check of B4.

## Platform-specific tests
none (A4's FIFO test uses the same non-blocking open on macOS and Linux as D59's tests).

## Files
PR a (can start now; no other slice edits these):
- new `crates/arc-embed/src/profile.rs`, new `crates/arc-embed/src/recorded.rs`
- `crates/arc-embed/src/{lib.rs, embedder.rs}`, `crates/arc-embed/src/gemma/mod.rs` (pins from
  the compiled-in file, a checksum parser shared with `with_checksum_file`),
  `crates/arc-embed/src/gemma/real_tests.rs`, `crates/arc-embed/Cargo.toml` (some optional deps
  become plain; `hex`/`serde` from the workspace), `Cargo.lock`
- `docs/ARCHITECTURE.md` (D63 row; D21, D53 e, D59 cross-references), this spec
PR b (after 02b merges):
- new `crates/arc-cli/src/embedder.rs`
- `crates/arc-cli/src/{args.rs, build.rs, lib.rs}`, `crates/arc-cli/Cargo.toml`
- `crates/arc-cli/tests/e2e_build_cli.rs`, `crates/arc-cli/src/build/tests.rs`,
  `crates/arc-cli/src/build/tests/fixtures.rs` (generator records vectors; the structure test
  allows `embeddings/`), new `crates/arc-cli/tests/fixtures/build/embeddings/*.json`
- `scripts/gate` only if B7 needs a no-default-features step
- not touched: any `arc-build` file, `crates/arc-cli/src/build/tests/guards.rs`

## Out of scope
- Profile in the signed manifest, and a load that refuses another profile: the first
  IS1–IS4/`serve()` slice (needs `store.rs`; proposed follow-up).
- Any threshold (D8). Note for the calibration slice: with real embeddings, `do`/`load` at 0.5
  can resolve a paraphrase or a related description (the model card's unrelated pair scores
  0.30, related ones 0.49–0.64); Phase 5's callee check still requires exact descriptions.
- Asymmetric prompts per side (D21 known limitation, D49).
- IS1 score logging (top-2 and margin): the IS1 slice; the profile id from (d) is what it logs
  against.
- Pinning `kitoken` exactly, `.env.example` (existing follow-ups).

## Alternatives considered
Drafts from the brief at `b23d14f`: Codex (`scripts/codex-review draft`, report cached as
`draft-05-embedder-wiring-brief-b23d14f41fff-01c7659efe2b8416.md`) and a Claude `Plan` agent.
Both proposed compiled-in pins, `ARC_GEMMA_DIR`, recorded real vectors for replay (default for
`--replay`), a hashed embedding profile, a default-on `gemma` feature in `arc-cli` only, and
refusing a fake or recorded source in a live build. Base: the Claude draft's structure, with
these choices:
- **Flag vs env var for the source:** Claude proposed `ARC_EMBEDDER`/`ARC_EMBED_DIM` env vars to
  stay out of `args.rs`; Codex flags. Flags taken (a): the edit to `args.rs` is sequenced after
  02b anyway, and a mode the user picks per run belongs next to `--replay`.
- **Fake on the CLI:** Claude allowed `fake` with `--replay`; Codex none. None taken: the
  committed fixtures get recorded vectors, so no CLI path needs noise.
- **Record format:** Codex proposed one binary bundle per corpus with its digest pinned in the
  binary; Claude one JSON file per text. Per-text JSON taken: reviewable, mirrors the LLM
  fixtures, and a tampered record only changes a free replay's scores (vectors are never
  persisted into a cache, D45 d). Codex's bit-exact hex encoding and caller-order duplicates are
  folded in.
- **Profile in the signed manifest now:** Codex proposed a manifest v3 in this slice; deferred
  (i): `store.rs` belongs to 02b, and no non-test code loads a cache before the IS/`serve()`
  slice.
- **Load position:** Codex loaded after the client and toolchain; taken before the container
  probe (Claude): local and cheap, so missing weights never start a probe container.
- Rejected by both: real weights in CI (1.2 GB, `HF_TOKEN`, low-bit differences between CPUs
  could flip decisions near a threshold); digests read from the repo at run time; a weight path
  compiled from `CARGO_MANIFEST_DIR`.

## Spec review
Pending.

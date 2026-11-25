# Slice 05: wire the real embedder into `arc` (M5)

**Branch:** `m5/05-embedder-wiring` (PR a = #160, merged at c2ea9b4: this spec and the `arc-embed` part), then
`m5/05b-embedder-cli` (PR b: the `arc-cli` part) **Depends on:** 01 and 01b (merged); PR b also
on 02b (PR #159), which edits the same `arc-cli` files
**Classification:** code; paper semantics or money: yes (§2.1 `do`/`load`, §2.2.1 Phase 5 reuse
search and §2.2.2 IS1 now see real similarities; a live build must never pay for B and J calls
made with a noise embedder); sandbox, generated code, network, secrets, money or `unsafe`: yes
(the weight trust path: where the pinned digests come from at run time; a new on-disk format read
from replay directories)
**Reviewers:** spec, tests, rust, security, codex (round 1). Spec review: `reviewer-spec` and
`scripts/codex-review spec`.
**Size:** PR a about 350 production lines (`arc-embed`); PR b about 200 (`arc-cli`), plus the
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
- **(d) Embedding profile.** One canonical encoding and SHA-256 id of every setting that changes
  a vector: model id and pinned revision, the sorted file pins, dimension, both task prefixes
  **and the handle's effective purpose**, the resolved token limit (the number, 2048 for the
  pinned config, never "default"), the batch limits, and a backend version. The backend version
  is a constant in `arc-embed` naming the code that turns text into a vector (tokenizer rules,
  encoder, pooling, normalisation) and the exact versions of `kitoken` and `candle-core`, which
  this slice pins exactly in `[workspace.dependencies]` (closes the kitoken follow-up). A test
  fails when `Cargo.lock`'s versions of those crates differ from the constant, and a golden test
  fails when the canonical encoding changes, so a change that can move vectors forces a
  conscious profile change. The id is computable without the weights and without the `gemma`
  feature. `arc build` prints one stderr line naming the source, the short profile id, the
  dimension and, for `gemma`, the shown weight directory and the load time. It replaces the D53 e
  "the embedder is a fake" notice.
- **(e) Recorded vectors.** `<DIR>/embeddings/` holds the records of **one** profile. One file per
  distinct embedded text, named by the SHA-256 of a domain tag and the length-prefixed exact text.
  A marker file `embedding-profile` in the directory names its profile id; the first recorder
  writes it (never replacing one), and every recorder and replayer checks it on open. A record
  holds a format tag and version, the profile id, the text's key (so a record under another
  text's name is refused), the text's byte length, the dimension and the vector as the hex of its little-endian f32 bytes; **no plaintext** (a guest `load`
  query or description could carry a secret, CLAUDE.md), so every record has the same small,
  fixed maximum size whatever the text. Replay returns, for each requested text in caller order
  (duplicates included), exactly the recorded bits; so scores from replayed vectors are the same
  on every machine. A vector is accepted only if it is finite, has the profile's dimension, and
  its self-dot is within D49's tolerance of 1 (`4 × f32::EPSILON`, the bound genuine
  `Embedding::new` outputs meet), and it is then kept bit for bit (no second normalisation).
  Replay refuses a batch the live embedder would refuse (more than the profile's `max_batch`
  texts) before reading anything. A text with no record is an error naming only the key and the
  text's byte length, never the text. A record of another profile is a distinct error naming
  both profile ids. Never a fallback to computing or to the fake. Trust: whoever can write a
  replay directory already decides the replayed LLM replies; the embeddings directory is the
  same trust level (it can steer `do`/`load` resolution and so root validation in a replayed
  build); the committed records are trusted because they are reviewed and regenerable (B9).
- **(f) Recording.** `--record-embeddings DIR` (only with `--embedder gemma`, live or replayed)
  makes every text the run embeds have a record in `DIR` in the (e) format. The first vector
  computed for a text is recorded; whenever the run embeds a text that already has a record in
  `DIR` (earlier in this run, or from before), it uses the recorded vector instead of the freshly
  computed one. So a recording run and a later replay of `DIR` see identical vectors, and the
  low-bit differences between batch shapes (D21 sub-batching) never fail a recording. Existing
  records are read with the replay reader's checks (bounded, non-blocking, no symlink, regular
  files only, profile must match); a record of another profile, or a non-regular entry at a
  record's name, is an error. Files are written whole (temporary file, then a publish that never
  replaces an existing file), so a crash leaves no half file under a final name. To regenerate,
  record into an empty directory. **In a live (paid) build the recorder never reads records**
  (amended in PR b round-2 triage): it keeps the first vector per text in memory, only publishes
  to `DIR`, and refuses a `DIR` that already holds a marker or records; so nothing another
  local account can write into `DIR` (mode bits, owner or a macOS ACL) can steer a paid run.
  Reusing existing records is only for replayed (free) builds, at the replay-directory trust
  level of (e). `DIR` must not contain `..` or be empty, and must not be or lie inside the
  weight directory or inside the store. Records hold no text, but they are not secret-free: a
  record name is an unsalted hash of the text (a guessable secret can be confirmed offline) and
  embeddings can be partly inverted to text. So only record runs over test inputs meant to be
  committed (the committed fixtures, the dev set); never record a run over private data.
- **(g) Order and failure.** The embedder is set up after the inputs, the store path and the
  signal handlers, and **before** the container probe of a live build, the client, the toolchain
  check, the store key and the store-vs-key check. Any setup failure (bad combination, missing or
  tampered weights, missing `gemma` feature, an embeddings directory that is missing, a symlink
  or not a directory) exits 1 (a usage error exits as other usage errors do) with nothing sent,
  no spend reserved, no store directory and no key file created. A signal during the model load
  exits 130 once the load returns, before anything later starts. An embedding failure during the
  build (a recorded miss or profile mismatch in the reuse search, a registration, or a guest
  `do`/`load`) is a host fault: the build fails closed, never as B feedback or a `NotFound` the
  guest can handle, and no cache is saved. A later load of a saved store with an embedder that
  fails returns a typed error and leaves the store unchanged.
- **(h) Cargo features (amended 2026-11-25, manager).** `arc-cli` has the real embedder **by
  default on every target where candle builds**, and not on aarch64 Linux, where candle's
  `gemm-f16` 0.19 does not compile ("instruction requires: fullfp16"; follow-up recorded by the manager, 2026-11-25). A
  default `arc-cli` feature `gemma` controls it; on aarch64 Linux the real embedder is left out
  even with the feature on (target-gated), so a default build there succeeds without candle.
  Profile, pins and the recorded embedder are outside the feature (PR a). A binary without the
  real embedder (`--no-default-features`, or aarch64 Linux) refuses `--embedder gemma` (so every
  live build) with a message naming the feature and, on aarch64 Linux, the reason; `recorded`
  replays still work. The target gate goes away when the aarch64 build is fixed. It covers
  default builds only: `--all-features` gates on an aarch64 Linux host (`scripts/gate-linux`)
  still build `arc-embed`'s own `gemma` feature and stay broken until that fix. The extra
  release-build time is measured in PR b and reported.
- **(i) Weight directory.** `ARC_GEMMA_DIR`: a non-UTF-8 value is refused by D53's environment
  check, an empty value is an error (not "unset"), a relative path is taken against the working
  directory. Messages show the directory as given joined to the working directory, escaped, not
  canonicalised. The model loader inspects at most a fixed number of directory entries (64) and
  refuses a directory with more, so a directory full of `*.part` files cannot stall setup (D59
  amendment).
- **(j) Not in this slice** (follow-ups, see Out of scope): recording the profile in the signed
  manifest so a later load refuses a different profile (needs a manifest v3 in `store.rs`, edited
  by 02b, and nothing loads a cache outside tests yet: the first IS/`serve()` slice does it); the
  bound on embedding inside guest imports (02b, Bounds); any threshold (D8: `do_min_score` and
  `entry_min_score` stay 0.5).

## Acceptance criteria
PR a (`arc-embed`):
- [ ] A1. The pins compiled into `arc-embed` equal `config/embeddinggemma-300m.sha256` and pin
  exactly the eight D59 files; a `GemmaConfig` made from them loads the real weights (ignored
  test) and refuses a directory whose file differs from its pin, naming the file (offline test
  with a temp directory of wrong bytes). A directory with more than 64 entries is refused.
- [ ] A2. The profile id changes when any one field of (d) changes (each tested, the effective
  purpose with unequal prefixes and the same text included) and is equal for equal settings,
  with and without the `gemma` feature; the resolved token limit of the profile equals the real
  loader's (ignored test); the `Cargo.lock` and golden-encoding tests of (d) exist and fail on a
  change.
- [ ] A3. A recording embedder returns, for a text seen for the first time, the inner vector
  unchanged, and for a text that already has a record (this run or before) the recorded vector,
  also when the inner embedder would now return different bits (test embedder whose batch and
  single results differ by one ULP: no error, the recorded bits are returned). Replaying the
  directory gives bit-identical vectors in caller order, duplicates included.
- [ ] A4. Replay and recording refuse, each with a typed error naming the file (escaped): a
  record of another profile (both ids named; distinct from a miss); a missing record (key and
  byte length only); wrong dimension or vector length; a non-finite component; a self-dot outside
  `1 ± 4 × f32::EPSILON` (e.g. a 128-d vector scaled to norm 0.9995); unknown or missing fields;
  a wrong format tag or version; a file over the fixed record cap (at the cap accepted, one byte
  over refused); a symlink, FIFO (without blocking), directory or other non-regular entry at a
  record's name; an embeddings directory that is a symlink or not a directory. Replay refuses
  `max_batch + 1` texts and accepts `max_batch`, duplicates allowed.
- [ ] A5. A replay that asks only for recorded texts succeeds even when the directory also holds
  unrelated or malformed files; every file it reads is read within the cap.
- [ ] A6. No record and no error message contains the embedded text: a sentinel secret-shaped
  text recorded, then missed, appears in no file of the directory and in no error chain.
- [ ] A7. With the real weights (ignored, release): recording the model-card texts in one batch
  and then each alone returns the first (batch) bits both times, replay returns the same bits,
  and the replayed cosine scores equal the recorded ones. An ignored release test prints the
  wall time of embedding one text that fills `max_tokens` (2048 tokens) alone, and of a batch
  of 8 such texts (the worst-case per-call figures for 02b's bound); the PR posts the output.

PR b (`arc-cli`):
- [ ] B1. `arc build --replay <committed fixtures>` with no `--embedder` and no weights anywhere
  succeeds with the same outcome lines as today, prints the `recorded` line with the profile id,
  and the saved store loads with a recorded embedder; the committed fixtures gain their
  `embeddings/` records and keep every LLM key.
- [ ] B2. `--embedder recorded` without `--replay`, `--record-embeddings` without `gemma`, an
  unknown `--embedder` value, a `--embedding-dim` outside {768, 512, 256, 128}, and a repeated
  flag are usage errors, before any input is read. A live build with no `--embedder` selects
  `gemma` (its stderr line), and no non-test `arc-cli` code names `FakeEmbedder` (a test guard).
- [ ] B3. `--embedder gemma` with a missing or empty weight directory (live and replayed): exit 1,
  the message names the shown directory, `ARC_GEMMA_DIR` and `scripts/fetch-model.sh`; nothing
  sent, no store, no key file (no weights needed for the test). The same with a directory of
  wrong bytes names the failed pin. An empty `ARC_GEMMA_DIR` is refused.
- [ ] B4. A live build without weights fails at the embedder step, before the container probe
  runs (fake engine records no probe) and before the client is built. The existing container
  and live-gate guard tests reach their guards through an injected embedder that loads.
- [ ] B5. A replayed build fails closed (exit 1, no cache saved, not turned into B feedback) when
  the one missing record is (i) a text only a guest import (`do`/`load`/`store`, which share
  one embedder) embeds, all registration records
  present, and (ii) a registration text. Case (i) proves the guest path uses the selected
  embedder, not a fake.
- [ ] B6. `--embedding-dim 256` against the committed 768-d records fails naming both profile
  ids, distinct from the miss of an empty embeddings directory.
- [ ] B7. A `--no-default-features` build of `arc-cli` (macOS): `--embedder gemma` fails naming
  the `gemma` feature; B1 still passes (a test or a gate step). A default build for
  `aarch64-unknown-linux-gnu` does not compile candle (`cargo tree` or a cross `cargo check`
  shows no `candle-core` / `gemm-f16`), and one for `x86_64-unknown-linux-gnu` does.
- [ ] B8. `--help` and `arc build --help` describe `--embedder`, `--embedding-dim`,
  `--record-embeddings`, `ARC_GEMMA_DIR` and that thresholds are not yet calibrated (D8); the
  "fake embedder" text is gone.
- [ ] B9. With the real weights (ignored, release): a complete offline command (all three input
  files, a fresh store, `--replay <committed fixtures> --embedder gemma --record-embeddings
  <empty tmp dir>`) succeeds, and its records equal the committed ones within cosine 0.9999 (bit
  equality is not required across machines). The handoff and the generator in
  `build/tests/fixtures.rs` document this as the way to regenerate the committed records.
- [ ] B10. A signal during the model load (scripted signal source, slow loader) exits 130 with
  nothing sent and no key file.

## Bounds
- Weight files: unchanged, D59 (`max_file_bytes` 2 GiB per file; the eight files are read whole,
  about 1.2 GB of memory plus the parsed tensors); directory entries inspected: at most 64 (A1).
- Recorded files: no plaintext, so each record is at most a fixed cap (metadata plus the
  largest profile's vector, 768 × 8 hex digits) whatever the text length; tested at the cap and
  one byte over (A4). Replay batches: the profile's `max_batch` (A4). Files are read only for the
  texts asked for.
- Model load time is not bounded by a timer (local CPU work, about 1 s in release, slower in a
  debug build); a signal is honoured when it returns (B10).
- **Embedding inside guest `do`/`load` calls is not covered by D29's guest time or fuel** (host
  import time is excluded; `slow_host_imports_do_not_time_the_guest_out`). Its only bounds are
  `max_embed_calls` (4096) and `max_embed_bytes` (16 MiB) per invocation (D29, existing boundary
  tests), and the Gemma input cut (each text costs at most `max_tokens` tokens, D21). With the
  fake this cost nothing; with the real model the worst case is about 1,000 full-length forward
  passes per invocation (minutes). Replayed builds with `recorded` (the default) cost nothing per
  call. **05 relies on 02b's bound** (manager, 2026-11-25): 02b, which lifts the live-build
  refusal, adds in `arc-host` a per-call text cap tied to the model's context and counts
  embedding wall time against the guest's D29 deadline. PR a measures the worst-case per-call
  time with the real model (one 2048-token text, release) and reports it in the PR and the
  handoff for the 02b lead; PR b reports the committed build's wall time with `gemma` (B9).

## Validation rules for model output
n/a: no model output is parsed. Recorded embedding files are fixture input, validated per (e)
and A4.

## Tests to add first
- `arc_embed::recorded::tests::{record_then_replay_is_bit_identical,
  recorded_vector_wins_over_a_fresh_one, each_malformed_record_is_refused,
  cap_edge_and_non_regular_entries, profile_mismatch_is_not_a_miss, batch_limit_matches_live,
  records_and_errors_hold_no_text, recording_over_a_fifo_returns_promptly}` (A3–A6).
- `arc_embed::profile::tests::{id_changes_with_each_field, golden_encoding,
  lockfile_versions_match_backend_version}` (A2).
- `arc_embed::gemma` pinned-config and entry-limit tests (A1); ignored real-weight
  `real_recorded_batch_then_alone` (A7).
- `arc-cli` `e2e_build_cli`: `b1_replay_uses_recorded_vectors_without_weights`,
  `b2_embedder_usage_errors_and_live_default`, `b3_missing_weights_send_nothing`,
  `b4_live_without_weights_stops_before_probe`, `b5_guest_only_recorded_miss_fails_closed`,
  `b5_registration_miss_fails_closed`, `b6_dimension_mismatch_names_both_profiles`, `b8_help`;
  unit tests in `build/tests` for B10; ignored `b9_regenerate_with_real_weights` in the non-`e2e` binary
  `tests/regenerate_embeddings.rs` (so `gate live` never selects it).
- Mutation-confirmed: the profile id fields, each A4 refusal, the self-dot bound, the order
  check of B4.

## Platform-specific tests
none (the FIFO tests use the same non-blocking open on macOS and Linux as D59's tests).

## Files
PR a (can start now; no other slice edits these):
- new `crates/arc-embed/src/profile.rs`, new `crates/arc-embed/src/recorded.rs`
- `crates/arc-embed/src/{lib.rs, embedder.rs, capped.rs}` (a validating `Embedding` constructor
  that keeps bits; the bounded non-blocking reader moved out of `gemma/load.rs`)
- `crates/arc-embed/src/gemma/{mod.rs, load.rs, real_tests.rs}` (compiled-in pins, a checksum
  parser shared with `with_checksum_file`, the entry limit)
- `crates/arc-embed/Cargo.toml` (`rustix`, `sha2`, `serde_json` plain; `hex`, `serde` from the
  workspace), root `Cargo.toml` (`kitoken` pinned exactly), `Cargo.lock`
- `docs/ARCHITECTURE.md` (D63 row; D21, D53 e, D59 cross-references), this spec
PR b (after 02b merges):
- new `crates/arc-cli/src/embedder.rs`
- `crates/arc-cli/src/{args.rs, build.rs, lib.rs}`, `crates/arc-cli/Cargo.toml`
- `crates/arc-cli/tests/{e2e_build_cli.rs, regenerate_embeddings.rs}`, `crates/arc-cli/src/build/tests.rs`,
  `crates/arc-cli/src/build/tests/guards.rs` (an injected embedder that loads, B4),
  `crates/arc-cli/src/build/tests/fixtures.rs` (generator documents the B9 command; the
  structure test allows `embeddings/`), new `crates/arc-cli/tests/fixtures/build/embeddings/*.json`
- `scripts/gate` (the B7 no-default-features and target-tree step; its row in
  `docs/ORCHESTRATION.md`, Gates), `.gitleaks.toml` (record `key` fields only)
- `docs/ARCHITECTURE.md` (D63 PR b part; D53's order sentence gains the embedder step)
- `crates/arc-embed/src/recorded{.rs,/dir.rs}` only for review-round fixes to the recording
  directory checks
- not touched: any `arc-build` or `arc-host` file

## Out of scope
- Profile in the signed manifest, and a load that refuses another profile: the first
  IS1–IS4/`serve()` slice (needs `store.rs`; proposed follow-up).
- A bound on embedding inside guest imports (Bounds): 02b adds it (manager, 2026-11-25).
- Any threshold (D8). Note for the calibration slice: with real embeddings, `do`/`load` at 0.5
  can resolve a paraphrase or a related description (the model card's unrelated pair scores
  0.30, related ones 0.49–0.64); Phase 5's callee check still requires exact descriptions.
- Recording outside `arc build`: the IS1/`serve()` and calibration slices record their query
  texts with the same `arc-embed` recording embedder (a dev set of ~10 questions is a few dozen
  records, so one file per text stays small).
- Asymmetric prompts per side (D21 known limitation, D49).
- IS1 score logging (top-2 and margin): the IS1 slice; it logs against the profile id of (d).
- `.env.example` (existing follow-up).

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
  binary and no plaintext; Claude one JSON file per text with the text. Per-text JSON taken
  (reviewable, mirrors the LLM fixtures, same trust as the LLM fixtures next to it), with
  Codex's no-plaintext rule (spec review), bit-exact hex and caller-order duplicates folded in.
- **Profile in the signed manifest now:** Codex proposed a manifest v3 in this slice; deferred
  (j): `store.rs` belongs to 02b, and no non-test code loads a cache before the IS/`serve()`
  slice.
- **Load position:** Codex loaded after the client and toolchain; taken before the container
  probe (Claude): local and cheap, so missing weights never start a probe container.
- Rejected by both: real weights in CI (1.2 GB, `HF_TOKEN`, low-bit differences between CPUs
  could flip decisions near a threshold); digests read from the repo at run time; a weight path
  compiled from `CARGO_MANIFEST_DIR`.

## Spec review
Spec at `133c82f921e81b9b945a79b242504d0bf1c08ba1`:
- `reviewer-spec`: 0 blocker, 5 major, 5 minor
  (https://github.com/ofeksp/reasoning-cache/pull/160#issuecomment-7146787801).
- `scripts/codex-review spec`: 1 blocker, 11 major, 3 minor (report cached as
  `spec-05-embedder-wiring-133c82f921e8-0f035f9aac0b2ea6.md`, posted on the PR).

Changed because of it: records hold no plaintext and diagnostics name only key and length
(Codex blocker), which also gives a fixed record cap (spec M3, Codex M4); one profile per
embeddings directory so a profile mismatch is not a miss (Codex M1); recorded vector wins over a
fresh one, so batch-shape low bits never fail a recording (spec M4, Codex M2); the profile names
the effective purpose, the resolved token limit, batch limits and a backend version enforced by
`Cargo.lock` and golden tests, with `kitoken` pinned exactly (spec M5, Codex M3, spec m1); a
validating constructor keeps bits and the self-dot must be within D49's tolerance (spec M1,
Codex M6); replay keeps the live batch limit (Codex M5); recording reads existing records with
the replay reader's checks (Codex M7); the model loader's entry limit (Codex M8); the honest
bound on embedding in guest imports and its follow-up (spec M2, Codex M9); B5 now includes a
guest-only miss (Codex M10); the store-load case is separated from the build guarantee (Codex
M11); the trust statement for replay directories (Codex m1); `guards.rs` added to PR b's files
(Codex m2); a complete B9 command (Codex m3); `ARC_GEMMA_DIR` rules (spec m2), the reader move
named (spec m3), recording outside `arc build` (spec m4), the live default and a no-fake guard
(spec m5).

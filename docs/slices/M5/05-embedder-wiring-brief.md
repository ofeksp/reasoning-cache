# Brief: M5 slice 05, wire the real embedder into `arc` (for independent design drafts)

Read `CLAUDE.md`, `docs/ARCHITECTURE.md` rows D8, D10, D13, D21, D33 (and "D33 notes"), D41 (b),
D45, D53, D59, `docs/PLAN.md` (M5 row, "M5 spec decisions", the Follow-ups row "Wire the real
embedder into `arc-cli` and `arc-build`"), `docs/slices/M5/01-real-embedder.md`,
`docs/handoffs/M5-01-real-embedder.md`, `scripts/fetch-model.sh`,
`config/embeddinggemma-300m.sha256`. Code: `crates/arc-embed/src/{lib,embedder,fake}.rs`,
`crates/arc-embed/src/gemma/mod.rs`, `crates/arc-cli/src/{args,build,env,main}.rs`,
`crates/arc-cli/tests/e2e_build_cli.rs`, `crates/arc-build/src/{driver,library,root,store}.rs`
(read only: how the embedder is used), `crates/arc-llm/src/replay.rs` (fixture keys).

## Goal (manager, 2026-11-25)
`arc build` uses the real EmbeddingGemma v1 embedder (D33, D59) instead of the fake wherever an
embedding matters: B's reuse search (D41 b), entry-point registration (D44 h) and the `do`/`load`
primitives of dispatched functions. Later slices (IS1–IS4, the dev-set calibration of the IS1
threshold, `e2e_mvp` on replayed fixtures) build on this, so the embedder choice, model path,
dimension and failure behaviour must be explicit and configurable.

## Binding constraints
- Missing or bad weights in a live run: a clear error, never a silent fallback to the fake. A
  live build must not spend money with a fake embedder.
- `scripts/gate test` and CI need no 1.2 GB download and no `HF_TOKEN` (CI has neither). CI runs
  `gate full` on x86 Linux, about 40 min per run, and Actions minutes are scarce.
- Committed replay fixtures whose request keys depend on embeddings must stay valid, or be
  regenerated without a paid call. No model weights in git. No paid API call anywhere.
- No `unsafe`; `thiserror` in libraries, `anyhow` only in `arc-cli`; no `unwrap`/`expect`.
- Do not resolve an "open" decision; thresholds (D8: `do_min_score`, `entry_min_score`, both 0.5
  today) are not chosen here.
- `arc-build` files `implement.rs`, `store.rs`, `driver.rs`, `root.rs`, `reply.rs`, `lib.rs` and
  `arc-cli` `build.rs`, `args.rs`, `build/tests/guards.rs` are being edited by parallel slices;
  the slice must name its files and should touch as few of them as it can.

## Facts about the code (2026-11-25, `main` at 0744f5d)
- `arc-build` is already generic: `BuildEnv.embedder: Arc<dyn Embedder>` feeds the library
  (reuse search, `do` dispatch), entry points and the store loader (which re-embeds every
  description and key at load; no vectors are persisted, D45). The only place that picks an
  embedder is `arc-cli` `build::build_env`, which builds `FakeEmbedder::new(768)`, and prints
  the D53 e notice "until M5 the embedder is a fake".
- `arc-embed`'s `gemma` feature is off by default (candle, kitoken, sha2, rustix). `gate test`
  and clippy run with `--all-features`, so gemma code is already compiled and tested there; the
  `gate full` release build (`cargo build --workspace --release`) does not enable it today.
- `GemmaEmbedder::from_dir(dir, GemmaConfig)`: every file must be pinned in the config
  (`with_sha256` / `with_checksum_file(path)`), the directory holds exactly the eight files, each
  read once, hashed and size-capped before parsing. Load ~1.1 s in release (Apple M-series),
  a card query + 4 documents ~160 ms; the files are ~1.2 GB and are read whole into memory.
  `embed` is blocking and CPU-bound; `arc-build` already calls it in `spawn_blocking` for the
  reuse search and registrations; guest `do` resolves inside the host import.
- `scripts/fetch-model.sh` writes `models/embeddinggemma-300m/` at the repo root (env
  `ARC_GEMMA_DIR` overrides); the real-weight tests read the same env var.
- LLM replay keys are SHA-256 of the canonical request JSON. B's Phase 5 request carries the
  reuse hits (description, I/O, source) in score order, so with a library of 2+ functions the
  embedder changes the request bytes and so the key. The 9 committed `arc-cli` build fixtures
  are a one-function build (empty reuse list), so today no committed key depends on the
  embedder. Entry-point registration and the store loader embed at least two texts per build.
- `e2e_mvp` (a later M5 slice) is to run on replayed fixtures in `gate test`, and its IS1
  decisions need real-embedder scores.

## Questions for the draft
1. How `arc` selects the embedder (flag, env, config; defaults for live vs replayed builds) and
   what each combination does. Is a fake ever allowed outside tests?
2. How `arc` finds the weights and what it trusts: default path, override, where the pinned
   digests come from at run time (the repo file, compiled in, both), what is printed.
3. Failure behaviour: when is the model loaded relative to the other D53 checks (client, live
   gate, container probe, store key), what a missing or tampered file prints, and the guarantee
   that nothing is sent and no store/key is created.
4. Dimension (Matryoshka 768/512/256/128) and any other setting that changes a vector: how it is
   configured and how the same setting is guaranteed between a build and a later load/invocation.
5. Replay without weights: keep the fake for replayed builds, or record the real vectors next to
   the LLM fixtures and replay them (format, key, identity check, bounds on reading, what a miss
   does), or something else. What `e2e_mvp` will need.
6. Cargo features: should `gemma` be a default feature of `arc-cli`? Cost for the release build
   and CI; what a binary built without it does.
7. Tests that need no weights, and `#[ignore]` real-weight tests (what they prove end to end).
8. Anything in the paper (§2.1 `do`/`load`, §2.2.1 Phase 5 reuse search, §2.2.2 IS1, §3.4) that
   the switch from a noise embedder to a real one changes in behaviour, and how to surface it.

Answer as a design draft: decisions with one-line reasons, the criteria you would test, the
files you would touch, and the alternatives you rejected. Under ~150 lines.

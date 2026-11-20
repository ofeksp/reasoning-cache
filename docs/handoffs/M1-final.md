# Handoff: M1 / final — Runtime core (2026-11-20)

**From:** M1 lead (app session, worktree `m1-runtime-core-a5a4d9`) **To:** manager → M3 lead (and M2 lead)

## Done (all merged to `main`, manager-approved, CI `gate full` green)
| Slice | What | PR |
|---|---|---|
| specs | Slice specs 01–05, D6 decided, D10–D13 | #3 |
| 01-embedder | `Embedder` trait, unit `Embedding`, `FakeEmbedder` (arc-embed) | #5 |
| 02-flat-index | `FlatIndex<K>`, `Hit` (arc-embed) | #10 |
| 05-description-registry | `DescriptionRegistry<T>` (arc-core) | #13 |
| 03-value-and-layer | `Value`/`Outputs`, `Layer`, `ContextError` (arc-core) | #12 |
| 04-context-stack | `Context`, `Frame`, `enter`/`exit`/`with_payload` (arc-core), D23 | #16 |
Earlier handoffs: `M1-01-embedder.md`, `M1-02-05-index-registry.md`.

## In flight
- None. M1 is complete.

## Public API (crate roots; all modules private)
### arc-embed
- `Embedding::new(Vec<f32>) -> Result<Embedding, EmbedError>`: L2-normalised, non-empty, finite.
  `as_slice`, `dim`, `dot(&other) -> Result<f32, _>` (cosine, clamped to [-1, 1]).
- `trait Embedder: Send + Sync + Debug { fn dim(&self) -> usize; fn embed(&self, &[&str]) ->
  Result<Vec<Embedding>, EmbedError>; fn embed_one(&self, &str) -> Result<Embedding, EmbedError> }`.
  Sync and CPU-bound (D10): async callers use `spawn_blocking`. Empty input gives empty output.
  Every output has length `dim()`.
- `FakeEmbedder::new(dim)` (1 ≤ dim ≤ `MAX_DIM` = 65 536): deterministic FNV-1a feature hashing,
  case- and order-insensitive. Use dim ≥ 64 in ranking tests.
- `FlatIndex<K>`: `new(dim)`, `insert(key, Embedding)`, `remove_where(pred)`, `search(&q, k)`
  (score descending, ties broken by insertion order), `best(&q)` (single pass), `iter`, `len`,
  `is_empty`, `dim`. `Hit<'a, K> { key, score, position }`.
- `EmbedError` (`#[non_exhaustive]`): `EmptyVector`, `NonFinite`, `ZeroNorm`,
  `DimensionMismatch { expected, got }`, `InvalidDimension(usize)`, `BadOutputCount { expected, got }`,
  `Backend(Box<dyn Error + Send + Sync>)` (helper `EmbedError::backend(msg)`; never put input text in it).
- `EMBEDDING_DIM` = 768, `cosine_similarity(&[f32], &[f32])` (raw slices; indexed code uses `Embedding::dot`).

### arc-core
- `Value` (= `serde_json::Value`), `Outputs` (= `serde_json::Map<String, Value>`), per D6. Iteration is
  in **key order**, not insertion order. The guard test `outputs_map_is_key_ordered` fails if any crate
  unifies `serde_json/preserve_order` on.
- `Layer`: `new(dim)`, `from_map(&dyn Embedder, &Outputs)` (one batch embed), `store(&dyn Embedder,
  desc, Value)` (an exact description overwrites in place), `get_exact`, `load(&Embedding, min_score)
  -> Option<LoadHit>`, `dim`, `len`, `is_empty`, `iter` (insertion order), `into_outputs`.
  `Debug` prints only the shape.
- `Context` (§2.1, D11, D12, D23):
  - `new(Arc<dyn Embedder>, ContextConfig) -> Result<Context, ContextError>` (rejects NaN or
    out-of-range `load_min_score`). `ContextConfig { load_min_score: f32 }`, default 0.5, **uncalibrated**.
  - `store(desc, Value)` writes to the top layer. `load(query) -> Option<Loaded>` embeds once, then
    searches top-down; the first layer with a hit ≥ threshold wins. `load_required(query)` turns a miss
    into `NotFound`. `Loaded { description, value, score, layer }`.
  - `enter(&Outputs) -> Result<Frame>`, `exit(Frame) -> Result<Layer>`,
    `with_payload(&Outputs, f) -> Result<(R, Layer), E>`.
  - `depth`, `top`, `embedder`, `config`.
  - `Frame`: move-only plain data (`Send + Sync + 'static`, no lifetimes).
- `DescriptionRegistry<T>` (§2, §2.1, §2.2.1, §2.2.2, D13):
  - `new(Arc<dyn Embedder>, min_score) -> Result<Self, RegistryError>`.
  - `register(desc, item)` rejects an exact duplicate.
  - `resolve(query) -> Option<Resolved>` returns the best match ≥ `min_score`; ties go to the earlier
    registration.
  - `search(query, k)` returns the top-k with no threshold. Also `get_exact`, `iter`, `len`,
    `is_empty`, `min_score`.
- `ContextError` (`#[non_exhaustive]`): `Embed`, `NotFound { query }`, `FrameGone`, `ForeignFrame`,
  `InvalidThreshold { min_score }`, `Internal(&'static str)` (invariant bugs only).
  `RegistryError`: `Duplicate { description }`, `InvalidThreshold { min_score }`, `Embed`.

## Spec amendments (the code is authoritative; the slice spec files were not edited)
- **04:** `push_layer`/`push_payload`/`pop_layer`/`truncate`/`PopRoot` were replaced by `enter`/`exit`
  per **D23**. `Context::new` returns `Result`. The stack is `root` + `above: Vec<(gen_id, Layer)>`.
- **05:** `new` returns `Result` (`InvalidThreshold`). Storage is `FlatIndex<(String, T)>`. An empty
  registry, or `k == 0`, does not embed.
- **03:** added `Layer::dim`, `ContextError::Internal`, and a manual `Debug`.
- **01:** added `InvalidDimension`, `BadOutputCount`, a boxed `Backend`, and `MAX_DIM`.

## How M3 builds `do` on this (D23)
- Resolve the callee with `DescriptionRegistry::resolve`. Then `let f = ctx.enter(&payload)?;` run the
  callee; `let layer = ctx.exit(f)?;`. A wasm host import can hold the `Frame` in a handle table
  between calls, and async code can hold it across `.await`. Native callers can use `with_payload`.
- Exit semantics (rule A):
  - exiting truncates every layer above the frame and returns the frame's own layer;
  - exiting a stale frame (inner after outer, or popped-and-replaced) → `FrameGone`;
  - exiting a frame from another Context → `ForeignFrame`;
  - the stack is unchanged on any error.
- **Security (for M3's reviewer-security):** a callee must not exit frames it did not create. If a guest
  exits an enclosing frame and enters again, it leaves an orphan layer (documented and pinned by
  `callee_exiting_enclosing_frame_leaves_orphan`). The host must scope frame handles per call.
- Open design points for M3:
  - What `do` returns: the whole callee layer (payload + outputs), or only new or changed entries.
    D11's in-place overwrite means an output can replace an input under the same description.
  - Making outputs loadable by the caller: the returned `Layer` keeps its embeddings, so add a move or
    merge API rather than re-embedding with `store`.
  - Async callees: `with_payload` is sync; use `enter`/`exit` directly.
  - The isolation reading: a callee can `load` from caller layers below (top-down search, §2.1);
    "isolated" means its writes are popped with its layer. Record this in Decisions.

## Follow-ups
- **Uncalibrated thresholds:**
  - `ContextConfig::load_min_score` defaults to 0.5, a placeholder (D12).
  - `DescriptionRegistry` `min_score` has no default: callers (M3 `do`, M5 IS1) choose it (D8, D13).
  - Calibrate both with the real EmbeddingGemma embedder on a dev split before trusting hit/miss behaviour.
- `Context::load_ref` (borrowing) if large values make `load`'s clone costly.
- `FlatIndex::search`: a bounded heap of size k for large N with small k.
- `Embedder::embed_checked` in arc-embed (count + dim check), deduplicating `Layer::from_map`'s check.
- `Layer::from_map(Outputs)` by value to avoid clones.
- `indexmap` for O(1) exact lookup if layers or registries grow past ~10^4 entries.
- The counting test embedder is duplicated in `layer.rs` and `context.rs` tests.

## Decisions made (and why)
- D6 decided; D10–D13 (#3); D23 (#16), all recorded in ARCHITECTURE.md. The D6 row notes the key-order
  deviation from Python dicts. The D12 row labels 0.5 uncalibrated.
  The D23 row covers enter/exit rule A, panic safety, error precedence and callee-frame scoping.
- D5 is still **open** (M3, user's decision). Nothing in M1 depends on it.

## Coordination with M2
- M2's EmbeddingGemma backend (PR #14) implements `Embedder` in arc-embed and doesn't change the trait.
- Shared workspace deps: `thiserror = "2"`, `serde_json = "1"` (no `preserve_order`).

## Gotchas
- The SubagentStop gate hook runs the script under `CLAUDE_PROJECT_DIR` but gates the **subagent's
  cwd**. This was verified with a probe implementer.
- With ≤ 8 elements, Rust's unstable sort and select are stable (insertion sort). Use many entries to
  test tie-breaking.
- `FakeEmbedder` is bag-of-words: phrases that share only "the"/"of" already score ≥ 0.5. Choose test
  phrases carefully.
- zsh: in `git show "$B:path"` the `:c…` is parsed as a history modifier. Quote it as `"$B"':path'`.
- Parallel arc-core slices conflict in `lib.rs`/`Cargo.toml`. The second to merge must rebase, and CI
  must re-run on main before approval.

## Resume
```sh
git fetch origin && git switch main && git pull
scripts/gate test
cargo nextest run -p arc-core -p arc-embed
```

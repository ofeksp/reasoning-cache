# Slice 04: arc-core + arc-embed, registry and dispatch call sites (quality)

**Branch:** `quality/04-core` **Depends on:** wave 1 (merged); runs beside 06 (scripts) and 08
(arc-llm)
**Classification:** code; paper semantics or money: no (behaviour-preserving; §2.1 layer and
`do` semantics unchanged); sandbox: no new limit or charge (dispatch's call site of frame entry
changes, its D29 charges and checks do not; see criterion 5)
**Reviewers:** tests, rust, spec, codex. No security: no limit, charge, import or trust boundary
changes. The manager can add it.
**Size:** about 150 production lines touched in `arc-core/src/{layer,context,lib}.rs`,
`arc-core/Cargo.toml`, `arc-embed/src/{index,embedder}.rs`, `arc-host/src/{registry,dispatch,
exec,lib}.rs` and constructor call sites in `arc-host`/`arc-build`; a net reduction

**One-way door:** no. No WIT, manifest, fixture, ledger or on-disk format changes; no open
decision.

Source: `docs/reviews/quality-2026-11-triage.md` B3 and the arc-core part of B8; raw evidence
`docs/reviews/quality-2026-11-codex.md`, "Pass: core" 1-4 and 6, "Pass: embed" 1, "Pass: cross"
2. Track rules: `docs/slices/quality/README.md`.

## Confirmation of the Codex items (lead, at `98568cd`)
- **B3 `Layer` over `FlatIndex<Entry>`: holds** (verified in triage). `Layer` keeps
  `index: FlatIndex<()>` beside `entries: Vec<Entry>` (`layer.rs:40-41`); `load` indexes
  `entries` by `hit.position` with an "out of sync" `ContextError::Internal` (`:203-208`);
  `retain` builds a `Vec<bool>` mask and walks both collections (`:240-249`).
  `DescriptionRegistry` stores `(description, item)` in its `FlatIndex` row already.
- **`Embedding` as shared storage: holds.** `Embedding(Vec<f32>)` (`embedder.rs:74`) derives
  `Clone`; `FunctionLibrary::register` (`arc-build/src/library.rs:154`) and the entry-point
  registry (`arc-build/src/root.rs:513`) clone the whole registry per registration, so every
  existing vector is deep-copied. No API hands out `&mut` to the components.
- **`FunctionRegistry` alias: holds.** `arc-host/src/registry.rs` (98 lines) is a newtype whose
  only own logic is taking `min_score` from `HostConfig::do_min_score` in `new`; the other seven
  methods forward to `DescriptionRegistry<Arc<CacheModule>>`. The executor already refuses a
  registry with another threshold (`exec.rs:470`, `ExecError::RegistryThreshold`), so the
  wrapper is not what enforces the config.
- **Consuming frame entry: holds.** `dispatch::prepare` parses the payload into an owned
  `Outputs` held in `Callee` (`dispatch.rs:116, 165`); `enter` passes `&callee.payload` to
  `Context::enter` (`:181`), and `Layer::from_map` clones every key and value (`layer.rs:116-119`);
  `call` never reads the payload afterwards (only `callee.module`, `:79-81`).

## Goal
Make `Layer` keep each entry in its index row, share embedding vectors between registry
snapshots, replace arc-host's forwarding `FunctionRegistry` with an alias plus a config factory,
let nested `do` move its payload into the callee's layer, and fix the arc-core doc drift.

## Paper reference
§2.1 (memory layers, `do` pushes a layer pre-populated with the payload), §3.4 (flat index),
D10-D13, D23, D25, D27, D29, D51. Semantics unchanged.

## Acceptance criteria
1. **Layer entries live in the index.** `Layer` has one collection: each entry's description and
   value are stored in the same index row as its embedding. The "layer index and entries out of
   sync" internal error and the mask in `retain` are gone. Public behaviour of `Layer` is
   unchanged: entry order (iteration, `into_outputs`: `from_map` in the payload's iteration
   order, which is `Outputs`' order (`value.rs:14-17`), then `store` appends), earlier entry wins
   score ties,
   overwrite of an exact description keeps its position and calls no embedder, `retain` keeps
   order and embeddings and calls no embedder, all error cases and their order as today.
2. **`FlatIndex` gains only narrow key access**: in-place mutable access to keys (not to
   embeddings), and a consuming iteration over keys in insertion order. No public way to change
   an embedding or reorder entries is added. The mutable access's doc says the caller must not
   change the part of the key its embedding was computed from; `Layer` keeps that invariant in
   its types (its entry's description is not reachable mutably from outside `Layer`, and
   `Layer` changes only the value in place), shown by a test that an overwrite keeps the
   description and its search results.
3. **`Embedding` clones share storage.** Cloning an `Embedding` (and so cloning a `FlatIndex`,
   `Layer` or `DescriptionRegistry`) does not copy vector components; the clones are still
   independent values (no interior mutability). `Embedding`'s invariants (non-empty, finite,
   unit length) and its public API (`new`, `as_slice`, `dim`, `dot`, `PartialEq`, `Debug`) are
   unchanged. `Embedding::new` allocates the shared buffer once, with no extra full copy of the
   components beyond today's normalised `Vec`.
4. **`FunctionRegistry` is a type alias** for `DescriptionRegistry<Arc<CacheModule>>`, and an
   empty one is built from the host config (`HostConfig` factory taking the embedder), with
   `min_score = do_min_score` and the same `RegistryError::InvalidThreshold` on a bad value.
   The doc that used to sit on the wrapper (D13 many-to-one, `Clone` keeps embeddings, threshold
   source of truth with `ExecError::RegistryThreshold`) lives on the alias or the factory once.
   Intra-doc links to `FunctionRegistry::new` (`arc-host/src/exec.rs:462`,
   `arc-build/src/library.rs:63`, and any other) point at the factory; `cargo doc` warnings
   for broken links are not introduced.
   Every caller uses the factory or `DescriptionRegistry` directly; `ExecError::RegistryThreshold`
   still refuses a registry built with another threshold.
5. **Nested `do` moves its payload into the callee's layer.** After `do`'s checks pass, the
   parsed payload's keys and values become the callee layer's entries without being copied.
   Unchanged: the embedder sees the keys in batches of at most `MAX_EMBED_BATCH` (64) in payload
   iteration order (D51); if any batch fails, nothing is pushed and the context is as before (no
   partial layer), and `do` returns the same host fault that aborts the invocation as today
   (no scope is pushed on that path, as today); every D29 charge, check and their order in
   `prepare`; and the `max_stored_bytes` payload charge given back on every exit path once the
   scope is pushed. The invariant is carried by the API (a caller that wants to keep its payload
   clones it visibly at its own call site), not by a convention or a flag. The public
   `Context::with_payload` follows `Context::enter`'s payload signature. The top-level
   `Executor::invoke`/`call`/`invoke_named` keep their `&Outputs` signatures.
6. **Docs.** `arc-core`'s crate overview (`lib.rs`) and its `Cargo.toml` `description` say what
   the crate holds today (values, layers, context, description registry, the threshold rule)
   and that the runtime primitives live in `arc-host` (D25). `Context::enter` no longer says
   "one batch"; it links to `Layer::from_map` for the batching and atomicity rule, which is
   stated only there. `DescriptionRegistry`'s `Clone` doc no longer says it copies the stored
   embeddings (it shares them). ARCHITECTURE text that names `FunctionRegistry::new` is updated
   to the factory (wording only).
7. **Net reduction.** The PR lists before/after line counts for every touched file, production
   and test separately (production = a file's lines above its `#[cfg(test)] mod tests`, or the
   whole file outside `tests/` dirs and `src/tests/`; test = the rest); production lines go
   down overall.

## Bounds
None: no limit, budget or charge changes. Criterion 5 keeps the D51 batch bound and the D29
charges exactly; the existing tests listed below must pass unchanged in what they assert.

## Validation rules for model output
n/a (the `do` payload's parsing and validation in `prepare` are unchanged).

## Tests to add first
Mutation-confirmed: the PR shows each fails on a hand-made mutant of the code it guards.
- `arc_embed::index::tests::keys_mut_edits_in_place` (or similar name): editing keys through
  the new mutable access keeps order, `len` and every embedding (search results unchanged).
- `arc_embed::index::tests::into_keys_in_insertion_order`: the consuming iteration yields keys
  in insertion order, also after a `remove_where`.
- `arc_embed::embedder::tests::clone_shares_components`: a cloned `Embedding` points at the same
  component buffer (`as_slice().as_ptr()` equal) and compares equal.
- `arc_core::registry::tests::clone_reuses_embeddings_and_is_independent` (exists): extend it to
  show a clone shares the stored vectors' buffers.
- `arc_core::layer::tests::from_map_moves_values` (or similar): building a layer from an owned
  payload keeps a large string value's heap buffer (pointer identity before and after), so it
  is moved, not copied; and a failing batch returns an error with no layer (existing
  `context_enter_with_a_failing_chunk_pushes_nothing` and `a_bad_first_batch_stops_before_the_next`
  keep covering atomicity and the stop-on-failure rule).
- `arc_host` constructor: a `HostConfig` with an out-of-range `do_min_score` makes the factory
  return `RegistryError::InvalidThreshold` (move or adapt the existing test, if one exists).
- `arc_core::layer::tests::store_overwrites_exact_description` (exists): also asserts the
  description and a search hit on it are unchanged after the overwrite (criterion 2).

Existing tests that must keep passing with only API-forced edits: all of `arc-core`'s layer,
context and registry tests (notably `from_map_chunks_keys_into_bounded_batches`,
`store_overwrites_exact_description`, `ties_prefer_earlier_entry`, `retain_keeps_embeddings`,
`overwrite_then_append_stays_in_sync`), `arc-host` dispatch tests
(`do_payload_counts_against_stored_bytes`, `do_payload_bytes_released_on_return`,
`validate_rejects_a_bad_do_min_score`), and the `*_alloc.rs` binaries. API-forced edits are expected at about 30 test and doctest call
sites of `Context::enter`, `Context::with_payload`, `Layer::from_map` and
`FunctionRegistry::new` (arc-core unit tests and doctests, `arc-core/tests/reexports.rs`,
arc-host unit tests and `tests/*.rs`, arc-build tests).

## Platform-specific tests
None.

## Out of scope
- arc-llm, arc-build internals (only `FunctionRegistry` constructor call sites change there),
  scripts.
- Test-infrastructure consolidation (shared `FakeEmbedder` wrappers, `outputs` helpers): slice 05.
- Gemma `prepare`, the Gemma `Context` error, `FakeEmbedder::add_token` (triage C).
- Changing `Executor`'s public payload signatures.

## Alternatives considered
n/a (not a one-way door). Lead's note for criterion 5, not binding: the simplest shape that
meets "carried by the API" is a single owned entry path (`Layer::from_map` and `Context::enter`
take `Outputs` by value) with borrowed callers cloning at the call site, rather than an owned and
a borrowed variant side by side; the implementer may pick another if it is no larger.

## Spec review
`reviewer-spec` on `docs/slices/quality/04-core.md` at `bd7930581f854c0d6f6ba617a3c25775f2538b5d`:
0 blocker, 0 major, 6 minor (cited), all folded in
(https://github.com/ofeksp/reasoning-cache/pull/122#issuecomment-7111780039): the stale-key
invariant on `FlatIndex` mutable keys (criterion 2), `Context::with_payload` and the test call
sites (criterion 5, tests), the `enter`-failure path's charge wording (criterion 5),
`Embedding::new`'s allocation (criterion 3), the `DescriptionRegistry` `Clone` doc and dangling
`FunctionRegistry::new` links (criteria 4, 6), payload order is `Outputs`' order, and the
production/test line-count rule (criterion 7).

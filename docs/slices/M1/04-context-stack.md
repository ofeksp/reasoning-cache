# Slice 04: Context layer stack (M1)

**Branch:** `m1/04-context-stack` **Depends on:** 03
**Reviewers:** spec, rust, tests

## Goal
`Context`: a stack of `Layer`s with top-down `load`, `store` into the current layer, and push/pop
that `do` (M3) uses to run a callee in a payload-prefilled layer.

## Paper reference
§2.1: "The Context object maintains a stack of memory layers"; `load` "searches the layers
top-down, returning the best match from the most local scope"; "Each invocation of do() pushes a
new layer and pops it upon completion"; the callee "accesses its inputs via load()" and "stores its
outputs into the same layer". Threshold and miss behaviour are unspecified: see D12.

## Design (binding)
- `crates/arc-core/src/context.rs`:
  - `#[derive(Debug, Clone, Copy, PartialEq)] pub struct ContextConfig { pub load_min_score: f32 }`
    with `Default` = 0.5 (D12; calibrate on dev split with the real embedder).
  - `pub struct Context { embedder: Arc<dyn Embedder>, config: ContextConfig, layers: Vec<Layer> }`.
    Always has at least one (root) layer.
  - `Context::new(embedder: Arc<dyn Embedder>, config: ContextConfig) -> Self` (one empty root layer).
  - `depth(&self) -> usize` (number of layers, ≥ 1); `top(&self) -> &Layer`; `embedder()`; `config()`.
  - `store(&mut self, description: &str, value: Value) -> Result<(), ContextError>` → top layer.
  - `load(&self, query: &str) -> Result<Option<Loaded>, ContextError>`: embed `query` **once**, then
    for each layer from top to root call `Layer::load(&q, load_min_score)`; return the first hit
    (the most local layer that has any entry ≥ threshold), even if a deeper layer has a higher score.
    `Loaded { pub description: String, pub value: Value, pub score: f32, pub layer: usize }`
    (`layer` = index from root, 0 = root). Miss → `Ok(None)`.
  - `load_required(&self, query) -> Result<Loaded, ContextError>` → `ContextError::NotFound` on
    miss. Its message may include the query (it is a description written by B, not user data) but
    never values.
  - `push_layer(&mut self, layer: Layer) -> Result<usize, ContextError>`: layer dim must match the
    embedder (`DimensionMismatch` otherwise); returns new depth.
  - `push_payload(&mut self, payload: &Outputs) -> Result<usize, ContextError>`:
    `Layer::from_map` + push.
  - `pop_layer(&mut self) -> Result<Layer, ContextError>`: `ContextError::PopRoot` if only the root
    remains.
  - `truncate(&mut self, depth: usize)`: pops down to `depth` (clamped to ≥ 1); for unwinding after
    a failed callee.
  - `with_payload<R, E: From<ContextError>>(&mut self, payload: &Outputs,
    f: impl FnOnce(&mut Context) -> Result<R, E>) -> Result<(R, Layer), E>`: push, run `f`, and
    **always** restore the depth from before the push (even when `f` errors or pushed extra layers
    and forgot to pop), returning `f`'s result together with the popped callee layer (so `do` can
    read outputs the callee `store`d). This is the shape `do` needs in M3.
- Re-export `Context`, `ContextConfig`, `Loaded`, `Layer`, `LoadHit`, `ContextError` from the root.

## Acceptance criteria
- [ ] New context has depth 1; `pop_layer` on it returns `PopRoot`.
- [ ] `load` prefers a matching entry in a higher layer over a better-scoring one in a lower layer
      (most local scope wins); falls through to lower layers when upper layers have nothing above
      threshold.
- [ ] `load` embeds the query exactly once regardless of depth (counting embedder).
- [ ] `load` miss → `Ok(None)`; `load_required` miss → `NotFound`.
- [ ] `store` writes to the top layer only; after `pop_layer` the stored value is gone from the
      context and present in the returned layer.
- [ ] `with_payload`: payload visible to `f` via `load`; depth restored after success, after `f`
      returns `Err`, and when `f` leaves extra layers pushed; returned layer contains payload plus
      anything `f` stored.
- [ ] Nested `with_payload` (callee calls callee) shadows outer payload keys and restores them.
- [ ] Pushing a layer of the wrong dimension is an error and leaves depth unchanged.
- [ ] Doc comments cite §2.1 and D12.

## Tests to add first
- `arc_core::context::tests::new_context_has_root_and_cannot_pop_it`
- `arc_core::context::tests::most_local_scope_wins_over_higher_score`
- `arc_core::context::tests::falls_through_to_lower_layers`
- `arc_core::context::tests::query_embedded_once`
- `arc_core::context::tests::miss_is_none_and_required_errors`
- `arc_core::context::tests::store_goes_to_top_and_pops_with_it`
- `arc_core::context::tests::with_payload_restores_depth_on_ok_err_and_leak`
- `arc_core::context::tests::nested_payloads_shadow_and_restore`
- `arc_core::context::tests::push_wrong_dim_rejected`

## Out of scope
- `do` itself and function resolution (M3; uses slice 05's registry). `d_type` coercion. Async.

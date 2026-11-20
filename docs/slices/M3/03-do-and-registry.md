# Slice 03: `do`, function registry, outputs (M3)

**Branch:** `m3/03-do-and-registry` **Depends on:** 02
**Reviewers:** spec, rust, tests, security

## Goal
`do(description, payload)` resolves a callee by meaning through a function registry, runs it in
a fresh layer of the **same** Context and Store, and returns its outputs as an `outputs` resource
the caller can `load` from without re-embedding. The guest never holds a frame (D23, D27).

## Paper reference
§2.1: `do` "dispatches to the callee found by semantic search over the function registry";
"Each invocation of do() pushes a new layer and pops it upon completion"; the callee "stores its
outputs into the same layer". Figure 2 calls `load` on a returned output dict. §2: functions are
addressed by natural-language descriptions, not names.

## Design (binding)
- `HostConfig` gains `max_call_depth` (16), `max_outputs_handles` (1024) and `do_min_score`
  (0.5), per D29.
- `FunctionRegistry` = `arc_core::DescriptionRegistry<Arc<CacheModule>>` (or a thin wrapper)
  with `min_score = HostConfig::do_min_score` (default 0.5, **uncalibrated**, D29). Many
  descriptions → one module is allowed (D13).
- `Executor::invoke` takes the registry (by `&`/`Arc`) so nested `do` can resolve.
  Add a top-level `Executor::call(&self, ctx, registry, description, payload) -> Result<Invocation,
  ExecError>` that resolves the entry function the same way (`ExecError::NotFound` on a miss).
- `do` import (wired with `Linker::func_wrap`, which gives `StoreContextMut`):
  1. Validate `description` (`max_text_bytes`) and `payload` (JSON object, size/depth limits;
     non-object → `invalid-json`).
  2. `registry.resolve(description)`; miss → `not-found(description)` returned to the guest.
  3. Depth check: current call depth + 1 > `max_call_depth` → `limit` returned to the guest.
  4. `ctx.enter(payload)` → instantiate the callee in the same Store (shared fuel, shared epoch
     budget, `max_instances` counts every instance created) → call `run` →
     `ctx.exit(frame)` **before** inspecting the result, on every path.
  5. Callee `Ok(())` → filter its layer to its written set (`Layer::retain`, D27) → push into
     the **caller instance's** resource table → `Ok(outputs)`. Callee `Err(msg)` →
     `callee-failed(msg truncated)`. Callee trap → the import returns the trap as a host
     `Err`, so the whole invocation aborts (D31); the frame was already exited in step 4.
- Frame isolation (D23, D27, security-mandatory):
  - Frames never cross the WIT boundary; no import can exit or enter a frame except `do`, which
    exits exactly the frame it entered.
  - Store data keeps a stack of active call scopes `{frame_depth, written: BTreeSet<String>,
    description}`. `store` marks the top scope; on exit, assert (return `ExecError::Host`, not
    panic) that `ctx.depth()` equals the depth recorded at entry.
  - The `outputs` resource table belongs to the calling scope; a handle created in a callee
    is dropped with that callee's instance and cannot be used by the caller. Bound the number of
    live `outputs` handles per invocation (`max_outputs_handles`, default 1024, D29).
- `outputs` resource methods: `load(query)` searches **only** that outputs layer (threshold =
  `ctx.config().load_min_score`), `get(description)` is exact, `to-json()` returns the JSON object.
  Dropping the handle frees it.
- Narration entries get `depth` and the callee's **resolved registry description** (not the
  caller's query).

## Acceptance criteria
- [ ] Caller → `do("double a number", {"the number": 7})` → callee stores `"the doubled number"
      = 14` → caller `outputs.load("doubled")` returns 14; caller stores it; top-level outputs =
      caller's written set only.
- [ ] `do` resolves by meaning: the query differs in wording from the registered description and
      still resolves (FakeEmbedder overlap); an unrelated query → `not-found` to the guest, which
      can handle it.
- [ ] The callee can `load` the caller's stored values (layers below, §2.1); the caller cannot
      `load` the callee's stores after `do` returns except through `outputs`.
- [ ] Recursion bomb (a function whose `do` resolves to itself) → `limit` at `max_call_depth`,
      not a stack overflow; `ctx.depth()` unchanged afterwards.
- [ ] Callee trap (`spin` callee) aborts the whole invocation with `OutOfFuel`; `ctx` unchanged.
      Callee `Err` → caller sees `callee-failed` and can still succeed.
- [ ] Fuel is shared: a callee that burns most of the fuel leaves the caller less (assert via a
      small budget where caller-only succeeds but caller+callee runs out).
- [ ] Instance count is bounded by `max_instances` (fan-out of many sequential `do`s past the
      limit → `ResourceLimit` or `limit`; document which).
- [ ] Narration is ordered and labelled by depth and resolved description.
- [ ] Doc comments cite §2, §2.1, Figure 2, D13, D23, D27, D29, D31.

## Tests to add first
Guests: `caller-double`, `double`, `self-recurse`, `fanout`, `call-spin`, `call-err`,
`try-unrelated`, `callee-loads-caller`.
- `arc-host::tests::do_*` for each criterion, all asserting `ctx` depth/contents before == after.
- `arc-host::tests::outputs_load_does_not_reembed` (counting embedder: only the query is
  embedded on `outputs.load`).

## Out of scope
- LLM/tool primitives (slice 04). Entry-point registry and IS1 matching (M5).
- Calibrating `do_min_score`.

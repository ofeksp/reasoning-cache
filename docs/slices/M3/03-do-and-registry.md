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
- **One set of per-invocation counters for the whole `do` tree (manager, binding; security R2
  on #50).** Fuel, guest-time, embedder calls (`max_embed_calls`), parsed JSON bytes
  (`max_parsed_json_bytes`), stored entries/bytes (`max_stored_entries`, `max_stored_bytes`),
  narration entries/bytes and live `outputs` handles live in the single `HostState` of the
  top-level Store and are never reset or re-created for a callee. `do`'s own work counts too:
  embedding `description` for `registry.resolve` is one embedder call, `payload` counts towards
  parsed bytes, and a callee's `outputs.load` query is one embedder call. Stored entries/bytes are
  **not** given back when a callee's layer is popped (its written set may live on in an `outputs`
  handle); an overwrite within the same layer still replaces the old size.
- **`max_memories` must not block nested instantiation (manager, binding; rust R2 on #50).**
  The store limiter counts linear memories per Store, and a `do` tree shares one Store, so the
  current default `max_memories = 1` fails the first nested `do`. Fix: `max_memories` counts
  memories per Store and defaults to `max_instances` (64); `validate` rejects
  `max_memories < max_call_depth + 1`. Because every instance may now own a 64 MiB memory, add
  `max_total_memory_bytes` (default 256 MiB, **uncalibrated**, D29): a custom
  `wasmtime::ResourceLimiter` (replacing or wrapping `StoreLimits`) refuses growth when the sum
  of all linear memories in the Store would exceed it, alongside the per-memory 64 MiB cap.
  Record both in the D29 row. (If the implementer finds a cleaner per-instance count, it may
  propose it in the PR, but both criteria below must hold.)
- The `outputs` resource is bound with its **own** host resource type
  (`ResourceType::host::<OutputsRep>()` or bindgen's), never `()`: the WASI stub resources use
  `()`, and a shared type would let a stub handle pass as an `outputs` handle (carried caveat).
- `outputs` resource methods: `load(query)` searches **only** that outputs layer (threshold =
  `ctx.config().load_min_score`), `get(description)` is exact, `to-json()` returns the JSON object.
  `get` and `to-json` return `result<_, host-error>` (D26 amendment, review round 1), so the
  returned-bytes budget can refuse them with `limit`. Dropping the handle frees it.
- Narration entries get `depth` and the callee's **resolved registry description** (not the
  caller's query); that description is already counted in `max_narration_bytes` (02).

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
- [ ] **Shared counters (binding):** for each of `max_embed_calls`, `max_parsed_json_bytes`,
      `max_stored_entries`, `max_stored_bytes`, `max_narration_entries` and
      `max_outputs_handles`, a test where caller + callee together exceed the cap but each alone
      would not → `limit` at the call that crosses it (in whichever of caller/callee makes it).
      A fan-out of K sequential `do`s each doing M embeds hits `max_embed_calls` at call ⌈cap/M⌉,
      not later. `do`'s resolve counts as an embedder call.
- [ ] **Nested instantiation (binding):** with `HostConfig::default()`, a `do` chain of depth
      `max_call_depth` instantiates and succeeds (no `Instantiate`/`ResourceLimit` from
      `max_memories`); `validate` rejects `max_memories < max_call_depth + 1`; a callee that
      grows memory so the Store total exceeds `max_total_memory_bytes` (each memory under
      64 MiB) aborts the invocation (`ResourceLimit` or trap, documented) with `ctx` unchanged.
- [ ] `outputs` uses its own host resource type (not `()`); a test or compile-time check shows a
      WASI-stub resource handle is not accepted where an `outputs` handle is expected.
- [ ] Doc comments cite §2, §2.1, Figure 2, D13, D23, D27, D29, D31.

## Tests to add first
Guests: `caller-double`, `double`, `self-recurse`, `fanout`, `call-spin`, `call-err`,
`try-unrelated`, `callee-loads-caller`.
- `arc-host::tests::do_*` for each criterion, all asserting `ctx` depth/contents before == after.
- `arc-host::tests::do_shared_counters_*` (one per cap above) and
  `do_nested_default_config`, `do_total_memory_cap`.
- `arc-host::tests::outputs_load_does_not_reembed` (counting embedder: only the query is
  embedded on `outputs.load`).

## Out of scope
- LLM/tool primitives (slice 04). Entry-point registry and IS1 matching (M5).
- Calibrating `do_min_score` or the other D29 defaults (slice 05). `max_embed_bytes` (slice 05
  follow-up from 02). The returned-bytes budget for `load` is done here (`max_returned_bytes`,
  review round 1 of #56).

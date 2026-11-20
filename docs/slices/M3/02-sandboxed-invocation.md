# Slice 02: sandboxed invocation — load, store, narrate, limits (M3)

**Branch:** `m3/02-sandboxed-invocation` **Depends on:** 01
**Reviewers:** spec, rust, tests, security

## Goal
Run one compiled cache function against a `Context` with a payload layer, wiring `load`,
`store` and `narrate`, under fuel, epoch, memory and size limits, and return its outputs plus a
narration trace. Every way the guest can fail aborts the invocation and leaves the `Context`
exactly as it was (D29, D31).

## Paper reference
§2.1: `do` pushes a layer "pre-populated with the given payloads"; the callee "accesses its
inputs via load()" and "stores its outputs into the same layer"; `load` "searches the layers
top-down"; "Each invocation of do() pushes a new layer and pops it upon completion". `narrate`
records the explanation trace returned with the output (§2, §2.2.2 IS4).

## Design (binding)
- `HostConfig` gains the D29 limits (all `pub` fields, `Default` = the D29 values, doc comment
  says "uncalibrated"): `fuel_per_invocation: u64`, `epoch_tick: Duration`,
  `guest_time_budget: Duration`, `max_memory_bytes: usize`, `max_instances: u32`,
  `max_tables: u32`, `max_table_elements: usize`, `max_json_bytes: usize`, `max_json_depth: usize`,
  `max_text_bytes: usize` (descriptions, queries, narration lines), `max_narration_entries: usize`,
  `max_narration_bytes: usize`. `HostConfig::validate()` rejects zeros.
- `Executor` (owns `HostEngine`, an epoch ticker, `HostConfig`):
  - The ticker is one background thread calling `engine.increment_epoch()` every `epoch_tick`;
    it stops when the `Executor` is dropped (no leaked thread; test it).
  - `Executor::invoke(&self, ctx: &mut Context, module: &CacheModule, payload: &Outputs)
    -> Result<Invocation, ExecError>`. The executor is **synchronous** (D25); async callers use
    `spawn_blocking`. Because `Store<T>` needs `T: 'static`, move the `Context` into the store data
    for the call and put it back on every path (e.g. `std::mem::replace` with a placeholder built
    from the same embedder/config); the caller's `ctx` must be identical afterwards on success and
    failure, except that nothing persists from the call.
  - Steps: `ctx.enter(payload)` → new `Store` (fresh per top-level invocation) with
    `StoreLimitsBuilder` (memory, instances, tables, table elements, `trap_on_grow_failure(true)`),
    `set_fuel(fuel_per_invocation)`, epoch deadline 1 tick + `epoch_deadline_callback` (below) →
    instantiate via a `Linker` that defines `arc:cache/host` and binds the 14 baseline WASI
    interfaces as traps (`define_unknown_imports_as_traps` is acceptable **only** because
    `CacheModule::compile` already rejected anything outside the allowlist; assert that in a
    comment and a test) → call `run` → `ctx.exit(frame)` **on every path** → filter outputs.
  - Epoch callback = guest-time budget: store data accumulates time spent inside host imports;
    the callback computes `elapsed_since_start − time_in_host`; if ≥ `guest_time_budget` →
    trap (`ExecError::Timeout`), else `UpdateDeadline::Continue(1)`. A slow host import (e.g. a
    future LLM call) must not by itself time the guest out.
  - `Invocation { outputs: Outputs, narration: Vec<NarrationEntry> }`,
    `NarrationEntry { depth: usize, function: String, text: String }` (`function` = the
    description the function was invoked under, or `"<entry>"` for a direct invoke; `depth` = call
    depth, 0 for the entry function). Add `invoke_named(…, description: &str)` or a field; the
    implementer picks, slice 03 needs it.
  - **Outputs = written set (D27):** the descriptions the function `store`d while its frame was
    top (last write wins), including ones that overwrote a payload entry; payload entries it did
    not write are **not** outputs. `arc-core` gets one small addition for this: `Layer::retain(
    &mut self, keep: impl FnMut(&str) -> bool)` that keeps embeddings (no re-embed); test it in
    arc-core.
- Imports in this slice:
  - `load(query)`: `Context::load` (top-down, D12). `Ok(None)` on miss. Query over
    `max_text_bytes` → `limit`.
  - `store(description, value)`: parse JSON with the depth/size limits (`serde_json` with a
    byte-size check before parsing and a depth check; never `unbounded_depth`), store in the top
    layer; mark written. Bad JSON → `invalid-json` (message without the payload text). Over limit
    → `limit`.
  - `narrate(text)`: append; over `max_text_bytes`, `max_narration_entries` or
    `max_narration_bytes` → `limit` (the guest decides whether to continue).
  - `do`, `lm`, `extract`, `convert`, `smart-convert`, `invoke-tool`: return
    `unsupported("<name> not available in this host")` until slices 03/04.
  - `outputs` resource: not reachable yet (only `do` creates one).
- Errors (D31): a guest `Err(msg)` from `run` → `ExecError::Guest(String)` truncated to
  `max_text_bytes`. Any trap (fuel, epoch, memory, `unreachable`/panic, a baseline-WASI trap stub)
  → typed variants `OutOfFuel`, `Timeout`, `ResourceLimit`, `Trap(String)`, distinguished via
  `wasmtime::Trap` downcasts, never by matching message text. Host-side faults (embedding error,
  invariant bug) → `ExecError::Host(…)`, also aborting. `ExecError` is `#[non_exhaustive]`
  (`thiserror`).
- No `unsafe`; no `wasmtime-wasi`; no filesystem, env, clock or random reachable from a guest.

## Carried caveats (binding; from security on #29 and the 01b handoff)
- Never link a real implementation under an allowed WASI interface name: `CacheModule::compile`
  checks import *names*, not instance contents, so the 14 baseline WASI interfaces are traps only.
- `define_unknown_imports_as_traps` can return `Err` (core-module or component-type imports):
  map it to an `ExecError`, never `unwrap`/panic.
- Stub resources use `ResourceType::host::<()>`; never put `()` behind a real resource type
  (slice 03's `outputs` resource must use its own host type).
- Instantiation and binding APIs take `&CacheModule`, never a raw `&Component`, so nothing
  bypasses `compile`.
- The memory cap comes **only** from `StoreLimits` (a module declaring a 4 GiB max compiles fine);
  the `grow` test must use a module whose declared maximum exceeds `max_memory_bytes`.
- Swapping the `Context` into the store: if `arc-core` lacks what is needed to build a cheap
  placeholder (e.g. access to the embedder/config), add the smallest `pub` accessor or
  constructor to `arc-core` with a test; do not clone layers.
- Guest crates are built through the existing slice-01 test helper path (prefetch with
  `cargo fetch --manifest-path guests/Cargo.toml --locked`); new guest crates are added to the
  `guests/` workspace and `guests/Cargo.lock`, with no new third-party guest dependencies.
- Linux-only behaviour (if any) is exercised on CI only; say so in the PR.

## Acceptance criteria
- [ ] `echo` runs; narration is `[{depth 0, "<entry>", "echo"}]`; outputs empty.
- [ ] A guest that loads two payload values, stores their sum and narrates returns exactly
      `{sum}` as outputs, not the payload.
- [ ] Overwriting a payload description makes it an output with the new value (D11 + D27).
- [ ] A guest can `load` a value from a layer **below** its payload layer (§2.1 top-down), and its
      stores are gone from `ctx` after the call.
- [x] Each of these leaves `ctx.depth()` and every layer unchanged and returns the right
      `ExecError`: infinite loop (`OutOfFuel`); infinite loop with fuel set very high
      (`Timeout`); `memory.grow` past the limit (`ResourceLimit`); `panic!`/`unreachable`
      (`Trap`); calling `std::env::vars()` (`Trap`, via the WASI stub, proving env is not
      readable); guest `Err` (`Guest`).
- [x] Clocks are unreachable (amended in review of #50): with the pinned toolchain std's
      `Instant::now()` also links `wasi:clocks/wall-clock`, so the `instant` guest is rejected
      by `CacheModule::compile` (`ForbiddenImport`), and a hand-written component calling the
      allow-listed `wasi:clocks/monotonic-clock#now` gets `Trap` from the WASI stub.
- [ ] A host import that sleeps longer than `guest_time_budget` (test-only import or a test hook)
      does not cause `Timeout`; guest CPU after it still counts.
- [ ] JSON over `max_json_bytes`, nested deeper than `max_json_depth`, or invalid →
      `limit`/`invalid-json` returned to the guest (not a trap, not a host panic).
- [ ] Narration limits enforced; the trace returned on success is bounded.
- [ ] Dropping the `Executor` stops the ticker thread.
- [ ] Doc comments cite §2.1, D11, D12, D27, D29, D31.

## Tests to add first
New guests in `guests/` (one crate each, tiny): `sum` (load two, store sum, narrate),
`overwrite-input`, `load-below`, `spin` (loop forever), `grow` (allocate until failure), `panic`,
`env-read`, `instant`, `guest-err`, `bad-json` (stores `"{"`), `deep-json` (stores 200 nested
arrays), `narrate-flood`.
- `arc-host::tests::invoke_*` for each acceptance criterion above, each asserting
  `ctx.depth()` and the root layer's contents before == after.
- `arc-core::layer::tests::retain_keeps_embeddings` (no embedder call during `retain`, `load`
  still finds the kept entries).

## Out of scope
- `do`, the function registry, the `outputs` resource (slice 03).
- LLM/tool primitives (slice 04).
- Calibrating any limit: defaults are placeholders (D29).

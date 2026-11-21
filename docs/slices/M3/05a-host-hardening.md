# Slice 05a: host hardening before the e2e (M3)

**Branch:** `m3/05a-host-hardening` **Depends on:** 03, 04 (both merged)
**Reviewers:** spec (different model than the implementer), rust, tests, security (mandatory)

Slice 05 was split by the lead (manager's criterion 4): 05a closes the binding hardening items
from handoffs M3-03 Next §3 and M3-04 Next §1; 05b (`05b-gsm8k-cache-e2e.md`) adds the e2e cache
and calibrates every D29 default on it. 05a changes behaviour and adds caps; it does **not**
change existing default values (calibration is 05b).

## Goal
Every host-side resource a guest can drive is bounded by a per-invocation or per-executor cap,
the component cache can neither grow without bound nor wedge the executor, and the limits that
05b will calibrate exist and are tested.

## Paper reference
n/a (host sandbox, D29/D31). Paper concept touched: `do` (§2.1) payload frames.

## Design (binding; lead decisions under D29, which is "proposed")
1. **Component cache (`PreCache`, `exec.rs`).**
   - Bounded by a new `HostConfig::max_cached_components` (default 256, zero rejected by
     `validate`). On insert past the bound, evict the least recently used entry (a `BTreeMap`
     plus a use counter is fine; no new dependency).
   - Linking (`linker` + `instantiate_pre`) runs **without** holding the lock: look up under the
     lock, release, link, re-lock and insert (if another thread inserted meanwhile, keep either).
   - A poisoned lock is recovered with `PoisonError::into_inner` (the map is never left
     half-updated), never returned as an error. The "component cache lock poisoned" error path
     goes away.
2. **`do` payloads under a memory cap (`dispatch.rs`).** The payload's JSON text length of every
   live callee frame counts against `max_stored_bytes` (live stored bytes) from before the
   callee is instantiated until its frame exits, on every path (ok, `Err`, trap). Over it → the
   caller's `do` gets `limit` and the callee is not run. Payload bytes are given back when the
   frame exits (unlike stored entries of a popped callee, which stay charged per D29). Record in
   D29.
3. **`max_instances` (and `max_memories`).** wasmtime counts instances per `Store` for the
   store's lifetime, so dead callees cannot be un-counted inside one store. Unless the
   implementer finds a supported way to count only live instances (state the evidence in the PR),
   do this:
   - measure the instances and linear memories one guest built by `build_guest` takes on the
     pinned toolchain (a test asserts the numbers, so a toolchain change shows up);
   - `validate` rejects `max_instances < per_guest_instances * (max_call_depth + 1)` (and the
     same for `max_memories`), so a full-depth chain always fits; adjust the defaults only if the
     current ones fail this check;
   - document in D29 and in the `max_instances` doc comment that it is a per-invocation budget
     for the **total** number of instantiations (dead callees included), and how many sequential
     callees the default allows.
4. **Early-rejecting imports are charged (M3-04 Next §1.2; lead decision: charge).** New
   per-invocation cap `HostConfig::max_import_arg_bytes` (default 64 MiB, zero rejected), shared
   by the `do` tree: the byte length of every string/JSON argument of every guest import
   (`load`, `store`, `narrate`, `do`, `outputs.*` string args, `lm`, `extract`, `convert`,
   `smart-convert`, `invoke-tool`) is charged **before** any other work, including calls that are
   then rejected by a size check, a parse error or `unsupported`. Over it → `limit`. Calls with
   empty arguments stay bounded by fuel (document this).
5. **`max_embed_bytes` (slice-02 follow-up).** New per-invocation cap (default 16 MiB, zero
   rejected), shared by the `do` tree: the UTF-8 byte length of every text handed to the embedder
   (load queries, stored descriptions, `do` descriptions, payload keys, `outputs.load` queries) is
   charged before embedding; over it → `limit`. `max_embed_calls` stays.
6. **Top-level `load` charges before it serialises (M3-03 Next §4).** Serialise into a writer
   bounded by the remaining `max_returned_bytes`, so a refused `load`/`outputs.load` stops
   serialising at the budget instead of after the whole value. The description argument is
   covered by item 4.
7. **`FakePrimitives` visibility (M3-04 Next §1.4; lead decision: feature).** Move it (and
   `PrimitiveCall`) behind a new `arc-host` cargo feature `test-support` (off by default). The
   crate's own tests enable it (e.g. `arc-host` as its own dev-dependency with the feature, or
   `cfg(any(test, feature = "test-support"))`); `NoPrimitives` stays public. `scripts/gate`
   already runs `--all-features`; a build of `arc-host` without features must not export
   `FakePrimitives`. Record in D26.
8. **Small M3-03 Next §4 fixes in touched code:** a test for the `ctx.depth` mismatch guard in
   `dispatch.rs::exit` (if no guest can reach it, unit-test the function directly);
   `check_registry` accepts `-0.0` vs `0.0` (plain `==` on `f32`; NaN is already rejected by
   `validate`); the slice-03 spec (around line 70) shows `get`/`to-json` returning
   `result<_, host-error>`.

## Acceptance criteria
- [ ] `PreCache` holds at most `max_cached_components` entries (LRU eviction); a module evicted
      earlier re-links and still runs.
- [ ] A poisoned cache lock does not fail later invocations.
- [ ] The cache lock is not held across `linker`/`instantiate_pre` (code + doc comment; a test if
      practical).
- [ ] Live `do` payload bytes count against `max_stored_bytes` and are released when the callee
      frame exits (ok, `Err` and trap paths); a payload that would exceed it → `limit`, callee
      not run.
- [ ] Per-guest instance/memory counts measured and asserted; `validate` enforces the
      depth-based minimum for `max_instances` and `max_memories`; a `max_call_depth`-deep chain
      runs at the defaults; past the total-instantiation budget a `do` gets `limit`.
- [ ] `max_import_arg_bytes` charges every import's arguments before any work, including a
      failing `convert`; over it → `limit`; shared across the `do` tree.
- [ ] `max_embed_bytes` charges every embedded text; over it → `limit`; shared across the `do`
      tree.
- [ ] A `load` refused by `max_returned_bytes` stops serialising at the budget (test with a value
      larger than the remaining budget).
- [ ] `FakePrimitives`/`PrimitiveCall` are exported only with feature `test-support`.
- [ ] `ctx.depth` guard tested; `-0.0`/`0.0` thresholds accepted; slice-03 spec drift fixed.
- [ ] D29 records every new cap and default (marked **uncalibrated**; 05b calibrates) and the
      `max_instances` semantics; the WIT is unchanged.
- [ ] `scripts/gate test` passes; no paid API call anywhere; no fallbacks (D17).

## Tests to add first (in `crates/arc-host/src/tests/`)
- `dispatch::component_cache_is_bounded_lru`, `dispatch::component_cache_recovers_from_poison`
- `dispatch::do_payload_counts_against_stored_bytes`,
  `dispatch::do_payload_bytes_released_on_return` (ok, `Err`, trap)
- `dispatch::instances_per_guest_is_measured`, `dispatch::validate_requires_depth_instances`,
  `dispatch::full_depth_chain_runs_at_defaults`, `dispatch::total_instantiation_budget_gives_limit`
- `primitives::failing_convert_is_charged`, `dispatch::import_arg_bytes_shared_across_do_tree`
- `invoke::embed_bytes_cap_gives_limit`, `dispatch::embed_bytes_shared_across_do_tree`
- `invoke::refused_load_stops_at_budget`
- `dispatch::exit_rejects_depth_mismatch`, `dispatch::registry_threshold_negative_zero`

## Out of scope
- Changing existing default values or removing "uncalibrated" (05b).
- The e2e cache and `docs/caches/README.md` (05b). The arc-llm adapter (06).
- The remaining M3-03 Next §4 items (instantiation catch-all, slow `do_guest_time_is_shared`):
  listed in the 05a handoff.

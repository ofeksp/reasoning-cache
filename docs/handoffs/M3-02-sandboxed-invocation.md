# Handoff: M3 / 02-sandboxed-invocation (2026-11-20)

**From:** M3 lead session for slice 02 (worktree `eager-grothendieck-3e66bb`). **To:** the next M3 lead, for slice 03, via the manager.
Read this with `docs/handoffs/M3-01-wit-and-toolchain.md` and `docs/handoffs/M3-01b-source-gate.md` (still valid), `docs/slices/M3/03-do-and-registry.md` and ARCHITECTURE D25–D31.

## Done
- **Slice 02:** sandboxed invocation with `load`/`store`/`narrate`, fuel, epoch guest-time budget and store limits. PR #50, merged at `85fdd41` after manager approval.
  - **Reviews:** two rounds. Spec ran on Sonnet (the implementer on Opus); rust, tests and security also reviewed. Security signed off in round 2.
  - **Round 1:** found host-import DoS that the spec didn't cover. A `load`/`store` loop evaded the guest-time budget (host time is excluded and fuel per call is tiny), and `store` grew host memory without bound (6.77 GB reproduced). Fixed with the new caps below.

## Public API (`arc_host`, added by 02)
- **`Executor::new(&HostConfig)`:** owns the engine and one epoch-ticker thread (joined on drop).
- **`Executor::invoke(&self, &mut Context, &CacheModule, &Outputs) -> Result<Invocation, ExecError>`** plus `invoke_named(.., description)`. It is synchronous.
  - The `Context` is moved into the store and restored on every path, including host panics, via a `Restore` guard.
  - `Invocation { outputs, narration: Vec<NarrationEntry { depth, function, text }> }`. Outputs are the written set (D27), via `Layer::retain` in arc-core.
- **`ExecError`** (`#[non_exhaustive]`): `Guest`, `OutOfFuel`, `Timeout`, `ResourceLimit`, `Trap`, `Instantiate`, `WrongEngine`, `Host`, and others. When the guest fails and the restore also fails, restore wins as `Host`.
- **WASI:** stubs are hand-bound (not `define_unknown_imports_as_traps`, whose error is untyped text). They fail with a typed `WasiStubCalled` and are bound only under allow-listed names.
- **`HostConfig`:** the D29 limits plus round-1 caps, all uncalibrated and recorded in the D29 row: `max_embed_calls` 4096, `max_parsed_json_bytes` 64 MiB, `max_stored_entries` 1024, `max_stored_bytes` 4 MiB (overwrite-aware), `max_memories` 1. Over a cap, the guest gets `host-error::limit`.
- **Test hooks:** a delay on host imports (`narrate_delay` and friends) for the guest-time tests.

## In flight
- None.

## Next
1. **`docs/slices/M3/03-do-and-registry.md`.** The first two bullets are **binding acceptance criteria for slice 03** (manager); carry all of them into its brief:
   - Nested `do` must share **one** set of per-invocation counters (fuel, embed calls, parsed bytes, stored entries/bytes, narration), or every cap multiplies with each callee (security R2).
   - `max_memories = 1` is per store, and a `do` tree shares one store, so the first nested instantiation will fail. Raise it to track `max_instances`, or count per instance (rust R2).
   - The `outputs` resource needs its own host resource type, never `()` (carried caveat).
   - Narration `function` = the description invoked under; it is already counted in `max_narration_bytes`.
2. **D29 calibration follow-ups, part of slice 05's D29 calibration** (manager; security R2 minors, not fixed here):
   - The embed cap counts calls, not text. Worst case at defaults is 4096 full-length embeddings: an estimated 1–11 h of host CPU with real EmbeddingGemma (unmeasured, no local model). Proposed fix: `max_embed_bytes`.
   - Each `load` copies and re-serialises the value outside the guest-time budget (4092 × 1 MiB = 10.5 s, release). Proposed fix: a returned-bytes budget.
3. **Other follow-ups from PR #50:**
   - a `RestoreFailed { restore, after }` variant, so a typed guest error isn't flattened into `Host` text;
   - instance/table/memory count breaches surface as `Instantiate`, not `ResourceLimit` (wasmtime's error is untyped);
   - cache the `Linker` and placeholder `Context` across invokes (perf, unbenchmarked);
   - tests for last-write-wins within one call and for a payload shadowing a lower layer;
   - host-time exclusion for `load`/`store` is guarded by one wall-clock test (300 ms vs 150 ms margin).
4. **Residual D35 risks** from the 01b handoff (trusted host env, no macOS memory cap, `setsid` grandchildren) are still open for slice 06 / M4.

## Decisions made (and why)
- **Five new caps in D29** (above): closing the host-import DoS that security reproduced. They are configurable and uncalibrated, with no new D number. Recorded in ARCHITECTURE.md: yes (D29 row).
- **`Instant::now()` criterion amended:** with the pinned toolchain, std's `Instant::now()` also imports `wasi:clocks/wall-clock`, so `CacheModule::compile` rejects the guest. A WAT test proves the allowed monotonic-clock stub traps. Recorded in the 02 spec: yes.
- **JSON depth at most 127:** `serde_json`'s own recursion limit is 128.

## Gotchas
- **Shared branch name.** The implementer couldn't check out `m3/02-sandboxed-invocation` because the lead's worktree had it checked out. It worked on a local `m3/02-impl` and pushed to the remote branch. Next time the lead should push the spec branch and then switch away from it.
- **Timing tests** use real sleeps (no fake clock), with margins of 150–500 ms. They are load-sensitive but passed on CI.
- **Pre-fetch first:** run `cargo fetch --manifest-path guests/Cargo.toml --locked` before arc-host tests.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-host
```

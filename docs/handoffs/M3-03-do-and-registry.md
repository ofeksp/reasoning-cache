# Handoff: M3 / 03-do-and-registry (2026-11-21)

**From:** M3 lead session for slice 03 (worktree `eager-grothendieck-3e66bb`). **To:** the next M3 lead, for slice 04, via the manager.
Read this with `docs/handoffs/M3-02-sandboxed-invocation.md` (still valid apart from the items closed below), `docs/slices/M3/04-llm-primitives.md` and ARCHITECTURE D26–D31.

## Done
- **Slice 03:** host-atomic `do` (D27) and the function registry. PR #56, merged at `2782632` after manager approval.
  - **Reviews:** two rounds. Spec ran on Sonnet (the implementer on Opus); rust, tests and security also reviewed. Security signed off in round 2.
  - **Round 1 majors, all fixed:**
    - **security:** an `outputs.to-json` loop burned hours of host CPU outside the guest-time budget → `max_returned_bytes`;
    - **rust:** the linker was rebuilt on every `do` → per-Executor component cache;
    - **tests:** the cross-instance memory sum was untested, and so were `outputs.load`'s miss and layer scope → new tests.
  - **Binding criteria (manager), met:**
    - nested `do` shares one set of per-invocation counters; tests `do_shared_counters_*` and `do_guest_time_is_shared`;
    - `max_memories` no longer blocks nested instantiation, and a store-wide memory cap exists; tests `do_nested_default_config` and `do_total_memory_is_summed_across_the_do_tree`, the latter mutation-confirmed.

## Public API (`arc_host`, changed by 03)
- **`FunctionRegistry`** (`registry.rs`): descriptions → `Arc<CacheModule>`, many-to-one allowed (D13). Its threshold comes from `HostConfig::do_min_score`; the executor refuses a registry built with another threshold (`ExecError::RegistryThreshold`).
- **`Executor::call(ctx, &Arc<FunctionRegistry>, description, payload)`:** resolves the entry function by meaning (`ExecError::NotFound` on a miss). `invoke`/`invoke_named` now also take the registry.
- **`do` import** (`dispatch.rs`): runs the callee in the same Store and exits its frame on every path before looking at the result. The `outputs` resource has its own host type (`OutputsRep`). Its JSON is serialised once, when the handle is created.
- **WIT (D26 amended M3/03, manager):** `outputs.get` and `outputs.to-json` return `result<_, host-error>`. The package is still `arc:cache@0.1.0`.
- **`HostConfig` additions (D29, all uncalibrated):**
  - `max_call_depth` 16, `max_outputs_handles` 1024, `do_min_score` 0.5;
  - `max_total_memory_bytes` 256 MiB, summed over every memory in the Store;
  - `max_returned_bytes` 64 MiB, covering `load`, `outputs.load`, `outputs.get` and `outputs.to-json`;
  - `max_memories` defaults to 64, and `validate` requires it to be at least `max_call_depth + 1`.
- **Instance overflow:** a `do` past `max_instances` gives the guest `host-error::limit`. Real link errors are separated out first and abort as `Instantiate`. One Rust guest uses about 3 instances, so about 20 callees fit per invocation.
- **Charging:** payload keys are charged as embedder calls (`ctx.enter` embeds them). The top-level `Executor::call` resolve is not charged; it runs before the Store exists.

## In flight
- None.

## Next
1. **`docs/slices/M3/04-llm-primitives.md`.**
2. **Slice 05 D29 calibration** (manager). Calibrate every uncalibrated default, including `max_returned_bytes` (this closes slice-02 follow-up #2, the `load` copies), `max_total_memory_bytes` and `max_instances`. Still open from 02: `max_embed_bytes` (the embed cap counts calls, not text).
3. **Binding for slice 04 or 05, whichever touches them first (manager):**
   - **Component cache:** it is unbounded, and each entry keeps a compiled `Component` alive. Its `Mutex` is held while linking, and after a panic it stays poisoned for good (fix: `PoisonError::into_inner` or a lock per digest).
   - **`do` payloads:** they are not counted in any memory cap (about 256 MiB at depth 16).
   - **`max_instances`:** it isn't tied to `max_call_depth` (about 20 callees fit per invocation), and dead callees stay counted.
   Slice 05 calibrates every D29 default.
4. **Other follow-ups from PR #56 (round 2 minors, not fixed):**
   - **Top-level `load`:** serialises before it charges `max_returned_bytes`, so refused loads still cost CPU (about 2× the guest-time budget before the embed cap stops it). `load`/`outputs.load` charge only the value, not the description.
   - **Instantiation catch-all:** an unrecognised instantiate error becomes a recoverable `limit` (wasmtime has no typed count error).
   - **Untested guard:** the `ctx.depth` mismatch guard in `dispatch.rs` `exit` has no test.
   - **Spec drift:** slice-03 spec line 70 still shows `get`/`to-json` without `host-error`.
   - **Slow test:** `do_guest_time_is_shared` relies on a calibrated wall-clock spin (about 10 s, passed under load).
   - **Nits:** `check_registry` compares `to_bits`, so `-0.0` ≠ `0.0`.
5. **Still open:** slice-02 follow-ups (`RestoreFailed` variant, tests for last-write-wins and payload shadowing) and the residual D35 risks (slice 06 / M4).

## Decisions made (and why)
- **D26 amendment:** `get`/`to-json` must be able to return `limit` under the returned-bytes budget. Approved by the manager. Recorded in ARCHITECTURE.md: yes (D26 row).
- **D29 additions above:** close the round-1 DoS and satisfy the binding criteria. Recorded: yes (D29 row). No new D number; D36 is still free.

## Gotchas
- **Background reviewers:** two reviewers ended their turn with background work still running. Check with `ps`/`git worktree list` before saying "ready to rotate".
- **Pushing during CI:** a lead-side docs commit pushed while CI was running cancels the PR's earlier run; wait for the new run.
- **Pre-fetch first:** run `cargo fetch --manifest-path guests/Cargo.toml --locked` before arc-host tests (unchanged).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-host
```

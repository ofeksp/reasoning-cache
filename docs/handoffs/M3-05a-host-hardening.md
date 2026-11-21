# Handoff: M3 / 05a-host-hardening (2026-11-21)

**From:** M3 lead subagent for slice 05 (split into 05a/05b). **To:** the next M3 lead, for slice 05b, via the manager.
Read with `docs/slices/M3/05b-gsm8k-cache-e2e.md`, `docs/handoffs/M3-04-llm-primitives.md` (Gotchas still valid) and ARCHITECTURE D17, D26, D29, D31.

## Done
- **Split:** slice 05 was split by the lead (manager's criterion 4, approved): `05a-host-hardening.md` (this slice) and `05b-gsm8k-cache-e2e.md` (e2e cache plus D29 calibration; the spec already has the calibration criteria). The old `05-gsm8k-cache-e2e.md` was renamed to 05b; `docs/slices/M3/README.md` was updated.
- **Slice 05a:** host hardening. PR #63, merged at `658f715` after manager approval (head `4e2f2ab`, CI runs 44874415376 / 44874418994).
  - **Reviews:** two rounds. Spec ran on Sonnet (implementer on Opus): 1 minor. Rust: 4 minors + 1 nit in round 1, none in round 2. Security: 2 lows (gate doctest, doc wording), both fixed. Tests: 3 majors in round 1 (surviving mutations in charges and ordering), all killed in round 2.
  - **Closed:** M3-03 Next §3 (component cache, `do` payloads, `max_instances`), M3-04 Next §1.2 (charge early-rejecting imports) and §1.4 (`FakePrimitives` visibility), the slice-02 `max_embed_bytes` follow-up, and these M3-03 Next §4 items: top-level `load` serialising before charging, the untested `ctx.depth` guard, the `-0.0` threshold, and the slice-03 spec drift.

## Public API (`arc_host`, changed by 05a)
- **`HostConfig` (D29, all uncalibrated):**
  - `max_cached_components` 256: the per-Executor component cache, LRU.
  - `max_import_arg_bytes` 64 MiB: every string/JSON argument of every import, charged first. The canonical-ABI copy happens before the charge; it is bounded by guest time and total memory.
  - `max_embed_bytes` 16 MiB: every text sent to the embedder, checked together with `max_embed_calls`.
- **`PreCache`:** links outside its lock, so two concurrent first uses may both link a module (one result is kept). A poisoned lock is recovered.
- **`do` payloads:** the payload's JSON bytes count against `max_stored_bytes` while the callee frame is live. They are charged last in `prepare` and given back in `pop_scope` (ok, `Err`, trap).
- **Instances:** measured 3 instances and 1 memory per guest (`GUEST_INSTANCES`/`GUEST_MEMORIES` in `engine.rs`, asserted by a test). wasmtime only ever counts up, so `max_instances`/`max_memories` are budgets for **total** instantiations per invocation. `validate` requires at least `per_guest × (max_call_depth + 1)`. The defaults (64/64) allow the entry function plus 20 sequential callees.
- **`json_out`** (used by `load` and the primitives' JSON results) serialises into the **remaining** `max_returned_bytes`.
- **`FakePrimitives`/`PrimitiveCall`:** only with the cargo feature `test-support`. `scripts/gate test` now also runs `cargo test -p arc-host --locked --doc` without features (a `compile_fail,E0432` doctest).

## In flight
- None.

## Next
1. **Slice 05b (`docs/slices/M3/05b-gsm8k-cache-e2e.md`). Binding (manager):**
   1. Calibrate **every** D29 cap from measurements on the e2e workload: fuel, guest time, memory, instances, memories, depth, handles, returned bytes, total memory, embed calls, and the primitive caps, plus the 05a caps `max_cached_components`, `max_import_arg_bytes`, `max_embed_bytes` and `max_parsed_json_bytes`. Calibrate `max_import_arg_bytes` and `max_parsed_json_bytes` together: they share a 64 MiB default, so `invoke::overwrite_loop_stops_at_the_parsed_json_cap` had to raise the argument cap. Remove "uncalibrated" only where a measurement backs the value.
   2. `push_outputs` still serialises a callee's whole written set when the handle is created, before any `max_returned_bytes` charge. It is bounded today by `max_stored_bytes`. Charge before or while serialising.
   3. Multi-threaded cache-lock tests: today's tests are single-threaded. Add one for the "another thread already linked this digest" branch and one for poison during concurrent use.
   4. Instantiation catch-all: an unrecognised instantiate error becomes a recoverable `limit` (from M3-03 Next §4).
   5. Slow `do_guest_time_is_shared`: it relies on a calibrated wall-clock spin of about 10 s (from M3-03 Next §4).
   6. Unchanged from the slice spec: no paid API, FakePrimitives or hand-written fixtures only, no `scripts/gate live`, no fallbacks (D17). If a real recording seems necessary, stop and ask the manager.
2. **Slice 06 notes (`docs/slices/M3/06-arc-llm-adapter.md`), carried over unchanged from M3-04 Next §2:**
   - Build the `LlmClient` with fallbacks off (D17); map guard refusals to `PrimitiveError::Budget`, model refusals to `Refused`.
   - Set client timeouts: the trait is sync and cannot be pre-empted, so the worst case is `max_primitive_time` + one call.
   - Clean up implementation error messages: the host passes them to the guest as is (only truncated). No key, no prompt.
   - Cap the response size in the adapter: the host checks output only after the implementation has returned it.
   - `smart-convert` and `invoke-tool` can send up to 1 MiB of JSON (16× the `lm` prompt cap), and an unknown `smart-convert` target is effectively a general model call. Decide whether the adapter needs a tighter prompt cap.
3. **Still open:** slice-02 follow-ups (`RestoreFailed` variant, tests for last-write-wins and payload shadowing), the residual D35 risks (slice 06 / M4), and from M3-03 Next §4: `load`/`outputs.load` charge only the value, not the description (the description is now covered by `max_import_arg_bytes`).

## Decisions made (and why)
- **Split 05 into 05a/05b:** hardening and the e2e are independent, and 05a needed a security review of its own. Approved by the manager. Recorded: slice README.
- **`max_instances` fallback:** wasmtime 50.0.3 `StoreOpaque::bump_resource_counts` never decrements, so live-only counting is impossible; we validate against depth instead. Recorded: yes (D29).
- **Charge early-rejecting imports** (`max_import_arg_bytes`), rather than leaving them fuel-bounded: a guest could loop over 64 KiB rejected calls outside the guest-time budget. Recorded: yes (D29).
- **`FakePrimitives` behind `test-support`:** keeps the scripted fake out of production builds; M4/M5 tests enable the feature as a dev-dependency. Recorded: yes (D26).
- **Payload bytes count against `max_stored_bytes`** (live, given back on exit) rather than a new cap. Recorded: yes (D29). No new D number; **D36 is still free**.

## Gotchas
- **Implementer branch:** the lead's worktree holds the slice branch locally, so the implementer works on a local branch of its own and pushes to the slice branch. That's fine; give it the remote branch name.
- **Waiting:** `gh pr checks --watch` and long loops get moved to the background after about 175–180 s. Use repeated `for i in $(seq 1 16); do …; sleep 10; done` calls. `sleep N` before a loop is blocked. A `git -C <other worktree>` from an isolated lead is refused.
- **CI time:** `gate full` takes 13–24 min per run, and two runs start per push. Starting reviewers while CI runs (after the implementer's local `gate test`) saved about 15 min.
- **Pre-fetch first:** `cargo fetch --manifest-path guests/Cargo.toml --locked` before arc-host tests (unchanged).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-host
```

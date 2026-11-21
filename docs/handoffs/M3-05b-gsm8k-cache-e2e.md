# Handoff: M3 / 05b-gsm8k-cache-e2e (2026-11-21)

**From:** M3 lead subagent for slice 05b. **To:** the next M3 lead (slice 06), via the manager.
Read with `docs/slices/M3/06-arc-llm-adapter.md`, `docs/handoffs/M3-04-llm-primitives.md` (Gotchas), `docs/handoffs/M3-05a-host-hardening.md`, and ARCHITECTURE D17, D26, D29 (now has the calibration table), D31, D35.

## Done
- **Slice 05b:** a hand-written GSM8K-style cache (`guests/gsm8k/{entry,multiply,add}.rs`) built through `build_function`, registered by description and run end to end (`crates/arc-host/tests/e2e_gsm8k.rs`). It also covers D29 calibration and all five binding items from M3-05a Next §1. PR #65, merged at `2fc0db8` after manager approval (head `16f361c`, CI runs 44892376333 / 44892374497).
  - **Reviews:** two rounds plus a docs/tests-only cleanup the lead decided on. Spec ran on Sonnet (implementer on Opus): minors only. Rust: 1 major in round 1 (refused reads were serialised but never charged), fixed. Security: the same major, which the reviewer exploited (146 s of host CPU at 142 ms guest time). Fixed and re-run in round 2 (3000 refusals take 23 ms). **Whole-sandbox sign-off: yes, with conditions** (below). Tests: 4 majors in round 1 (mutations that survived), all caught in round 2.
- **M3→M4 contract:** [`docs/caches/README.md`](../caches/README.md). B writes exactly one file with `pub fn run`, using `BTreeMap`/`BTreeSet` only and only allow-listed macros/derives. The builder calls `build_function` and feeds `SourceError`s back to B verbatim.

## Public API (`arc_host`, changed by 05b)
- **`Invocation::stats` → `InvocationStats`:** what a run used of each limit (fuel, guest time, memory, instances/memories/tables, `peak_call_depth`, handles, bytes, embed calls, …). The calibration reads it.
- **D29 defaults (calibrated, table in D29):** `max_instances` 384, `max_memories` 128, `max_tables` 256, and `max_parsed_json_bytes` 32 MiB with `max_import_arg_bytes` 64 MiB (twice the parse cap, so the parse cap binds first). Still **uncalibrated**, with the reason given: `do_min_score` and the embed caps (no EmbeddingGemma in `models/`), and `max_primitive_calls`/`max_primitive_time` (they need real model latency).
- **Refused JSON return uses up `max_returned_bytes`** for the rest of the invocation (whole `do` tree). This covers loads, `outputs` reads, and convert/extract/invoke-tool/lm results. It is documented in the WIT `limit` doc and in D29.
- **`outputs` handles** serialise nothing when created; `load`/`get`/`to-json` serialise into the remaining budget.
- **Instance counting:** the host counts each component's footprint with `wasmparser` 0.261 (the version wasmtime already uses), so a `do` callee over the limits gets a recoverable `limit`. Components it can't count (nested component, imported core module, lift-then-lower adapter) are rejected at compile with `HostError::UncountableComponent`. Any other untyped instantiation error aborts as `ExecError::Instantiate`.
- **Dev-dependency `stats_alloc`** (test binary `tests/outputs_alloc.rs`).

## In flight
- None.

## Next
1. **Slice 06 (`docs/slices/M3/06-arc-llm-adapter.md`). Binding (manager):**
   1. **Address-space reservation:** set wasmtime's `memory_reservation` (and guard size) to fit `max_memory_bytes`, or use the pooling allocator, so that one invocation no longer reserves about 520 GiB of virtual address space (128 memories at the default reservation; security m3, PR #65 comment 7060456170). Include a test or a measurement. It is a small host change and should not wait for M4's concurrency.
   2. **Adapter notes, unchanged from M3-04 Next §2:**
      - Build the `LlmClient` with fallbacks off (D17); map guard refusals to `PrimitiveError::Budget`, model refusals to `Refused`.
      - Set client timeouts: the trait is sync and cannot be pre-empted, so the worst case is `max_primitive_time` + one call.
      - Clean up implementation error messages: the host passes them to the guest as is (only truncated). No key, no prompt.
      - Cap the response size in the adapter: the host checks output only after the implementation has returned it.
      - `smart-convert` and `invoke-tool` can send up to 1 MiB of JSON (16× the `lm` prompt cap), and an unknown `smart-convert` target is effectively a general model call. Decide whether the adapter needs a tighter prompt cap.
   3. **Residual D35 risks** (see D35).
   4. Unchanged: no paid API, no live recording, never `scripts/gate live`, no fallbacks (D17).
2. **Later (not slice 06):**
   - **Security conditions for M4:** M4's cache loader accepts only `build_function`-produced components, pinned by digest (sign-off condition, PR #65 comment 7060456170).
   - **Store-wide table-element cap:** per-instance host memory (VMContext, tables) is outside `max_total_memory_bytes` (security m4; recorded in D29 as a residual risk).
   - **`outputs.load` double lookup and O(n) `get`** (rust minor, PR #65 comment 7060372875).
   - Still open from earlier: slice-02 follow-ups (`RestoreFailed` variant, tests for last-write-wins and payload shadowing), and `load`/`outputs.load` charging only the value, not the description (from M3-03 Next §4; the description is covered by `max_import_arg_bytes`).

## Decisions made (and why)
- **Refusal uses up the returned budget** (instead of charging the bytes written, or caching lengths): the simplest bound on total host serialisation per invocation. Recorded: D29 and the WIT doc.
- **Reject uncountable components at compile:** keeps `do`'s recoverable-`limit` promise exact; `build_function` never produces them. Recorded: D29 and `HostError` docs.
- **Calibration headroom:** each measured e2e value must be ≤ 1/10 of its default (`calibration_headroom`). Recorded: D29 table.
- **`do_guest_time_is_shared` at about 2.4 s** (spec asked for under 2 s): accepted by the manager in exchange for robustness under load. No new D number; **D36 is still free**.

## Gotchas
- **Waiting:** a `Monitor` that polls the branch head or `gh run list --commit <sha>` works as a backstop, but the lead must still keep its turn alive with foreground `for … sleep 10` loops under 180 s.
- **Round-2 cleanup without re-review:** minor docs/test fixes after round 2 were checked by the lead with `git diff --stat` plus a read of the changed test logic, not by a third review round.
- **Pre-fetch first:** `cargo fetch --manifest-path guests/Cargo.toml --locked` before arc-host tests (unchanged).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-host
```

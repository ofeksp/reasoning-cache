# Handoff: M3 / 04-llm-primitives (2026-11-21)

**From:** M3 lead subagent for slice 04. **To:** the next M3 lead (slice 05 or 06), via the manager.
Read with `docs/handoffs/M3-03-do-and-registry.md` (its Next §3 is still open and now binding for 05), `docs/slices/M3/05-gsm8k-cache-e2e.md`, `docs/slices/M3/06-arc-llm-adapter.md` and ARCHITECTURE D17, D26, D29.

## Done
- **Slice 04:** `lm`, `extract`, `convert`, `smart-convert`, `invoke-tool` wired to a host trait. PR #60, merged at `9a42313` after manager approval (head `2aefd9f`, CI runs 44861362846 / 44861367368).
  - **Spec refinement (lead, manager's binding criteria):** fakes only, no `arc-llm`; `Refused`/`Budget` variants (D17, no retry/fallback); per-invocation `max_primitive_calls`/`max_primitive_time`; input caps before any call. The refinement is in the slice spec, "Manager's binding criteria".
  - **Reviews:** two rounds. Spec ran on Sonnet (implementer on Opus): approve with nits. Rust: one minor per round, "don't split" (~650 non-test lines, ~350–400 real host code). Tests: 3 majors + 7 minors in round 1 (failed calls not proven to count against the caps, `do` sharing tested one way only, …), all fixed, mutation-checked in round 2. Security: one minor (deferred, below), nothing new in round 2. The round-2 rust fix (pre-check `max_returned_bytes` so no paid call happens once it is used up) was checked by the manager, not re-reviewed.

## Public API (`arc_host`, added by 04)
- **`primitives.rs`:** sync `Primitives` trait (`lm`, `extract`, `smart_convert_fallback`, `invoke_tool`); `PrimitiveError { Refused, Budget, Llm, Unsupported, InvalidJson }` → WIT `llm("refused")`, `llm("budget")`, `llm(msg)`, `unsupported`, `invalid-json`; `NoPrimitives` (default); `FakePrimitives` (scripted queue per method, records exact args, optional delay; empty queue → `Llm("no scripted response")`).
- **`Executor::with_primitives(config, Arc<dyn Primitives>)`;** `Executor::new` is unchanged (uses `NoPrimitives`).
- **`convert.rs`:** deterministic host-side `convert` (`integer`/`number`/`string`/`boolean`, thousands separators, percent). `"50%"` → 0.5 by default, `HostConfig::convert_percent_as_fraction` (D26). `smart-convert` re-runs the model's answer through `convert` for a known target (`invalid-json` if it fails); an unknown target accepts any JSON.
- **`HostConfig` (D29, uncalibrated):** `max_primitive_calls` 64, `max_primitive_time` 120 s. Checked before every call, failed calls count, shared across the `do` tree. Guest inputs are capped by `max_text_bytes` (bytes) and the JSON caps before any call. Model/tool output: size and depth checked before parsing, charged to `max_parsed_json_bytes` and `max_returned_bytes`; `lm` text is truncated and charged to `max_returned_bytes`, which is pre-checked before each primitive call.

## In flight
- None.

## Next
1. **Slice 05 (`docs/slices/M3/05-gsm8k-cache-e2e.md`) — binding (manager):**
   1. Handoff M3-03 Next §3, all items: the component cache (unbounded; `Mutex` held while linking; poisoned forever after a panic), `do` payloads outside every memory cap, `max_instances` not tied to `max_call_depth` (dead callees stay counted). Slice 04 did not touch any of them.
   2. During D29 calibration, charge `convert`'s host CPU or decide not to (security minor, PR #60: a failing `convert("", …)` charges 0 bytes and its time is outside the guest budget; fuel bounds it). This applies to every import that rejects early.
   3. Calibrate `max_primitive_calls` and `max_primitive_time` with the rest of D29.
   4. Decide whether `FakePrimitives` stays public outside tests or goes behind `cfg`/a feature (it was made public for M4/M5 fakes).
2. **Slice 06 notes (`docs/slices/M3/06-arc-llm-adapter.md`):**
   - Build the `LlmClient` with fallbacks off (D17); map guard refusals to `PrimitiveError::Budget`, model refusals to `Refused`.
   - Set client timeouts: the trait is sync and cannot be pre-empted, so the worst case is `max_primitive_time` + one call.
   - Clean up implementation error messages: the host passes them to the guest as is (only truncated). No key, no prompt.
   - Cap the response size in the adapter: the host checks output only after the implementation has returned it.
   - `smart-convert` and `invoke-tool` can send up to 1 MiB of JSON (16× the `lm` prompt cap), and an unknown `smart-convert` target is effectively a general model call. Decide whether the adapter needs a tighter prompt cap.
3. **Still open from 03:** Next §4 (top-level `load` serialises before charging, instantiation catch-all, untested `ctx.depth` guard, slice-03 spec drift, slow `do_guest_time_is_shared`, `-0.0` nit) and §5.

## Decisions made (and why)
- **D26 (convert details):** percent default 0.5 (configurable); convert errors map to `unsupported`/`invalid-json` with the WIT unchanged. Recorded: yes.
- **D29:** the two primitive caps (uncalibrated); `lm` text counts against `max_returned_bytes`. Recorded: yes. No new D number; **D36 is still free**.

## Gotchas
- **A resumed subagent runs in the background.** `SendMessage` resumes the implementer in the background, and the implementer itself ended turns "waiting for the push/gate" several times. Don't end your turn then; poll the branch head (`gh api repos/<owner>/<repo>/branches/<b> -q .commit.sha`) in foreground loops under ~3 min.
- **Waiting from a worktree-isolated lead:** `gh pr checks --watch` gets moved to the background after 180 s, `sleep N; …` chains are blocked, and `git` inside loops or after `cd` to another worktree is refused. Short `for … sleep 10` loops over `gh` work.
- **`gh pr merge --match-head-commit`** needs the full 40-char SHA.
- **Pre-fetch first:** `cargo fetch --manifest-path guests/Cargo.toml --locked` before arc-host tests (unchanged).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-host
```

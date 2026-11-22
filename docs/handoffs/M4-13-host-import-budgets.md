# Handoff: M4 / 13 host import budgets and adapter prompts (2026-11-22)

**Done:** 13, PR #96 (merged with this handoff). Decisions: D51 (proposed; D26, D29, D36 point
at it). Closes M1 triage M3, m7, m1, M5, M4 (doc) and M3 triage M2, M4, M5, M6, m1, m2, m3, m5.
M3 triage B1 was already covered by D48 (f).

## Next
1. Slice 07 (arc-build): `run_feedback` (`implement.rs`) maps only guest-caused `ExecError`s to
   B feedback. Map the new `ExecError::EntryPayload` (and `EmbeddingMemory`, if it can arise from
   B's input) to `Stage::Run` feedback; until then a B-written `test_inputs` value over the D1
   limits (`max_json_bytes`, `max_json_depth`) ends the build as a host fault.
2. Slice 07: `InvocationStats::embed_calls`/`embed_bytes` now include the entry payload's keys
   (D51); anything that compares them with a pre-13 figure must add them.
3. Slice 14: unchanged scope (M3 triage M7–M11).
4. Candle backend (D33, M5): keep `GemmaConfig::max_batch` at or above
   `arc_core::MAX_EMBED_BATCH` (64) (the `Layer::from_map` chunk), or `enter` aborts as a host fault.
5. Residuals in D51: no host-time cap on index scans (bound documented in D29); one paid
   primitive call per budget whose reply can then not be returned or parsed; a too-deep borrowed
   value's refusal keeps the returned budget (only the trusted root can hold one); the
   borrowed-value pre-pass can briefly hold ~8 MiB for a 1 MiB value.

## Gotchas
- Size: over the ~380 estimate (about 595 added, 140 removed, ~455 net production lines with doc comments, mostly round-1 fixes); kept as one
  slice because the review cycle was already running.
- The implementer works on its own local branch and pushes `HEAD:m4/13-host-import-budgets`
  (the lead's worktree holds the slice branch).
- Under load (load average 18-75) `arc-build driver::tests::d1_*` and
  `arc-host tests::dispatch::do_fuel_is_shared` hit nextest's 180 s timeout once each; both
  passed alone. A resumed implementer stalled once (600 s stream watchdog) while waiting on a
  silent gate; resume it with "poll with output".

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host -p arc-core
```

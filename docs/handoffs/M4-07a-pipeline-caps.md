# Handoff: M4 / 07a pipeline caps, environment probe, escaped text bound (2026-11-22)

**Done:** 07a, PR #103 (merged with this handoff). Decisions: D52 (e)-(i) appended (proposed);
D37, D38 d, D39 d, D41, D46 c/h amended. With 07b (PR #97) this closes M4 row 07, the last
planned builder slice.

## Next
1. **Slice 14 (arc-host)**: the residuals in D52 (f) and (i) that need arc-host: a
   diagnostics-based environment/source split (cargo's structured messages) to replace the
   probe; deadline or cancellation for a build waiting on the work lock before cargo starts;
   publishing a component only while the build still owns the store (staging), so a detached
   build cannot replace a later build's component; the D52 (c) by-path cache-dir accesses.
2. **arc-llm / arc-host follow-up**: a build-scoped cancellation signal for primitive requests
   that already hold a build ticket (waiting in the M2 ledger or a transport retry), so none
   is sent after `build_cache` returns (D52 i; at most one per running dispatch, cost-capped).
3. **M5 live runs**: calibrate the D52 (e) cap defaults (B/J 160, T 32 calls, 64 builds,
   64 MiB/16 MiB, 2 h) from real builds.
4. `arc-host tests::dispatch::do_guest_time_is_shared` (07b's redesign) still failed once under
   load in this slice's stop-hook gate ("no spin of about 62.5ms found"; passed alone and on
   the re-run). If it recurs, its calibration step needs the same treatment as its budget.

## Gotchas
- Every failed candidate build now costs one extra cold probe build (~8 s+), so failure-heavy
  tests are slower.
- `build_cache` needs tokio's time driver (wall-time cap); a runtime without it is refused as
  invalid input.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build driver:: cost::
```

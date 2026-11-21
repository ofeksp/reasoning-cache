# Handoff: M4 / 00 parallel guest-building tests (2026-11-21)

**From:** lead (subagent, slice M4/00, proposal B2) **To:** next lead (via manager)

## Done
- 00: fixture guests built once per test run under a cross-process lock; `guest-build`
  `max-threads = 1` group removed (PR #75, awaiting manager approval when this was written).

## Design (short)
- `tests::fixture`: `guest(pkg)` takes an exclusive `File::lock` (flock) on
  `target/guests/.arc-fixture/lock` (single definition `src/tests/fixture_lock.rs`, also included
  by `tests/outputs_alloc.rs`), skips the build if a per-run marker (run id = `NEXTEST_RUN_ID`, or
  unique per process under plain `cargo test`) says this run already built `pkg`, else runs
  `build_guest` and stamps the marker by atomic rename **after** a successful build, then reads
  the `.wasm` before unlocking. Cargo still decides freshness once per package per run.
- Remaining groups in `.config/nextest.toml`: `function-build` (serial, 2 slots:
  `tests::function` + `e2e_gsm8k`, already serialised by D35 locks; the group keeps lock waits
  out of the 180 s watchdog) and `cold-build` (max 2, 2 slots: `tests::isolation` + cold
  `tests::build`). Isolation and cold-build tests still do real builds in their own temp dirs.

## Numbers (this Mac, 12 cores)
- arc-host nextest cold 663 s → 201 s; warm 658 s → 195–227 s; warm `gate test` 647 s → 163 s.
- Local `gate full` on a clean worktree: about 275–330 s.

## Gotchas
- `lock_target` is not reentrant: taking it twice in one process blocks until the watchdog.
- A no-op cargo build still **replaces** `release/<pkg>.wasm`: any new code path that builds into
  `target/guests` must go through `locked_shared_target()` / the fixture lock.
- If nextest stops setting `NEXTEST_RUN_ID`, `run_id_follows_nextest` fails loudly (otherwise
  every process would rebuild and the speed-up would vanish silently).
- **Linux CI not yet measured** (CI down). Watch the first CI run: `do_fuel_is_shared` took
  32–79 s serially there; with neighbours on 4 vCPU it could near the 3 × 60 s watchdog. Knobs:
  `cold-build` max 1, `threads-required`, then arc-host `test-threads` on CI (not the watchdog).
- flock is local-disk only (like D35); `target/` on NFS is unsupported.

## Next
- Measure on CI once Actions runs again and retune the groups there.
- Possible: shorten the `function-build` chain by giving cold-style `tests::function` tests
  private dirs (changes what they exercise; needs its own spec).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo fetch --manifest-path guests/template/Cargo.toml --locked
cargo nextest run -p arc-host --all-features --locked
```

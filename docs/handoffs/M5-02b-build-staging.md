# Handoff: M5 / 02b build staging, cancellation, live-build switch (2026-11-25)

**Done:** M5/02b, PR #159 (merged with this handoff, after #161). Decision: D60 d.
- A component is published only at acceptance and never replaces an existing entry. A build
  reuses only components it published itself.
- A store holding component files but no manifest is refused before any paid call
  (`LeftoverComponents`).
- After `build_cache` returns, nothing more is written into the store.
- Dropped builds are cancelled: containers by job id, host cargo by process group. Host lock
  waits are cancellable.
- `save` checks every alias.
- Stopped containers left by a killed `arc` are swept. The label is `<pid>@<start>@<domain>`,
  and only same-domain containers are swept.
- **Live `arc build` is open** (02a's A10 lifted, A7), behind `ARC_LIVE=1`, the M2 guard and
  the D43 cap.

## Next
1. Before the first live B run: re-run the 02a/02b real-engine suite and
   `scripts/container-image` on the merged head, on colima (commands below). Rootless podman
   and Linux docker are still unverified on a real engine (D60 d).
2. Follow-ups (proposed):
   - Rust size cuts that need files outside this slice: make `build_function*` test-only
     (`lib.rs` code), and merge `run_group`/`run_group_with` (`toolchain.rs`).
   - D52 (i)(1) and (i)(2) remain recorded residuals: in-flight primitive requests and a queued
     save after the deadline. They are bounded by D43 and the save rule.
   - A macOS host-build RSS sample that times out (2 s `ps`) is skipped rather than killing the
     build. The build timeout and `RLIMIT_CPU` bound it.

## Gotchas
- **Never kill processes by pattern.** A `pkill -f arc_build-` in this slice killed the
  manager's merge gate.
- Disk sits near the gate's 30 GB floor. Implementers cleaned their own `target/` to get past
  it.
- `docs/ARCHITECTURE.md` conflicts on every main merge, because each decision is one line.
  Resolve it row by row.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host staging container
cargo nextest run -p arc-build staging
cargo test --locked -p arc-host --all-features --lib container::tests::real_engine -- --ignored --test-threads=1
```

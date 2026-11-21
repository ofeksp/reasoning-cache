# Handoff: M4 / 08 build-environment hardening (2026-11-22)

**From:** M4 lead (subagent, slice 08) **To:** next lead (via manager)

## Done
- 08: build-environment hardening of `build_function` in `crates/arc-host` (option C, Q5),
  PR #80, merged with this handoff. Spec: `docs/slices/M4/08-build-env-hardening.md` (one
  criterion amended in review, below). Decision **D40** (proposed). Closes M4 entry conditions
  3 and 4, condition 2 as relaxed by option C; condition 5 mitigated (macOS gap below).

## Design (short; full text D40)
- `toolchain.rs`: `Toolchain::resolve()` finds the pinned toolchain under the rustup home once
  per process (first success cached; `FunctionBuildConfig::new` uses it), never from `PATH`.
  `Toolchain::from_sysroot`/`from_parts` for an explicit toolchain. Checks: `cargo`/`rustc`
  report the pinned version, `wasm32-wasip2` std present, every sysroot and `cc` path owned by
  this user or root and not group/world writable, no `:` or TOML-special characters.
  `cc` only from `/usr/bin` or `/bin` unless given explicitly.
- The build runs the sysroot's `cargo` by absolute path, `RUSTC` and the wasm linker absolute;
  env has no `HOME`, `RUSTUP_*`, `TMPDIR`; `PATH` = toolchain `bin` + `cc` dir.
- `target_per_source` (default on in `new`): target dir named by the source digest, removed
  after every build; leftovers removed by the next build under the work lock.
- RSS watchdog (`rss.rs`, `/proc` on Linux, `ps` on macOS) sums the process group every
  `rss_poll_interval` (200 ms) and kills it above `max_rss_bytes` (4 GiB; measured peak
  921 MiB). `RLIMIT_FSIZE` 512 MiB on both platforms (`ulimit -f` block size probed at run
  time: bash 1024, dash 512). Cold template build ~8 s per `build_function`.
- `build_function` signature unchanged; additions only (`HostError`/`ToolchainError` variants,
  config fields, `with_toolchain`). `build_guest` unchanged (trusted guests).

## Review
- Round 1 (tests, rust, security): 3 majors: default resolution re-ran per call and the
  planted-env criterion (fixed: once per process, `cc` from fixed dirs, criterion amended to
  "the env at the first resolution is trusted"); grandchild kill untested (fixed). Minors:
  shallow owner/mode checks, `:` in paths, D40 overstated (e), poll-interval validation,
  error variants, simplifications, tests.
- Round 2 (all three, security slice): minors/lows only (host std tree unchecked, untested
  cache/owner call sites, post-exit group kill, fallback, flaky wall-clock test); fixed in one
  lead-checked cleanup push. Security sign-off: yes.
- Size: ~610 production lines (excluding comments) against ~400, partly the `build_guest_with`
  refactor; kept as one PR (a split after review would have cost more than it saved).

## Open / for later
- **Linux evidence**: watchdog `/proc` path, dash `ulimit -f` units and the fixed-`PATH` link
  were not run on Linux (CI down). See the approval request for how the manager chose to get it.
- D35/D40 residuals: (a) `/usr/bin` still holds other tools; (e) macOS `ps` RSS misses
  compressed/swapped memory and macOS has no `RLIMIT_AS`, a hostile source can overshoot ~2 GiB
  within one poll; (f) `setsid()` escapes the group. Owner: the required M5 container slice.
- Per-source targets mean a cold ~8 s build for every source (no reuse across builds).
- **Follow-ups from the slice-03a lead (via the manager), not taken here (08 is already over
  its size budget and past its review rounds):** (1) `arc-host` reports toolchain, disk and
  other environment failures as ordinary build failures, so `arc-build` feeds them back to B,
  which can't fix them. 08's new failures are typed (`ToolchainError`, the watchdog and config
  variants), but there is no single "environment fault vs source fault" classification; add
  one on `HostError` (e.g. a method or a wrapper) and have `arc-build` fail closed on
  environment faults. (2) No owner/mode check on `cache_dir`, and the built `.wasm` could be
  swapped between build and read-back (the target lock covers the target, not `cache_dir`);
  check `cache_dir` like the work dir and read-back/digest the `.wasm` under the lock. Natural
  home: M4/07 (builder hardening) or a small arc-host slice before 05 (loader pins digests).
  (3) The source is parsed twice (gate and narration check): perf note for later.

## Gotchas
- Isolated lead worktrees refuse `git -C` and loops containing `git`; poll the branch head
  with `gh api repos/<o>/<r>/branches/<b> --jq .commit.sha`.
- Implementer resumes sometimes end "waiting on background work" before pushing; check the
  branch head and resume it again with "don't end your turn while waiting".
- Real-build and memory-hog tests run in parallel with the pre-existing CPU-limit test; on a
  loaded machine its wall-clock bound can miss.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-host
```

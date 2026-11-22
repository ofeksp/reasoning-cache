# Slice 08: build-environment hardening in `arc-host` (M4)

**Branch:** `m4/08-build-env-hardening` **Depends on:** none (main at 95e22ad; touches only
`crates/arc-host` and docs)
**Classification:** code; paper semantics or money: no; sandbox, generated code, network,
secrets, money or `unsafe`: yes (the host-side build of model-written source, D30/D35)
**Reviewers:** tests, rust, security (full round 2: security slice)
**Size:** about 350–400 production lines, excluding tests and docs. If it runs past ~500, stop
and tell the lead: the split is 08a (toolchain path, fixed `PATH`, per-digest target) and 08b
(RSS watchdog, `RLIMIT_FSIZE`).
**Decision:** D40 (new). Re-check with `scripts/next-decision`; slice 03 uses D39.

## Goal
Close M4 entry conditions 2 (as relaxed by the user's option C, Q5), 3, 4 and 5 from
`docs/handoffs/M3-end.md` for `build_function`, the only path model-written source takes to the
compiler: the pinned toolchain's `cargo` by absolute path, resolved once at config time; a
fixed minimal `PATH`; a fresh target directory per source digest (config switch, default on);
an RSS watchdog plus `RLIMIT_FSIZE` on Linux **and** macOS. Re-check D35 (c), record D35 (f) as
still accepted under option C. The OS sandbox/container (option A) is **not** in this slice: it
is a required M5 slice before the first live B run (`docs/slices/M4/README.md`, "Build
environment").

## Paper reference
n/a (host build infrastructure, D30/D35; the paper does not specify how generated code is
compiled).

## Acceptance criteria
Behaviour, not mechanism. "The build" means the cargo process `build_function` starts and every
process it starts.

**Toolchain (condition 3, D35 b)**
- [ ] The toolchain is resolved **once, when the configuration is created** (`FunctionBuildConfig`
  or a type it holds): the pinned toolchain's (`PINNED_TOOLCHAIN`, `rust-toolchain.toml`)
  sysroot, giving absolute paths to its `cargo` and `rustc`. The operator's environment
  (`PATH`, `HOME`, `RUSTUP_HOME`, ...) may be consulted then and only then; resolution reads it
  through an injectable lookup so tests never mutate the process environment.
- [ ] Resolution is refused with a typed error, before any build, when the resolved `cargo` or
  `rustc` does not report the pinned version, when the sysroot lacks the `wasm32-wasip2`
  standard library, or when a resolved directory (the toolchain's `bin`, the `cc` directory
  below) is group- or world-writable.
- [ ] The build starts that absolute `cargo` (not a `cargo` found on `PATH`, not a rustup
  proxy), with `RUSTC` set to the same sysroot's absolute `rustc`. The build's environment
  contains no `HOME`, `RUSTUP_HOME`, `RUSTUP_TOOLCHAIN` or other rustup variable, so nothing at
  build time can redirect it to another toolchain. *(Amended after review round 1, lead,
  2026-11-22.)* The operator environment at the first resolution in a process is trusted (as
  running cargo by hand); after that, no change to `PATH`, `HOME`, `RUSTUP_HOME` or other rustup
  variables affects any build, and `cc` comes only from fixed system directories unless given
  explicitly (behavioural test: build succeeds, planted marker never written).
- [ ] An operator can give the toolchain explicitly (a sysroot path) instead of resolving it;
  it gets the same checks.
- [ ] `build_function(source, gate, cache_dir)` keeps its signature. If the default resolution
  fails, it returns the typed error (no panic). Any public API addition is additive (new
  fields stay behind `#[non_exhaustive]`, new error variants on the `#[non_exhaustive]`
  `HostError`). `build_guest` keeps its public signature; whether it adopts the absolute path is
  the implementer's call (it builds trusted, hand-written guests).

**Fixed `PATH` (condition 2 as relaxed by option C, D35 a)**
- [ ] The build's `PATH` is exactly the resolved toolchain's `bin` directory followed by the
  directory of the system C compiler `cc`, resolved at config time (absolute, canonical); no
  other entry of the operator's `PATH` reaches the build. Build scripts and proc macros of the
  locked dependencies still link (the real build succeeds on macOS; Linux per "Platform").
- [ ] Build logs redact the toolchain sysroot (e.g. `<toolchain>`) like the other host
  directories, because it sits under the operator's home.

**Target directory per source digest (condition 4, D35 d)**
- [ ] A config switch (default **on** in `FunctionBuildConfig::new`) gives every build a target
  directory of its own, named by the source's digest, under the configured target root, with
  the same owner/mode checks and lock as today. With the switch on no build ever sees another
  source's build outputs (build-script binaries, proc macros, rlibs).
- [ ] With the switch on, the per-digest directory is removed after its build, on success and
  on every failure path, once the `.wasm` has been read; leftovers from an interrupted build
  (crash, kill) are removed by the next build under the same work-directory lock. So disk use
  across builds stays bounded by one build's target (`max_target_bytes`).
- [ ] With the switch off, today's shared target directory and its behaviour (lock, size cap,
  emptying) are unchanged; the existing tests keep passing on that path.
- [ ] D40 records the measured cold-build time of the template with the switch on (one data
  point is enough) and that the default build timeout and `RLIMIT_CPU` still cover it.

**Memory and file size on every platform (condition 5, D35 e)**
- [ ] An RSS watchdog runs for the whole build: it sums the resident memory of every process in
  the build's process group at a configurable interval and, above a configurable cap, kills
  the group and returns a typed error naming the cap (not `BuildTimeout`, not a generic build
  failure). It works on Linux and macOS. A grandchild's memory counts. Defaults are set from a
  measured peak of the real template build (cap at least twice the peak) and recorded in D40.
  `None` disables it; `FunctionBuildConfig::new` enables it.
- [ ] `RLIMIT_FSIZE` is set for the build on Linux and macOS (configurable, default recorded in
  D40, large enough for the template build's biggest file): a process writing a file past it
  is stopped, the file never exceeds the cap, and the build fails with a clear error. The unit
  conversion is right on both platforms (test at the boundary).
- [ ] `RLIMIT_CPU`, the Linux `RLIMIT_AS`, the timeout, the `.wasm` and target-size caps keep
  working as before (existing tests unchanged).

**Records**
- [ ] D40 in `docs/ARCHITECTURE.md` (status "proposed (M4/08)"): the toolchain resolution and its
  checks, the fixed `PATH`, the per-digest target switch, the watchdog and `RLIMIT_FSIZE` with
  defaults and measurements, and the status of every D35 residual: (a) reduced to the
  toolchain `bin` plus the `cc` directory (that directory, e.g. `/usr/bin`, still holds other
  tools; OS sandbox in M5), (b) closed, (c) re-checked and still accepted (the index-cache
  source is unchanged), (d) closed with the switch on, (e) closed by the watchdog and
  `RLIMIT_FSIZE`, with the polling gap below, (f) still accepted under option C, owner: the M5
  container slice. D35's residual list points to D40; D29's build limits mention the new ones.

## Bounds
- Memory between two watchdog polls: overshoot bounded by the poll interval (default recorded
  in D40); a process that lives shorter than one interval can be missed: bounded by
  `RLIMIT_CPU`, the build timeout and, on Linux, `RLIMIT_AS`. Tested by the watchdog tests
  (a slow-growing process is caught; the interval is configurable).
- A grandchild that calls `setsid()` leaves the process group, so it escapes both the watchdog
  and the group kill (D35 f): accepted until the M5 container slice; no new test (the locked
  build scripts don't do it, as before).
- Disk during a build: each file bounded by `RLIMIT_FSIZE`; rustc writes a fixed set of files
  for one crate; the whole target by `max_target_bytes` after the build; across builds by the
  per-digest removal. Tested by the `RLIMIT_FSIZE` and per-digest removal tests.
- Config-time resolution runs the operator's `rustc`/`rustup` once with the operator's
  environment (trusted, as running cargo by hand); bounded by a timeout. Not reachable from
  model output.

## Tests to add first
Binding tests are mutation-confirmed: the PR shows each fails when the code it guards is
broken. Never mutate the process environment in tests (use the injectable lookup); no paid
calls.
- `arc-host` toolchain tests (module name the implementer's call):
  - resolution with an injected `PATH` holding planted `cargo`/`rustc`/`rustup` scripts that
    write a marker returns the real pinned sysroot; the build command's program is that
    absolute `cargo` and `RUSTC` its `rustc`;
  - a fake sysroot whose `cargo`/`rustc` report another version, one without `wasm32-wasip2`,
    and a group/world-writable toolchain `bin` or `cc` directory are each refused with their
    typed error;
  - an explicit sysroot gets the same checks.
- Build environment: the env of the cargo command is exactly the expected set (no `HOME`,
  `RUSTUP_*`; `PATH` equals the two resolved directories); a real `build_function` run with an
  injected operator env that plants hostile `cargo`/`cc`/`rustup` on `PATH` and a hostile
  `RUSTUP_HOME`/`HOME` succeeds and writes no marker.
- Per-digest target: two sources get two different target directories (inspecting builder);
  the directory is gone after success and after a failing build; a planted leftover digest
  directory is removed by the next build; with the switch off the shared directory is used and
  the existing target-lock and size-cap tests pass.
- Watchdog: a process group whose child (or grandchild) grows past a small cap is killed and
  the typed error returned within a bounded time; a build under the cap is unaffected; with
  the watchdog off nothing is killed.
- `RLIMIT_FSIZE`: a child writing past a small cap fails and the file is at most the cap;
  writing exactly at the cap succeeds.
- Regression: all existing `tests::isolation`, `tests::function`, `tests::build` tests pass
  unchanged (except where they assert the old inherited `PATH`/`HOME`, which this slice
  replaces on purpose: say which in the PR).

## Platform-specific tests
The watchdog's RSS reading, the `RLIMIT_FSIZE` unit conversion and the fixed `PATH` link step
differ between Linux and macOS. Local runs are macOS. Linux evidence is needed before approval;
GitHub Actions is down (`docs/ORCHESTRATION.md`, "CI unavailable"), so the lead asks the
manager how to get it (a Linux VM/container, or approval with the gap recorded and a Linux run
when CI returns).
- watchdog tests: Linux + macOS; evidence: macOS local `gate-pr`; Linux per the manager.
- `RLIMIT_FSIZE` boundary tests: Linux + macOS; same.
- real `build_function` with the fixed `PATH`: Linux + macOS; same.

## Out of scope
- The OS sandbox/container build environment (network off, read-only root, pid namespace,
  cgroup kill): required M5 slice before the first live B run.
- Changing where the sparse-index cache or the `.crate` files come from (D35 c stays as is).
- `build_guest` hardening beyond what sharing code gives for free.
- A cross-build component cache or reuse of per-digest targets between builds.

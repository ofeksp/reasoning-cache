# Brief: M5/02 container build environment (input for the design drafts)

One-way door (trust boundary: model-written Rust is compiled). Drafts: `scripts/codex-review
draft` and one Claude agent, independently, from this brief alone. The lead writes the spec
(`docs/slices/M5/02-container.md`) from them.

## Problem
B (the builder model) writes Rust; `arc-host` compiles it to a `wasm32-wasip2` component with a
pinned cargo/rustc (`crates/arc-host/src/function_build.rs`, `build_component`; D35, D40, D55
in `docs/ARCHITECTURE.md`). The *run* of the component is sandboxed by wasmtime. The *compile*
is not: build scripts and proc macros of the locked template dependencies run natively, and
rustc itself parses hostile input (const eval, macro expansion, huge statics). Today the compile
runs on the bare host with in-process hardening only (fixed env and PATH, rlimits, RSS watchdog,
per-source target dir, offline `--locked` registry copy, D40/D55). The owner decided (Q5, option
C) that a container build environment is **required before the first live B run**. Until then a
live `arc build` is refused unless `ARC_ALLOW_HOST_BUILD=1` (D58 b).

## Binding decisions (user, 2026-11-24)
- A standard image definition (Containerfile), run through a Docker-compatible CLI, `docker` or
  `podman`, auto-detected. Linux runs it natively (and CI); macOS uses colima (Lima-based) or
  Docker Desktop.
- After this slice the container is the normal path for live builds.
- Tests must pass `scripts/gate test` with no container runtime installed (fakes behind a
  trait); a real-container test is `#[ignore]` and runs locally only. No container runtime is
  installed on the development machine today (macOS arm64; a Lima Ubuntu VM is used for Linux
  tests).

## Residuals this slice owns (from ARCHITECTURE.md)
- D40 (e): memory bounded only by a polling RSS watchdog (overshoot ~2 GiB/200 ms; macOS misses
  compressed/swapped pages) -> cgroup memory limit.
- D40 (f): network off, read-only root, pid namespace, cgroup kill.
- D40 (a): the `cc` directory (`/usr/bin`) holds other tools.
- D55 (f)/(g): a swapped *ancestor* of the work/target dir can make cargo read a planted
  `config.toml` and run code as the user (leaf-only owner checks) -> private filesystem.
- D55 (e): Cranelift compile of the built component (in-process, wasmtime) has no deadline or
  memory cap; named a residual of "the container slice (cgroup CPU and memory over the whole
  process)". Bringing a compiled artifact back from another process needs wasmtime's `unsafe`
  `Component::deserialize`.
- D52 (i)(3) + review triage C4, C6 (`docs/reviews/M4-triage.md`): a detached candidate build
  (its future dropped at the deadline or on Ctrl-C) still waits on arc-host's blocking work/target
  lock and can publish `<sha256(source)>.wasm` into the store after the store was unlocked; a
  later build of identical source overwrites an accepted component (fails closed at save/load by
  digest). Staging and cancellation of builds.
- Security minor-1 / D58 b: replace the `ARC_ALLOW_HOST_BUILD` stopgap.

## Constraints
- Crates: `arc-host` (compile step), `arc-cli` (selection, messages), Containerfile, `scripts/`;
  `arc-build` only where unavoidable (shared with a parallel slice; list the files).
- No `unsafe` unless truly needed (then smallest scope + security review).
- Errors via `thiserror`; no panics; every limit has a test or names what bounds it.
- Replay builds (`--replay`, all tests, `gate full`) must keep working with no runtime.
- About 400 production lines per slice; split if larger.

## Questions each draft should answer
1. What runs inside the container (only cargo/rustc? the whole `build_component`? the whole
   `arc build`?), and how source goes in and the `.wasm` comes out (bind mounts, stdin/stdout,
   `cp`). Note colima mounts only parts of the host filesystem into its VM.
2. How the image is defined, pinned and built (toolchain version, wasm target, the template's
   locked crates, base image digest), and how `arc` knows the image it runs is the right one.
3. The `docker run` / `podman run` flags that give the isolation above, and which differ between
   docker, rootless podman and colima.
4. Timeouts, cancellation and cleanup: no container may outlive its build (timeout, Ctrl-C,
   `arc` killed).
5. Runtime detection and trust (which binary, from where, which environment it gets).
6. How builds pick host vs container; what replaces `ARC_ALLOW_HOST_BUILD`.
7. Which residuals above close, which stay (with what bounds them), and what you would split
   into a second slice.
8. Behaviour-level acceptance criteria and the tests (fake runner) that prove them.

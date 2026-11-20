# Handoff: M3 / 01-wit-and-toolchain (2026-11-20)

**From:** M3 lead session for slice 01 (worktree `m3-exec-host-29dc5d`). **To:** the next M3 lead, for slice 01b, via the manager.
This handoff is meant to be self-sufficient. Read it together with `docs/slices/M3/README.md`, `01b-source-gate.md` and ARCHITECTURE D25–D31.

## Done
- **Specs.** M3 slice specs 01, 01b and 02–06, plus decisions D25–D31: PR #26, merged. D5 = wasm components in wasmtime, decided by the user.
- **Slice 01.** WIT contract, `guests/` workspace (target `wasm32-wasip2`), and the `arc-host` skeleton: engine, import allow-list, `build_guest`. PR #29, merged after manager approval.
  - Two review rounds: spec on Sonnet, rust, tests, and security.
  - Security re-verified every fix with its own reproductions.
  - The manager accepted the size: 659 lines in `arc-host` plus a 131-line SDK, because of the hardening.

## Public API (`arc_host`)
- **`HostEngine::new(&HostConfig)`.**
  - Turns on the component model, fuel and epoch interruption.
  - Turns off every proposal beyond WASM2 plus component model. The list is in `DISABLED_PROPOSALS` (crate-private) and every entry is tested.
  - `HostConfig` currently has only `max_component_bytes`, default 16 MiB. Slice 02 adds the rest of the D29 limits.
- **`CacheModule::compile(&HostEngine, &[u8])`.**
  - It first checks the size, then runs `Component::from_binary`.
  - Imports must be instances named `arc:cache/host@0.1.0` or one of the 14 std-baseline WASI interfaces at `@0.2.<n>`. Anything else returns `ForbiddenImport`, with the name capped at 256 bytes.
  - The only allowed export is `run: func() -> result<_, string>`. Anything else returns `BadExports`.
  - `digest()` returns a `ComponentDigest([u8; 32])`: the SHA-256 of the bytes, with hex `Display`.
- **`build_guest(manifest, package, target_dir, &BuildOptions)`.**
  - Runs `cargo build --release --locked --offline --target wasm32-wasip2`.
  - Environment: `env_clear` plus `PATH`, `HOME`, `RUSTUP_HOME` and `CARGO_HOME`. `RUSTUP_TOOLCHAIN` is pinned and tested against `rust-toolchain.toml`.
  - Cargo runs with cwd `/` and `CARGO_BUILD_BUILD_DIR=<target_dir>`. Wrappers and the wasm linker are overridden with `--config`, and `CARGO_ENCODED_RUSTFLAGS` is set empty.
  - `BuildOptions { timeout, max_log_bytes }` controls limits. On timeout the process group is killed and `BuildTimeout { after, group_killed }` is returned.
  - The log keeps stdout and then stderr. It is redacted before truncation: target, source, `CARGO_HOME`, `RUSTUP_HOME` and `$HOME` paths are replaced. The tail is kept.
  - Unix only.
- **`HostError`** (`#[non_exhaustive]`): `Engine`, `ComponentTooLarge`, `InvalidComponent` (carries no guest bytes), `ForbiddenImport`, `BadExports`, `Io { path, source }`, `InvalidPackageName`, `MissingArtifact`, `BuildTimeout`, `GuestBuild` (contains compiler diagnostics on purpose; treat as untrusted text).
- **Guest SDK `guests/arc-guest`.**
  - Functions: `load` (returns an `Entry` struct), `store`, `narrate`, `call` (this is WIT `do`).
  - `export_function!(path::run)` may be used once per crate.
  - The `Error` type implements `std::error::Error`.
- **WIT:** `wit/arc-cache.wit`, package `arc:cache@0.1.0`, world `semantic-function`. It has no enter or exit import (D27).

## In flight
- None.

## Next
1. **`docs/slices/M3/01b-source-gate.md`.** Build order is 01 → 01b → 02, with `reviewer-security` on each slice.
   - **Hard acceptance criterion (manager): cargo isolation.**
     - `build_function` uses a host-owned `CARGO_HOME`, with a vendored or pre-fetched registry and no user config.
     - It builds in a directory with no user-writable ancestors and no reachable ancestor `.cargo/`.
     - Tests plant every vector from security round 2 on #29 and show none reaches the build: `[env]` with `PATH force` and `DYLD_INSERT_LIBRARIES`/`LD_PRELOAD`; `[source]` replacement with checksums copied from the lockfile, which `--locked` does not catch; `paths`; `build.build-dir`; a `links` override; and host linkers via `[target.<triple>]` and `[target.'cfg(target_os=…)']`.
     - Plant them both in a parent directory and in `$CARGO_HOME/config.toml`.
     - Slice 01's cwd `/` fix closes the parent-directory vectors only. `$CARGO_HOME/config.toml` is still read.
   - **Token-vs-text tests (manager):**
     - A string literal, raw string or comment containing `include_str!(` is accepted.
     - `#[doc = include_str!(…)]` and `#[doc = env!(…)]` are rejected.
   - **Optional (manager, not blocking).** `kill_group` could use `rustix`'s safe process-group kill instead of spawning `/bin/kill`. If adopted, it must pass `cargo deny`.
   - **`fresh tempfile::TempDir`.** The spec says this, but it is `/tmp` on Linux, which is user-writable. The isolation criterion above overrides it.
2. **`02-sandboxed-invocation.md`.** It carries these caveats from security on #29 into its brief:
   - `compile` checks import names and kinds, but not what an allowed instance contains. An allowed WASI name can declare any functions, resources or nested instances. This is safe only while the host never links a real implementation under an allowed WASI name. Keep it that way.
   - `define_unknown_imports_as_traps` can return `Err` if an allowed instance exports a core module or a component type. Treat that as an error and never panic.
   - Stub resources are `ResourceType::host::<()>`. Never put `()` behind a real host resource.
   - Instantiation and trap-binding APIs take `&CacheModule`, never a raw `&Component`, so nothing bypasses `compile`.
   - A module declaring `(memory 65536)` (4 GiB) compiles. The 64 MiB cap (D29) comes only from `StoreLimits`.

## Decisions made (and why)
- **D25–D31: proposed (M3)**, in ARCHITECTURE.md. The specs are approved. Promote each row to "decided" once its slice merges: D26 and D28 with slice 01, D30 with 01b.
- **D29 additions:**
  - `max_component_bytes` (16 MiB, checked before compiling);
  - a build timeout with a capped log.
  - Recorded in ARCHITECTURE.md: yes.
- **Rustflags.** `--config target.*.rustflags=[]` merges with config-file arrays instead of overriding them, so the code sets `CARGO_ENCODED_RUSTFLAGS=""` instead.
- **Runner.** Not overridable: cargo rejects the key, and `cargo build` never runs a runner.
- **Failure order.** The `forbidden-fs` guest is rejected naming `wasi:clocks/wall-clock`, because the first forbidden name in sorted order wins. The spec was updated to match.

## Gotchas
- **Serial guest-build tests.** `.config/nextest.toml` runs the guest-building `arc-host` tests one at a time. Otherwise parallel processes re-link the same `target/guests/*.wasm` and get an intermittent `MissingArtifact`. The same file sets a watchdog: 60 s × 3.
- **Pre-fetch first.** The gate runs `cargo fetch --manifest-path guests/Cargo.toml --locked` before tests, because tests build offline. Run it yourself before `cargo nextest run -p arc-host`.
- **cargo-deny flag order.** For the guests workspace, `--config deny.toml` must come before `check`.
- **Detecting a missing group kill on macOS.** Killing cargo alone also kills its rustc, so rustc can't show that the group kill is missing. The timeout test uses a `sleep` grandchild started from `build.rs`.
- **Test-only `build.rs`.** That `build.rs` is in a test fixture only. The 01b template forbids `build.rs`.
- **`setsid`.** A grandchild that calls `setsid()` escapes the group kill (documented).
- **wasmtime 50.0.3 API.** `imports()` and `exports()` yield `(name, ComponentExtern)`; the item is in `.ty`.
- **WIT keyword.** `do` is written `%do` in WIT; wit-bindgen names it `do_`.
- **Coordination notes** for this session group are in the shared side-session notes folder, file `m3-lead-coordination.md`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-host
```

# Handoff: M3 / 01b-source-gate (2026-11-20)

**From:** M3 lead session for slice 01b (worktree `mystifying-kirch-f5ab4d`). **To:** the next M3 lead, for slice 02, via the manager.
Read this with `docs/handoffs/M3-01-wit-and-toolchain.md` (slice 01 API and gotchas, still valid), `docs/slices/M3/02-sandboxed-invocation.md` and ARCHITECTURE D25–D31, D35.

## Done
- **Slice 01b:** the generated-source build gate and cargo isolation. PR #43 was merged at `ab71b5f` after manager approval.
  - **Reviews:** two rounds. The spec reviewer ran on Sonnet; rust, tests and security also reviewed.
  - **Security:** signed off explicitly after about 84 bypass attempts, with no bypass found.
  - **Size:** about 1.5k production lines out of +4.9k total (the rest is tests, fixtures and docs). Nearly all of the extra is hardening the reviewers required.

## Public API (`arc_host`, added by 01b)
- **`build_function(source, &SourceGate, cache_dir) -> Result<PathBuf, HostError>`** and `build_function_with_config(.., &FunctionBuildConfig)`:
  1. The gate runs first. A rejected source never touches the filesystem or cargo.
  2. The source is written as `src/generated.rs` into a copy of the host-owned template `guests/template/`, inside a fresh `TempDir` under the work dir.
  3. The build runs `--offline --locked`.
  4. The output is `<cache_dir>/<sha256(source)>.wasm`.
  - The module is `function_build` (the spec said `guest_build::build_function`; the spec has since been updated).
- **`FunctionBuildConfig::new(cache_dir)`:**
  - The work dir defaults to `<cache_dir>/.build`. It is mode 0700, owner-checked and `flock`ed.
  - The target dir defaults to `<work>/target`. It gets the same owner and mode checks, plus its own lock, held until the `.wasm` has been read.
  - It also holds the limits below.
- **`SourceGate::default()`:** the spec's allow-lists. The lists are private.
  - `with_attribute`, `with_macro` and `with_derive` extend them. They refuse never-safe names (`cfg_attr`, `path`, `link*`, `no_mangle`, `unsafe`, `doc`, `derive`, `proc_macro*`, forbidden idents and more) with an `UnsafeExtension` error.
  - M4 may extend the lists only with lead and security sign-off.
- **`SourceError { construct, line, column, reason }`:** every rejection is collected. `HostError::SourceRejected` shows at most `MAX_DISPLAYED_SOURCE_ERRORS`, followed by "and K more", because that text goes into B's prompt.
- **New `HostError` variants:** `SourceRejected`, `AmbientCargoConfig`, `Registry(RegistryProblem)`, owner and mode errors, `BuildOutputTooLarge`, and others. See `error.rs`.
- **Limits (D29):**
  - `.wasm` at most 16 MiB, checked before it is read;
  - target dir at most 2 GiB, emptied when over;
  - `RLIMIT_CPU` of 240 s per compiler process (soft limit; the hard limit is +5 s, so the kill is SIGXCPU and not SIGKILL);
  - an 8 GiB address-space limit on **Linux only**.
  - They are applied through a `/bin/sh -c 'ulimit …; exec "$@"'` wrapper whose arguments are positional parameters, so no `unsafe` is needed.
  - Source input is at most 256 KiB, with nesting depth at most 128 and at most 1024 tokens nested without a `;` (needed because `syn` recursion can overflow the stack).
- **Fixtures:** `guests/gsm8k/*.rs` holds two GSM8K-style functions, which slice 05 reuses, plus a fixture using serde derive, `json!`, `BTreeMap` and `format!`.
- **Process-group kill:** now uses `rustix` instead of spawning `/bin/kill`.

## In flight
- None.

## Next
1. **`docs/slices/M3/02-sandboxed-invocation.md`.** Carry the slice-02 caveats from the 01 handoff into its brief:
   - a real implementation must never be linked under an allowed WASI name;
   - an `Err` from `define_unknown_imports_as_traps` is an error, never a panic;
   - `()` must never sit behind a real resource;
   - the APIs take `&CacheModule`;
   - the 64 MiB memory cap comes only from `StoreLimits`.
2. **Residual risks of D35, for slice 06 / M4 to revisit** (the manager asked for these to be tracked):
   - **Trusted host env:** `PATH`, `HOME` and `RUSTUP_HOME` are inherited from the host and trusted. A compromised user toolchain is out of scope. Consider dropping `HOME` for function builds, since rustup only needs `RUSTUP_HOME`.
   - **No memory cap on macOS:** macOS does not enforce `RLIMIT_AS`. A source with four 256 MiB statics peaked at 3.36 GB before the 2 GiB target cap fired. Follow-up: a file-size rlimit and an RSS watchdog.
   - **`setsid` grandchildren:** a grandchild that calls `setsid()` escapes the process-group kill on timeout (documented in slice 01).
3. **Follow-ups from PR #43, not blocking:**
   - allow-list the lint names `#[allow(…)]` takes (security L3; the CPU limit already bounds const-eval spins);
   - reject `as <derive/attribute name>` renames (security I1);
   - forbid `__wit_bindgen`/`wit_bindgen` (security I2);
   - simplify the registry code via vendoring or the `cargo-lock` crate (needs security sign-off on a host-written `CARGO_HOME/config.toml`);
   - make the `control_*` tests also plant in `$CARGO_HOME`;
   - a behavioural `--offline` test;
   - `FunctionBuildConfig::new` returning `Result`;
   - a `SourceRejection` newtype;
   - the target-lock scope gap (no test hook between dropping the lock and the read);
   - off-by-one at exactly the size caps;
   - a `run`-signature check in the gate (a wrong `run` is currently a `GuestBuild` compile error);
   - `docs/caches/README.md` (slice 05) should list the ASCII-identifier rule, the reserved names (`line`, `file`, `column`, `env`) and the nesting limit.
4. **For the manager:** D26, D28 and D29 are still marked "proposed (M3)", although the 01 handoff said to promote D26 and D28 when slice 01 merged. D30 and D35 are "decided". Promoting them is outside this handoff PR's standing approval.

## Decisions made (and why)
- **D35, cargo isolation:**
  - Cargo runs from `/`. The build fails closed if `/.cargo/config*` exists.
  - `CARGO_HOME` is owned by the host and rebuilt for every build. It holds only the locked `.crate` files, which the host checks against the `Cargo.lock` SHA-256, plus their sparse-index entries. The host does the checking because **cargo compiles a tampered cached `.crate` without re-checking it** (a test shows this).
  - A workspace stub for `arc-guest` means cargo reads no `Cargo.toml` above the build dir.
  - Host paths are remapped to `/build` in the module, and logs redact the work and cache dirs.
  - The work dir is not in `/tmp`; this overrides the spec's plain `TempDir`.
  - Recorded in ARCHITECTURE.md: yes.
- **D29 additions** (the build caps above, and the macOS memory gap): recorded, yes.
- **Gate strictness beyond the spec:**
  - `//!` comments are rejected (they are inner attributes; manager kept this).
  - Non-ASCII identifiers are rejected.
  - `as <allow-listed macro name>` is rejected.
  - Recorded in the 01b spec: yes.
- **`guests/arc-guest/Cargo.toml`** no longer inherits fields from the guests workspace, so that cargo doesn't search parent directories for a workspace. It must be kept in sync with `guests/Cargo.toml` by hand (there is a comment there).

## Gotchas
- **Linux-only tests run only on CI.** The memory-limit test and the SIGXCPU behaviour exist only on Linux, so local macOS runs can't exercise them. Linux sends SIGKILL instead of SIGXCPU when the soft and hard CPU limits are equal, which is why the hard limit is soft + 5.
- **macOS limit-flag order.** macOS rejects setting the hard limit before the soft one; the soft `ulimit` must come first.
- **Slow isolation tests.** These tests take about 280 s of the gate; each one stays under the 180 s nextest watchdog. They run one at a time (`.config/nextest.toml`).
- **Tests that share locks.** A test that shares both the work dir and the target dir can't tell which lock serialised it. Test each lock with the other resource kept distinct.
- **Nesting-limit resets.** The run counter resets on `;`, `,` and `=>` but **not** on `->`. A `fn() -> fn() -> …` chain must stay counted, or `syn` overflows the stack (there is a test for this).
- **Pre-fetch first.** As in slice 01, run `cargo fetch --manifest-path guests/Cargo.toml --locked` before `cargo nextest run -p arc-host`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-host
```

# Slice 01: WIT, guest toolchain, host skeleton (M3)

**Branch:** `m3/01-wit-and-toolchain` **Depends on:** none
**Reviewers:** spec, rust, tests, security

## Goal
The WIT contract between host and cache functions, a separate `guests/` workspace that builds
`wasm32-wasip2` components, and a new `arc-host` crate that compiles a component and rejects any
component whose imports go beyond the allowlist (D25, D26, D28, D30).

## Paper reference
§2.1: the primitives `load`, `do`, `narrate`, `lm`, `extract`, `convert`/`smart_convert` and
`invoke_tool`, and the semantic function `f: Context → dict[str, Any]`. D5 (user): primitives
are WIT host imports; the guest gets no filesystem, network, env, clock or random.

## Design (binding)
- `wit/arc-cache.wit` at the repo root (shared by host and guests), exactly this interface (doc
  comments may be added):
  ```wit
  package arc:cache@0.1.0;

  interface host {
    /// JSON text of one value (D6, D26).
    type json = string;
    record loaded { description: string, value: json, score: f32 }
    variant host-error {
      not-found(string), invalid-json(string), limit(string),
      callee-failed(string), unsupported(string), llm(string),
    }
    /// Outputs of a `do` call, kept with their embeddings (D27).
    resource outputs {
      load: func(query: string) -> result<option<loaded>, host-error>;
      get: func(description: string) -> option<json>;
      to-json: func() -> json;
    }
    load: func(query: string) -> result<option<loaded>, host-error>;
    store: func(description: string, value: json) -> result<_, host-error>;
    narrate: func(text: string) -> result<_, host-error>;
    %do: func(description: string, payload: json) -> result<outputs, host-error>;
    lm: func(prompt: string) -> result<string, host-error>;
    extract: func(text: string, description: string) -> result<json, host-error>;
    convert: func(value: json, target: string) -> result<json, host-error>;
    smart-convert: func(value: json, target: string) -> result<json, host-error>;
    invoke-tool: func(name: string, args: json) -> result<json, host-error>;
  }

  world semantic-function {
    import host;
    export run: func() -> result<_, string>;
  }
  ```
  There is deliberately **no** `enter`/`exit`/frame import (D27).
- `rust-toolchain.toml`: add `targets = ["wasm32-wasip2"]` (rustup installs it locally and in CI
  via `setup-rust-toolchain`).
- `guests/Cargo.toml`: its own workspace (`resolver = "3"`, own `Cargo.lock` committed, release
  profile `opt-level = "s"`, `panic = "abort"`, `lto = true`, `strip = true`, `codegen-units = 1`).
  The root workspace must not pick it up (`members = ["crates/*"]` already; add
  `exclude = ["guests"]` if cargo complains).
  - `guests/arc-guest`: SDK library. Runs `wit_bindgen::generate!` on `../../wit` with
    `pub_export_macro: true`, re-exports the bindings, and offers thin safe helpers taking and
    returning `serde_json::Value` (`load`, `store`, `narrate`, `call` for `do`), and the
    `export_function!(path::to::run)` macro that the slice 01b template uses to export a plain
    `pub fn run() -> Result<(), String>`. It must not add
    behaviour the host doesn't enforce. Deps: `wit-bindgen = "0.63"` (`default-features = false`,
    features `macros`, `realloc`), `serde_json`. Guest crates may contain `unsafe` (wit-bindgen
    glue); the wasm sandbox, not the guest's lints, is the security boundary (D28).
  - `guests/echo`: a `cdylib` whose `run` narrates `"echo"` and returns `Ok(())`.
  - `guests/forbidden-fs` (`std::fs::read("/etc/passwd")`), `guests/forbidden-net`
    (`std::net::TcpStream::connect`), `guests/forbidden-random` (`std::collections::HashMap::new()`
    + insert), `guests/forbidden-wallclock` (`std::time::SystemTime::now()`): negative fixtures.
    Each must actually reference the API so the import survives dead-code elimination.
- `crates/arc-host` (new, D25). Deps: `wasmtime = { version = "=50.0.3", default-features = false,
  features = ["runtime", "cranelift", "component-model", "std"] }` in the root
  `[workspace.dependencies]`; `thiserror`, `sha2`, `hex` (workspace). No `wasmtime-wasi`.
  - `HostConfig` (all limits from D29 as fields with `Default`; this slice only needs the engine
    flags, the rest are used by 02/03 and are added there).
  - `HostEngine::new(&HostConfig) -> Result<HostEngine, HostError>`: `Config` with
    `wasm_component_model(true)`, `consume_fuel(true)`, `epoch_interruption(true)`,
    and **every proposal not needed explicitly off** (threads, GC, stack switching, component
    async, memory64, …: list what 50.0.3 exposes and disable what is on by default).
  - `CacheModule::compile(&HostEngine, wasm: &[u8]) -> Result<CacheModule, HostError>`:
    `Component::from_binary`, then checks `component_type().imports()` against the allowlist:
    `arc:cache/host@0.1.0` plus exactly the 14 std-baseline WASI interfaces in
    `docs/slices/M3/README.md` (match name **and** `@0.2.x` version prefix). Anything else →
    `HostError::ForbiddenImport { name }` (first offending name, deterministic order). Exports
    must be exactly `run` with the WIT type → else `HostError::BadExports`. Keeps the SHA-256 of the
    bytes (`CacheModule::digest()`).
  - `HostError` (`thiserror`, `#[non_exhaustive]`): `Compile(String)`, `ForbiddenImport { name }`,
    `BadExports(String)`, `Io(String)`, `GuestBuild(String)`. Never embed guest-supplied bytes.
    *Round 1 review:* `Compile` is split into `Engine(#[source])` and `InvalidComponent`, `Io`
    carries a path and the `io::Error`, plus `ComponentTooLarge`, `InvalidPackageName`,
    `MissingArtifact` and `BuildTimeout`; `ForbiddenImport.name` is capped at 256 bytes.
  - `arc_host::guest_build` (pub, used by tests now and by M4's builder later):
    `build_guest(manifest: &Path, package: &str, target_dir: &Path) -> Result<PathBuf, HostError>`
    runs `cargo build --release --locked --offline --target wasm32-wasip2 -p <package>
    --manifest-path <manifest>` with `CARGO_TARGET_DIR=<target_dir>`, `env_remove` of `RUSTFLAGS`,
    `CARGO_ENCODED_RUSTFLAGS`, `RUSTC_WRAPPER` and every `CARGO_*` var inherited from an outer
    cargo/nextest except `CARGO_HOME`, and returns `<target_dir>/wasm32-wasip2/release/<package
    with - → _>.wasm`. Stdout/stderr are captured and truncated into `GuestBuild` on failure.
    *Round 1 review:* takes a fourth `&BuildOptions { timeout, max_log_bytes }`; the env is
    `env_clear()` plus `PATH`/`HOME`/`RUSTUP_HOME`/`CARGO_HOME`, `RUSTUP_TOOLCHAIN` pinned;
    `--config` overrides and an empty `CARGO_ENCODED_RUSTFLAGS` defeat config-file wrappers,
    rustflags and the wasm linker; the build runs in its own process group with a timeout;
    the log keeps the tail with `$HOME` and the build dirs redacted.
  - Test helper (in `tests/common/mod.rs` or a `#[cfg(test)]` module): builds a guest into
    `<workspace>/target/guests` once per process (`OnceLock`).
- `scripts/gate`:
  - `fast`: also `cargo fmt --manifest-path guests/Cargo.toml --all -- --check` and
    `cargo clippy --manifest-path guests/Cargo.toml --workspace --target wasm32-wasip2 --locked -- -D warnings`.
  - before `test`: `cargo fetch --manifest-path guests/Cargo.toml --locked` (so tests stay
    `--offline`).
  - `full`: also `cargo deny --manifest-path guests/Cargo.toml --log-level error check`.
  - `cargo machete` already scans `guests/`; make sure it passes.
- `CLAUDE.md` Layout: add `crates/arc-host`, `guests/` and `wit/`.
- CI: no workflow change expected (the toolchain file installs the target). If
  `setup-rust-toolchain` does not install it, add `target: wasm32-wasip2` there and say so.
- `deny.toml` is **not** loosened. If any advisory/licence/ban fails, stop and report the exact
  entry and alternatives tried to the lead.

## Acceptance criteria
- [ ] `wit/arc-cache.wit` matches the design; both `bindgen!` (host) and `generate!` (guest)
      consume it.
- [ ] `scripts/gate full` passes locally and in CI with the unchanged `deny.toml`, including the
      guests' deny check.
- [ ] `CacheModule::compile` accepts `echo`; rejects each `forbidden-*` guest with
      `ForbiddenImport` naming the first offending import in sorted order:
      `forbidden-fs` → `wasi:clocks/wall-clock@0.2.12` (`wasi:filesystem/types` depends on the
      wall clock; the full forbidden list also has `wasi:filesystem/{preopens,types}`),
      `forbidden-net` → `wasi:sockets/…`, `forbidden-random` → `wasi:random/…`,
      `forbidden-wallclock` → `wasi:clocks/wall-clock…`.
- [ ] A hand-written WAT/WIT component exporting the wrong `run` signature, or no `run`, is
      `BadExports`.
- [ ] `HostEngine` has fuel and epoch interruption on, and the disabled proposals listed in a doc
      comment with the 50.0.3 feature names.
- [ ] `build_guest` builds offline with a scrubbed environment; a non-existent package returns
      `GuestBuild` (not a panic).
- [ ] No `unsafe` in `arc-host`; `arc-core` gains no wasm dependency.
- [ ] Doc comments cite §2.1, D5, D25, D26, D28, D30.

## Tests to add first
- `arc-host::tests::compile_accepts_echo_guest`
- `arc-host::tests::compile_rejects_{fs,net,random,wallclock}_guest`: exact `ForbiddenImport` name.
- `arc-host::tests::compile_rejects_bad_exports`
- `arc-host::tests::compile_rejects_garbage_bytes` → `InvalidComponent` (was `Compile`), message
  contains no input bytes.
- `arc-host::tests::build_guest_unknown_package_errors`
- `arc-host::tests::engine_has_fuel_and_epoch` (a store without `set_fuel` traps on the first
  instruction of `echo`, proving fuel is on).

## Out of scope
- Instantiating or running guests (slice 02), `do` (03), LLM primitives (04).
- Compiling B's generated code (M4): only the `build_guest` primitive exists here.

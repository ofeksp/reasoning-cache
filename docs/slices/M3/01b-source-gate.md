# Slice 01b: generated-source build gate (M3)

**Branch:** `m3/01b-source-gate` **Depends on:** 01
**Reviewers:** spec, rust, tests, security (**explicit sign-off required**)

## Goal
Compiling a cache function runs `rustc` and `cargo` on the **host**, outside the wasm sandbox.
This slice makes the build path itself safe for LLM-written source (M4's builder output) (D30):
1. the source is one file dropped into a host-owned crate template;
2. an allow-list source gate checks it before cargo ever sees it;
3. the build runs offline and locked, with a scrubbed environment, in a fresh directory.

## Threat model
Without this gate, B's source could do any of these at build time:
- read host files: `include_str!("../../.env")`, `include_bytes!`, `include!`, `#[path = "…"] mod x;`,
  or `#[doc = include_str!(…)]`;
- read the build environment: `env!` / `option_env!`;
- run native code: a `build.rs`, a new proc-macro dependency, or `#[link]` / `extern` blocks.

The values would then end up inside the module and leak through `narrate`, the outputs or an `lm`
prompt. The wasm sandbox (D28) does not help, because all of this happens before the module exists.

## Design (binding)
- **Template (host-owned).** It is committed under `guests/template/`, and B never writes or
  changes any of it.
  - `Cargo.toml`: a workspace with one package `cache-fn`, `[lib] crate-type = ["cdylib"]`, no
    `build.rs`, and fixed deps only: `arc-guest` (by relative path inside the template),
    `serde_json`, and `serde` with `derive`.
  - The `Cargo.lock` is committed, so `--offline --locked` makes adding crates impossible.
  - The template's own `src/lib.rs` contains only `mod generated;` and
    `arc_guest::export_function!(generated::run);`.
  - B's file becomes `src/generated.rs` and must define
    `pub fn run() -> Result<(), String>`. The exact signature follows the `arc-guest` SDK from
    slice 01.
- **Build.**
  - Entry point: `arc_host::build_function(source: &str, gate: &SourceGate,
    cache_dir: &Path) -> Result<PathBuf, HostError>` (module `arc_host::function_build`;
    `build_function_with_config` takes a `FunctionBuildConfig`). *As implemented.*
  - Steps:
    1. Run the source gate; a rejected file never reaches the filesystem or cargo.
    2. Create a fresh `tempfile::TempDir` **inside the host-owned work directory**
       `<cache_dir>/.build` (0700, owner-checked, locked; not `/tmp`). This replaces the
       plain `TempDir` per the cargo-isolation criterion below (D35).
    3. Copy the template, `arc-guest` and `wit/` into it, and write `src/generated.rs`.
    4. Run `build_guest` from slice 01: `--offline --locked`, scrubbed env, `--config` overrides
       none, a host-owned `CARGO_HOME`, and the D29 resource limits.
    5. Copy the `.wasm` into `cache_dir`, named by the SHA-256 of the source, if it is within
       the size cap.
  - Every path in the temp dir is relative and stays inside it. `CARGO_TARGET_DIR` may point to a
    shared cache directory, which is outputs only; builds using it are serialised by a lock in
    it (D35).
- **Source gate** (`arc_host::source_gate`). It works on an allow-list, not a deny-list, and uses
  two passes; both must pass.
  1. **AST pass** (`syn` with `full` + `visit`; it is the standard Rust parser crate, and a regex
     cannot see the structure). It rejects:
     - any inner attribute (`#![…]`);
     - attributes outside the allow-list:
       - `derive` with only `Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default,
         Serialize, Deserialize`;
       - `allow`, `inline`, `must_use`;
       - `doc` with a string literal only.

       So `#[path]`, `#[link*]`, `#[no_mangle]`, `#[export_name]`, `#[unsafe(…)]` and
       `#[cfg_attr]` are all rejected.
     - `mod x;` (out-of-line modules);
     - `extern crate`, `extern` blocks, `extern "…" fn`;
     - `unsafe` blocks, fns, impls and traits;
     - `macro_rules!` and `macro` definitions;
     - `use` items that rename (`as`) anything to a macro-allow-listed name, or that import any
       name on the forbidden list below.
  2. **Token pass** over the whole file's `proc_macro2::TokenStream`, recursing into every group.
     This covers macro arguments and attribute arguments, which `syn` leaves unparsed.
     - Every `ident !` invocation must be on the macro allow-list: `format`, `vec`, `write`,
       `writeln`, `matches`, `assert`, `assert_eq`, `assert_ne`, `debug_assert`,
       `debug_assert_eq`, `debug_assert_ne`, `panic`, `unreachable`, `todo`, `json`
       (serde_json), `concat`, `stringify`.
     - A path-qualified invocation must be `std::`/`core::`/`alloc::`/`serde_json::` plus an
       allow-listed name.
     - Any identifier on the forbidden list fails the file, whatever its position:
       `include`, `include_str`, `include_bytes`, `env`, `option_env`, `concat_idents`,
       `file`, `module_path`, `line`, `column`, `asm`, `global_asm`, `HashMap`, `HashSet`,
       `RandomState`.
  - Errors are `SourceError { construct, line, column, reason }`, with every rejection collected
    and not just the first. `reason` is written for B to read: for example,
    "`HashMap`/`HashSet` need `wasi:random`, which the sandbox denies (D28): use
    `BTreeMap`/`BTreeSet`".
  - Limits: source ≤ 256 KiB and token nesting depth ≤ 128, checked before parsing. *As
    implemented:* also at most 1024 tokens may nest without a `;`, a `=>` or a `,` outside
    generics/closure parameters (`syn` recurses on `!!x`, `a = b = c`, `A<A<…>>` too).
  - *As implemented:* identifiers must be ASCII (confusables, NFC normalisation), and `//!` is
    rejected as the inner attribute `#![doc]` (`///` and `/** */` are accepted).
  - `SourceGate::default()` holds the lists above. They are data, not code, so M4 can extend the
    derive or macro lists only with lead and security sign-off (*as implemented:* read through
    accessors, extended only with `with_*` methods; forbidden names always win).
- New workspace deps: `syn` (`full`, `visit`, `parsing`; no `printing` unless needed),
  `proc-macro2`, and `tempfile` (already present). All must pass `cargo deny` unchanged.

## Acceptance criteria
- [ ] One test per rejected construct, each asserting `construct` and that no cargo process was
      spawned (an injectable `Builder` trait counts spawns):
      - `include_str!("../../.env")` and `include_bytes!`, `include!`;
      - `env!`, `option_env!`;
      - `#[path = "x.rs"] mod m;` and `mod m;`;
      - `#[doc = include_str!(…)]`, `format!("{}", include_str!("x"))` (nested in an allowed macro),
        `std::include_str!` (path-qualified);
      - `use std::include_str as format;` (alias smuggling);
      - `macro_rules!`, `extern crate`, `extern "C" {}`, `#[link]`, `unsafe {}`, `#![no_std]`,
        `#[no_mangle]`;
      - `HashMap::new()`, whose message must mention `BTreeMap` and `wasi:random`;
      - a source carrying a `build.rs` (impossible by construction: the API takes one string;
        the test shows that a `fn main` that writes files is just inert code in a cdylib and is
        never run).
- [ ] **Cargo isolation (hard criterion, manager 2026-11-20).** `build_function` uses a host-owned
      `CARGO_HOME` (vendored or pre-fetched registry, no user config) and a build directory with no
      user-writable ancestors and no reachable ancestor `.cargo/`. If that isn't possible, `--config` plus
      `CARGO_HOME` isolation must be proven. Tests:
      - plant `[env]` (`PATH` with `force`, `DYLD_INSERT_LIBRARIES`/`LD_PRELOAD`), `[source]` replacement
        (a directory source with checksums copied from the lockfile, which `--locked` does not catch),
        `paths` overrides, `build.build-dir`, a `links` override, and a host linker (both
        `[target.<host-triple>]` and `[target.'cfg(target_os = …)']`) in a parent
        directory's `.cargo/config.toml` and in the user's `CARGO_HOME/config.toml`, and show that none
        of them reaches the build (marker files never created, planted env var absent);
      - slice 01 found that `--config target.*.rustflags=[]` merges rather than overrides, so verify
        each override with a planted value.
- [ ] A raw string, string literal or comment containing the text `include_str!(` is **accepted**:
      the gate works on tokens, not text, so B's narration strings never cause false positives
      (manager).
- [ ] The token-pass tests include `#[doc = include_str!("…")]` and `#[doc = env!("…")]` (manager).
- [ ] Accepted fixtures: the slice 05 GSM8K functions, plus one using `serde` derive, `json!`,
      `BTreeMap` and `format!`.
- [ ] e2e test `build_function_rejected_never_reaches_cargo`: a rejected file produces
      `HostError::SourceRejected`, with no temp dir left behind and a spawn count of 0.
- [ ] test `build_function_builds_offline`: an accepted file builds and passes
      `CacheModule::compile` (slice 01 allow-list); slice 05 runs such builds end to end.
- [ ] The template's `Cargo.toml` and `Cargo.lock` are byte-identical before and after a build.
      Every file in the temp dir is either from the template or `src/generated.rs`.
- [ ] `reviewer-security` signs off explicitly in the PR and tries at least 5 bypasses of its own
      (unicode idents, raw idents `r#include_str`, nested groups, doc-comment sugar, `cfg_attr`).
- [ ] Doc comments cite D28, D30.

## Tests to add first
`arc-host::source_gate::tests::*`, one per construct above, plus
`arc-host::tests::build_function_*`.

## Out of scope
- B's prompt (M4). It must say: one file, `pub fn run`, use `BTreeMap`, only the listed macros.

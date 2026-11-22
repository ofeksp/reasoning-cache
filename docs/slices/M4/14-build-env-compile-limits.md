# Slice 14: build-environment and compile limits (M4)

**Branch:** `m4/14-build-env-compile-limits` **Depends on:** 13 (merged), 07b (merged; D52 c)
**Classification:** code; paper semantics or money: no; sandbox, generated code, network,
secrets, money or `unsafe`: yes (`build_function` compiles model-written source; `CacheModule`
compiles the resulting component; the toolchain check guards host-native code)
**Reviewers:** tests, rust, security, spec, codex (round 1)
**Size:** about 280 production lines, excluding tests and docs (estimate per group: A 20, B 15,
C 10, D 35, E 80, F 30, G 60, H 5 plus a test-only change). Under the ~400 split threshold, so
one slice; if the implementation passes ~420 production lines the implementer stops and reports,
and E and G move to a 14b. Crates: `arc-host` only, plus `guests/gsm8k/entry.rs` (H1). Slices 07a
(`arc-build`) and 06b (`arc-cli`) run in parallel: this slice must not edit `arc-build`,
`arc-cli`, `arc-llm` or `arc-core`.

## Goal
Close the build-environment and compile-limit findings of the cross-vendor Codex review of M3
(`docs/reviews/M3-triage.md` M7, M8, M9, M10, M11, nits m4 and m6; the matching items 7–11 of
`docs/reviews/M3-codex.md`), the control-character finding L4 of slice 06b's security review
(PR #98, round 3), and arc-host's part of D52 (c) (by-path accesses to the cache directory in
`build_component`). The triage entries are binding: each names the evidence (file:line) and the
fix. Decision **D55** (proposed) records the choices.

## Paper reference
n/a (the paper says nothing about how generated code is built or compiled; D5, D28, D29, D35,
D40 are this project's).

## Acceptance criteria

**A. Directory symlinks in the toolchain tree (M3-triage M7).**
- [ ] A1. The toolchain tree check never trusts an entry it has not checked: a directory symlink
  inside the sysroot either has every entry below its target checked like the rest of the tree,
  or makes the toolchain refused (implementer's choice, recorded in D55; the rustup toolchains
  on this machine contain no symlinks at all). In both cases the version probes (`rustc -vV`,
  `cargo -V`) are not run for a sysroot whose symlinked subtree holds a group- or
  world-writable file. A symlink cycle terminates (no unbounded recursion).
- [ ] A2. A file symlink keeps today's behaviour (checked at its target).

**B. Failed builds and the target size cap (M3-triage M9).**
- [ ] B1. With `target_per_source = false`, a build that fails (builder error or timeout) after
  writing more than `max_target_bytes` into the shared target leaves the target directory
  emptied (except its lock), as a successful oversize build does today. The builder's own error
  is what the caller gets (the size refusal must not mask it); D55 says whether the size is also
  reported.
- [ ] B2. With `target_per_source = true` behaviour is unchanged (the per-source directory is
  removed on every path).

**C. Exact per-source target names (M3-triage M10).**
- [ ] C1. Leftover cleanup in the target root removes only directories whose name is exactly
  `fn-` followed by 64 lowercase hex digits. Any other entry starting with `fn-` (a file, a
  symlink, `fn-stray`, `fn-<63 hex>`, `fn-<64 hex>x`, uppercase hex) is left untouched.
  The existing test that expects `fn-stray-file` to be deleted (`src/tests/per_source.rs`) is
  reversed.
- [ ] C2. A symlink named like a per-source directory is not followed or removed through.

**D. Bounded registry reads (M3-triage M8).**
- [ ] D1. Copying the template's `.crate` files and sparse-index entries from the registry
  source into the host-owned `CARGO_HOME` accepts only regular files: a FIFO at an expected path
  fails promptly with a `HostError::Registry` error (does not block, test with a FIFO), and so
  does a directory or a dangling or directory symlink. Whether a symlink to a regular file is
  followed is the implementer's choice, recorded in D55 (the source is the operator's own
  `$CARGO_HOME`).
- [ ] D2. Each file is refused over a size cap before it is read into memory (on the opened
  file's metadata, then a bounded read so a file growing during the read is still capped). The
  caps are named constants or config fields with the values and their reason in D55 (they must
  admit every `.crate` and index entry of the template's `Cargo.lock` with margin; state the
  largest one measured).

**E. Contract precheck before Cranelift (M3-triage M11).**
- [ ] E1. `CacheModule::compile` refuses a component whose imports or exports break the D28/D26
  contract **without** running wasmtime's native compilation: forbidden imports give
  `HostError::ForbiddenImport` (same first-in-sorted-order name rule as today) and an export set
  other than exactly one `run` function gives `HostError::BadExports`, from a check on the
  binary alone. The test proves "without compiling" observably (for example a test-only compile
  counter, or a component whose compilation is measurably expensive refused in a time far below
  its compile time) and is mutation-confirmed: moving the check after compilation fails it.
- [ ] E2. Every error kind and every accept/refuse outcome of `compile` stays as today for the
  existing tests (`run`'s full signature may still be checked after compilation; the precheck
  must not accept anything the post-compile checks would refuse, and the post-compile checks
  stay).
- [ ] E3. D55 records whether a compile deadline or memory cap for Cranelift compilation is
  needed now, with the reason and what bounds it otherwise (input size `max_component_bytes`,
  provenance: `build_function` output of gated source or digest-pinned stored components,
  D45), and the owner of any residual; the D29 row points at it.

**F. Control characters in compiler arguments and environment (06b security review L4).**
- [ ] F1. `build_function` refuses, before running cargo, any build in which a host path it
  places in a compiler argument or in the build environment (`--remap-path-prefix` inside
  `CARGO_ENCODED_RUSTFLAGS`, `CARGO_HOME`, `RUSTC`, `PATH`, the target and manifest paths, the
  linker config value) contains an ASCII control character (U+0000–U+001F, U+007F), including
  the U+001F argument separator of `CARGO_ENCODED_RUSTFLAGS`, or (for `PATH`) the `:` separator.
  The check runs on the exact strings passed to cargo, after the last canonicalisation, so a
  directory swapped after an earlier caller-side check cannot inject an argument. The refusal is
  a typed `HostError` naming which path (redacted like other build errors); test with a work
  directory and a target directory whose name contains U+001F, and one with `\n`.
- [ ] F2. D55 records the remaining time-of-check/time-of-use gap between a caller's path check
  (`arc-cli`'s `--store` check, D46 d) and the build: with F1 no argument can be injected; what
  a swapped ancestor can still do (redirect where files go, within this user's own directories)
  and why that is the existing D45/D46 leaf-only residual.

**G. Handle-based cache-directory writes (D52 c, arc-host part).**
- [ ] G1. `build_component` checks `cache_dir` (not a symlink, a directory owned by this user,
  not group/world writable) on an open directory handle and writes the component's temp file
  and its final rename relative to that same handle, so a `cache_dir` path swapped after the
  check cannot receive the component. The file is still `0600`, written via temp file + atomic
  rename, at `<cache_dir>/<sha256 of source>.wasm`; `BuiltComponent` is unchanged.
- [ ] G2. Every remaining by-path access to the work, target and cache directories in
  arc-host's build path is either made handle-based where cheap or listed in D55 with its bound
  (cargo itself needs paths). The arc-build accesses listed in D52 (c) are out of scope (07a owns
  `arc-build`); D55 says they stay as D52 (c) accepts them.

**H. Nits (M3-triage m4, m6).**
- [ ] H1. The GSM8K fixture's `number_json` (`guests/gsm8k/entry.rs`) returns a JSON integer only
  for an exactly integral value in the `i64`-safe range; `5e-10` stays a float. The GSM8K e2e
  (`arc-host` `e2e_gsm8k`, replayed) and arc-build's `e2e_build` still pass unchanged.
- [ ] H2. `reservation_fan_out_address_space_is_bounded` (`src/tests/reservation.rs`) no longer
  passes without measuring: on Linux it measures without `ps` (e.g. `/proc/self/status`), and
  where it cannot measure at all it fails, or skips only on a platform named in the test with
  the reason.

**I. Docs.**
- [ ] I1. D55 (proposed) in `docs/ARCHITECTURE.md`; D29, D35/D40 and D52 (c) point at it where
  their text changes (D52 c: arc-host's by-path writes are closed or bounded by D55).

## Bounds
- Wasmtime native compilation of an accepted component: not time- or memory-capped in-process
  (E3 records whether that is acceptable); bounded by `max_component_bytes` (16 MiB, tested by
  the existing `ComponentTooLarge` test) and by the component's provenance.
- Registry file reads: bounded by the D2 caps, tested by D2's tests.
- Toolchain tree walk: bounded by the sysroot's size and by cycle termination (A1 test).

## Validation rules for model output
n/a (no model output is parsed here; the generated component is checked as before, plus E1).

## Tests to add first
Binding tests are mutation-confirmed (the PR names the mutant or hand-made break each kills).
- `tests::toolchain`: a sysroot with a directory symlink to a tree holding a group-writable file
  is refused before any probe runs (A1); a symlink cycle terminates (A1); a file symlink to a
  trusted file is accepted (A2).
- `tests::function` / `tests::per_source`: shared-target failing builder over the cap empties the
  target and returns the builder's error (B1); per-source unchanged (B2); cleanup keeps
  `fn-stray-file`, `fn-<63 hex>`, `fn-<64 hex>x`, an uppercase-hex name, a symlink named
  `fn-<64 hex>` and its target (C1, C2), and removes a real `fn-<64 hex>` directory.
- Registry: FIFO (no hang; the test has a watchdog), directory, dangling symlink, oversize
  `.crate` and oversize index entry are each refused (D1, D2).
- `tests::module` (or `tests::invoke`): forbidden import and bad exports refused without
  compiling (E1); existing compile tests unchanged (E2).
- Control characters: U+001F and `\n` in the work and target directory names refused before
  cargo runs, error names the path (F1).
- Cache directory: the component lands in the checked directory even if the `cache_dir` path is
  re-pointed after the check (G1; via an injected builder that swaps the path during the build),
  file mode `0600` (G1).
- H1: a unit check of `number_json` is not possible from the host (guest crate); the e2e tests
  passing unchanged is the evidence. H2: the test's measuring path on Linux.

## Platform-specific tests
- A1 symlink tests, D1 FIFO test, G1 handle test and H2 (`/proc` on Linux): Linux and macOS,
  evidence: `scripts/gate-linux <head-sha> test` (CI is down).

## Out of scope
- arc-build's by-path accesses in D52 (c) (`arc-build`, owned by 07a); `arc-cli`'s `--store`
  `..` refinement (06b).
- An OS sandbox or container for builds, a compile watchdog process, `setsid` escape (the
  required M5 container slice, D40 residuals).
- Changing `max_component_bytes` or any other D29 default.

## Spec review
<to be filled after the reviewer-spec run>

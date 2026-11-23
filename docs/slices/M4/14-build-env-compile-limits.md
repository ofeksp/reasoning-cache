# Slice 14: build-environment and compile limits (M4)

**Branch:** `m4/14-build-env-compile-limits` **Depends on:** 13 (merged), 07b (merged; D52 c)
**Classification:** code; paper semantics or money: no; sandbox, generated code, network,
secrets, money or `unsafe`: yes (`build_function` compiles model-written source; `CacheModule`
compiles the resulting component; the toolchain check guards host-native code)
**Reviewers:** tests, rust, security, spec, codex (round 1)
**Size:** about 345 production lines, excluding tests and docs (estimate per group: A 25, B 20,
C 15, D 40, E 110, F 40, G 90, H 5 plus a test-only change; re-based after the spec review).
Under the ~400 split threshold, so one slice; if the implementation passes ~450 production lines
the implementer stops and reports,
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
  inside the sysroot makes the toolchain refused, except (implementer's choice, recorded in D55)
  one whose canonical target lies inside the canonical sysroot, whose subtree is then checked
  like the rest of the tree; a target outside the sysroot is always refused, so the walk stays
  bounded by the sysroot (the rustup toolchains on this machine contain no symlinks at all). In
  every case the version probes (`rustc -vV`,
  `cargo -V`) are not run for a sysroot whose symlinked subtree holds a group- or
  world-writable file. A symlink cycle terminates (no unbounded recursion).
- [ ] A2. ~~A file symlink keeps today's behaviour (checked at its target).~~ Amended after
  round 1 (Codex M3, security L1): every symlink in the sysroot tree is refused, D55 (a).

**B. Failed builds and the target size cap (M3-triage M9).**
- [ ] B1. With `target_per_source = false`, a build that fails (builder error or timeout) after
  writing more than `max_target_bytes` into the shared target leaves the target directory
  emptied (except its lock), as a successful oversize build does today. The builder's own error
  is what the caller gets (neither the size refusal nor an error inside the size check or the
  emptying masks it); D55 says whether the size is also reported. A failed build under the cap
  leaves the shared target as it is (warm for the next build).
- [ ] B2. With `target_per_source = true` behaviour is unchanged (the per-source directory is
  removed on every path).

**C. Exact per-source target names (M3-triage M10).**
- [ ] C1. Leftover cleanup in the target root removes only directories whose name is exactly
  `fn-` followed by 64 lowercase hex digits. Any other entry starting with `fn-` (a file, a
  symlink, `fn-stray`, `fn-<63 hex>`, `fn-<64 hex>x`, uppercase hex) is left untouched.
  The existing assertions in `src/tests/per_source.rs` (around line 169) that `fn-stray-file` is
  deleted and that a `fn-link` symlink is unlinked are reversed.
- [ ] C2. A symlink named like a per-source directory is not followed or removed through.
- [ ] C3. If this source's own `fn-<digest>` name is occupied by something that is not a
  private directory (a file or a symlink), the build fails with a typed error naming the path
  (as `private_dir` refuses it today), never removes it, and the error says what to remove;
  tested.

**D. Bounded registry reads (M3-triage M8).**
- [ ] D1. Copying the template's `.crate` files and sparse-index entries from the registry
  source into the host-owned `CARGO_HOME` accepts only regular files: a FIFO at an expected path
  fails promptly with a `HostError::Registry` error (does not block on open or read, test with
  a FIFO and a watchdog), and so
  does a directory or a dangling or directory symlink. Whether a symlink to a regular file is
  followed is the implementer's choice, recorded in D55 (the source is the operator's own
  `$CARGO_HOME`).
- [ ] D2. Each file is refused over a size cap before it is read into memory (on the opened
  file's metadata, then a bounded read so a file growing during the read is still capped). The
  caps are named constants or config fields with the values and their reason in D55 (they must
  admit every `.crate` and index entry of the template's `Cargo.lock` with margin; state the
  largest one measured).

**E. Contract precheck before Cranelift (M3-triage M11).**
- [ ] E0. Order and agreement with wasmtime: bytes that wasmtime would reject as invalid still
  give `HostError::InvalidComponent`, also when they would break the import/export contract too
  (as today, where `Component::from_binary` validates first); the precheck uses the same wasm
  feature set as the engine (`engine.rs`), so it never refuses a component the engine accepts
  and the post-compile checks would accept. Tests: an invalid component that also has a
  forbidden import gives `InvalidComponent`; every existing valid fixture still compiles.
- [ ] E1. `CacheModule::compile` refuses a component whose imports or exports break the D28/D26
  contract **without** running wasmtime's native compilation: forbidden imports give
  `HostError::ForbiddenImport` (same first-in-sorted-order name rule as today) and an export set
  other than exactly one `run` function gives `HostError::BadExports`, from a check on the
  binary alone. The test proves "without compiling" observably (for example a test-only compile
  counter scoped to the engine or test, not a process-global static that parallel tests share,
  or a component whose compilation is measurably expensive refused in a time far below its
  compile time) and is mutation-confirmed: moving the check after compilation fails it.
- [ ] E2. Every error kind and every accept/refuse outcome of `compile` stays as today for the
  existing tests (`run`'s full signature may still be checked after compilation; the precheck
  must not accept anything the post-compile checks would refuse, and the post-compile checks
  stay).
- [ ] E3. D55 records whether a compile deadline or memory cap for Cranelift compilation is
  needed now, with the reason and what bounds it otherwise (input size `max_component_bytes`,
  provenance: `build_function` output of gated source or digest-pinned stored components,
  D45), and the owner of any residual (the required M5 container slice); the D29 row points at
  it. "Bounded by size" is not a time bound: D55 states the measured compile time (and, where
  measurable, peak RSS growth) of the GSM8K entry component and of a valid component near
  `max_component_bytes`, with the machine and load.

- [ ] E4. (Manager, 2026-11-23, option (b) after round 1.) Generated components have their own
  size default of 4 MiB, configurable, enforced in arc-host before anything is compiled (e.g.
  `FunctionBuildConfig::max_wasm_bytes` default 4 MiB, checked before the `.wasm` is read), so
  no arc-build edit is needed. `HostConfig::max_component_bytes` (stored components, guest
  fixtures) stays 16 MiB unless a fixture shows it can drop. A per-function body cap (default
  1 MiB, configurable) in the precheck refuses a component before Cranelift. D29 and D55 state
  the measured numbers (16 MiB worst case: 122 s, +17 GiB; GSM8K entry: 123 KiB, 0.10 s) and that
  the child-process compile deadline is a residual of the M5 container slice. Tests: a built
  `.wasm` over 4 MiB is refused before compilation; a component with one body over the cap is
  refused without compiling (counter).

**F. Control characters in compiler arguments and environment (06b security review L4).**
- [ ] F1. `build_function` refuses, before cargo is spawned, any build in which a host path it
  places in a compiler argument or in the build environment (`--remap-path-prefix` inside
  `CARGO_ENCODED_RUSTFLAGS`, `CARGO_HOME`, `RUSTC`, `PATH`, the target and manifest paths, the
  linker config value) contains an ASCII control character (U+0000–U+001F, U+007F), including
  the U+001F argument separator of `CARGO_ENCODED_RUSTFLAGS`, or (for `PATH`) the `:` separator.
  The check runs on the exact strings passed to cargo, after the last canonicalisation
  (`CargoBuilder::build` canonicalises again in `prepare`), so a directory swapped after an
  earlier caller-side check cannot inject an argument. The refusal is a typed `HostError`
  naming which path (redacted like other build errors); test with a work directory and a target
  directory whose name contains U+001F, and one with `\n`, observing that cargo was not spawned
  (e.g. a fake `cargo` in an explicit test toolchain that records being run). `build_guest`
  (trusted guests, shares `cargo_command`) is covered too or listed out of scope in D55. The new
  error reaches arc-build as a host fault through its existing catch-all, with no arc-build
  edit (check `host_feedback` in `crates/arc-build/src/implement.rs`).
- [ ] F2. D55 records the remaining time-of-check/time-of-use gap between a caller's path check
  (`arc-cli`'s `--store` check, D46 d) and the build: with F1 no argument can be injected; what
  a swapped ancestor can still do (redirect where files go, within this user's own directories)
  and why that is the existing D45/D46 leaf-only residual.

**G. Handle-based cache-directory writes (D52 c, arc-host part).**
- [ ] G1. `build_component` checks `cache_dir` (not a symlink, a directory owned by this user,
  not group/world writable) on an open directory handle and writes the component's temp file
  and its final rename relative to that same handle, so a `cache_dir` path swapped after the
  check cannot receive the component. The file is still `0600`, written via temp file + atomic
  rename, at `<cache_dir>/<sha256 of source>.wasm`; a temp file left by a failed write is
  removed. `BuiltComponent` is unchanged; its `path` stays `cache_dir.join(<name>)` as passed
  (under a swap it names the new directory, and arc-build pins the component by digest, D45;
  D55 says so). Any extra `rustix` features go through root `[workspace.dependencies]` (shared
  with 07a and 06b; additive only).
- [ ] G2. D55 lists every remaining by-path access to the work, target and cache directories in
  `function_build.rs` (after this slice) with its bound (cargo itself needs paths); the
  reviewers check the list against the code. The arc-build accesses listed in D52 (c) are out of scope (07a owns
  `arc-build`); D55 says they stay as D52 (c) accepts them.

**H. Nits (M3-triage m4, m6).**
- [ ] H1. The GSM8K fixture's `number_json` (`guests/gsm8k/entry.rs`) returns a JSON integer only
  for an exactly integral value with `|x| < 2^53` (exact in a JSON double); a value within 1e-9
  of an integer but not integral stays a float. Evidence: a new `e2e_gsm8k` case whose result
  is within 1e-9 of an integer (e.g. morning 1, fraction 5e-10) gets a float back (fails with
  today's fixture); the existing `e2e_gsm8k` cases and arc-build's `e2e_build` still pass
  unchanged.
- [ ] H2. `reservation_fan_out_address_space_is_bounded` (`src/tests/reservation.rs`) no longer
  passes without measuring: on Linux it measures without `ps` (e.g. `/proc/self/status`), and
  where it cannot measure at all it fails, or skips only on a platform named in the test with
  the reason.

**J. Pre-existing `cargo-home` (Codex M3 on PR #98, via the 06b handoff; added by the manager).**
- [ ] J1. `build_function` deletes and recreates `<work_dir>/cargo-home` only if the host created
  it (an ownership marker the host writes when creating it, or an equivalent the implementer
  picks and records in D55). A pre-existing `cargo-home` without that marker (e.g. `--store .`
  in a project that has its own `.build/cargo-home`) is never deleted or modified: the build
  fails with a typed error naming the path and saying what to do. A host-created one is still
  recreated from scratch on every build (D35 (2) unchanged). Tests: an unmarked `cargo-home`
  with a file in it survives a build attempt and gives the typed error; a marked one is
  recreated; the marker cannot be a symlink planted to redirect the deletion.
- [ ] J3. (Manager, 2026-11-23.) The managed cargo home lives at a work-directory path no
  pre-marker arc-host used (e.g. a versioned name such as `cargo-home-v2`), so existing
  checkouts and stores, whose old `cargo-home` has no marker, build without any manual step; the
  old `cargo-home` is left untouched. A marker-less directory at the new path is foreign
  (`ForeignCargoHome`). Test: a work directory holding an old unmarked `cargo-home` builds, and
  that directory is unchanged afterwards.
- [ ] J2. D55 lists any other directory under the work or target directory that the host
  empties or deletes recursively (e.g. the shared target emptied over its cap) and whether it
  needs the same protection.

**I. Docs.**
- [ ] I1. D55 (proposed) in `docs/ARCHITECTURE.md`; D29, D35/D40 and D52 (c) point at it where
  their text changes (D52 c: arc-host's by-path writes are closed or bounded by D55).

## Bounds
- Wasmtime native compilation of an accepted component: not time- or memory-capped in-process
  (E3 records whether that is acceptable); bounded by `max_component_bytes` (16 MiB, tested by
  the existing `ComponentTooLarge` test) and by the component's provenance.
- Registry file reads: bounded by the D2 caps, tested by D2's tests.
- Toolchain tree walk: bounded by the sysroot's size (no descent outside it) and by cycle
  termination (A1 tests).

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
- H1: the near-integer `e2e_gsm8k` case. H2: the test's measuring path on Linux.
- C3: occupied `fn-<digest>` (file, symlink) refused with a typed error, not removed.
- E0: invalid component with a forbidden import gives `InvalidComponent`.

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
One `reviewer-spec` run (2026-11-22): 0 blockers, 1 major, 7 minors (no PR existed yet; report
returned to the lead). All taken: E0 added (validation order, engine feature set; engine-scoped
compile counter); A1 restricts descent to the sysroot so the walk stays bounded; B1 states the
under-cap case and that size-check errors never mask the builder's; C1 also reverses the
`fn-link` assertion, C3 added (occupied own name); F1 names the check site (after `prepare`),
observes "not spawned", covers `build_guest` or scopes it out, and confirms arc-build needs no
edit; G1 states `BuiltComponent.path` under a swap and temp-file cleanup, G2 is an explicit list;
E3 requires measured compile times and names the M5 owner; H1 gets a test that fails today and
the `2^53` bound; size re-based to ~345 (stop at ~450).

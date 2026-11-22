# Slice 05: cache store and loader (M4)

**Branch:** `m4/05-cache-store` **Depends on:** 04 (main at ba7e3bb)
**Classification:** code; paper semantics or money: yes (§2.2.1 registration and §2.2.2 lookup:
what a persisted cache contains and how it is re-registered; no paid calls); sandbox, generated
code, network, secrets, money or `unsafe`: yes (the loader feeds stored, model-written code into
the sandbox; M3-end entry condition 1)
**Reviewers:** tests, rust, security, spec (generated code: full round 2)
**Size:** about 400 production lines, excluding tests and docs: arc-host residual about 60, the
store and loader about 340. If it runs past ~500, stop and tell the lead (the arc-host residual,
criteria H1–H3, can split off as 05a).

## Goal
Persist a built cache (its `FunctionLibrary` and `EntryPoints`) to a directory and load it back,
so that loading accepts only components that `build_function` produced and the manifest pins by
digest (**M3-end entry condition 1**), and every loaded source has passed the source gate and the
narration check again. Close slice 08's residual (2): an owner/mode check on `cache_dir` and a
built `.wasm` that is digested from the bytes read under the build's lock and never re-read.

## Paper reference
§2.2.1 (registration): accepted functions are registered in the cache's vector-indexed function
registry, and the root's template `q(•1…•n)` and original input `q(o)` are registered as entry
points with the parameter descriptions stored alongside. §2.2.2 (IS1/IS2): an incoming problem is
embedded and matched against the entry points; the stored parameter descriptions parameterise T.
The paper keeps the cache in memory (Python) and says nothing about persistence, file formats or
integrity: those are decision **D45** (proposed; the implementer adds the row to
`docs/ARCHITECTURE.md`, citing §2.2.1, §2.2.2, D13, D35, D40, D41 e, D44 h, and updates the
"Concepts → crates" rows for registries and entry points).

## Design constraints (D45, proposed)
- **(a) Layout.** The store directory is the build's `cache_dir`: components stay where
  `build_function` writes them (`<dir>/<sha256 of source>.wasm`, D35) and the manifest is one
  file in the same directory (the implementer names it, e.g. `manifest.json`). No other layout.
- **(b) Format.** Strict JSON (serde, unknown fields refused), with a format tag and an integer
  `version` (start at 1; any other version is refused with a typed error naming both versions).
  Deterministic output (sorted by description / key) so equal caches serialise byte-identically.
  Per function: description, source, planned inputs and outputs, component **file name** (never a
  path), component digest (lower-case hex SHA-256 of the component bytes, as the build returned
  it). Per entry record: root description, template, parameter specs in slot order, component
  file name and digest (equal to the root function's), and its two keys (template and raw query).
  Record the exact schema in D45.
- **(c) Trust decision (record in D45 with the alternatives).** Proposed: the store directory is
  owner-only (as D35's work directory) and its owner is trusted as the build user; the manifest
  is not signed. At load, every function's **source is re-checked** with the caller's
  `SourceGate` and the static narration check (both cheap and static, so the 03b invariant
  "every accepted source passed the narration check" holds for a loaded library independently of
  how the manifest was written), the component file name must be `sha256(source).wasm` (the only
  name `build_function` produces), and the component bytes must match the pinned digest **before**
  they are compiled. Everything loaded is still compiled with the host's import checks (D28) and
  runs in the sandbox (D5). Alternatives to list in D45: (B) rebuild every source on load and
  compare digests (needs reproducible builds and the toolchain at load, about 8 s cold per
  function, D40); (C) a MAC over the manifest with a key outside the store. Say why A suffices for
  M4 and which later milestone would revisit it (serving caches built by another user).
  **Amended in review (PR #86, round 1, lead's decision):** the security review showed that A
  does not meet M3-end entry condition 1 (owner/mode shows who wrote or copied a store, not who
  built it; a swapped component with a re-pinned digest loaded). The manifest is now signed with
  HMAC-SHA256 under a per-user key outside the store (alternative C), verified before parsing;
  only stores this user's `save` signed load. B stays the option for caches built by another
  user. The slice grew to about 768 production lines (lead-approved; the split was rejected
  because neither half fit the budget). D45 records the details.
- **(d) Re-registration.** Loading builds a fresh `FunctionLibrary` and `EntryPoints` with the
  caller's embedder (re-embedding every description and key) and thresholds; descriptions that
  shared one module (D41 c reuse aliases, D13 many → one) share one compiled module again. Loaded
  entry points are registered without a `ValidatedRoot` only through a crate-private path the
  loader uses; the public `EntryPoints::register` stays validated-only (D44 a, `compile_fail`
  doctest unchanged).
- **(e) arc-host residual (slice 08 follow-up 2).** `build_function` checks `cache_dir` like the
  work directory (created 0700 if missing; refused if a symlink, not a directory, not owned by the
  effective user, or group/world writable) before writing anything. The component is digested
  from the bytes read under the target lock, written 0600 by temp file + rename, and the build
  returns the path **and** the digest (and the bytes, so `arc-build` compiles exactly the bytes
  that were digested instead of re-reading the file). `build_function`'s existing signature may
  stay as a wrapper; `arc-build` uses the variant that returns the digest.

## Acceptance criteria
Store (save):
- [ ] S1. Saving a library and entry points produced by the builder writes a manifest that lists
  every library description with its source, I/O, component file name and digest, and every
  entry record with both of its keys; saving twice gives byte-identical files.
- [ ] S2. The manifest and any directory the store creates are 0600 / 0700 regardless of umask
  (tested under umask 002/022 semantics: a test sets a permissive umask or checks the mode bits
  exactly); the manifest is replaced atomically (a reader never sees a partial file).
- [ ] S3. Save refuses (typed error, nothing written) a library component that is not a direct
  child of the store directory named `sha256(source).wasm`, or whose bytes on disk do not match
  the module's digest, and an entry record whose root, component or digest differs from the
  library's entry for that root.

Load:
- [ ] L1. Round trip: a saved cache loads into a library and entry points that resolve the same
  descriptions and keys (exact and by similarity with the same embedder) to modules with the same
  digests and to equal entry records (component paths pointing into the store directory); a
  loaded root dispatches and produces the same outputs as before saving.
- [ ] L2. Load refuses the directory (typed error, nothing compiled) if it is a symlink, not owned
  by the effective user, or group/world writable.
- [ ] L3. Load refuses a component whose manifest name is not exactly `<64 lower-case hex>.wasm`
  (path separators, `..`, absolute paths, other extensions), whose name is not
  `sha256(source).wasm`, that is a symlink (even one pointing to a valid component inside the
  directory) or not a regular file, that exceeds the host's `max_component_bytes`, or whose bytes
  do not match the pinned digest. In each case nothing from that file is compiled or
  instantiated (a test proves compile is not reached, e.g. a digest-mismatched file that would
  otherwise compile, and a mismatched file that is not valid wasm gets the digest error, not a
  compile error). The file is opened once and checked and read through the same handle (no
  check-then-open race).
- [ ] L4. Only files the manifest lists are ever read: a stray `.wasm` or file in the directory is
  never loaded or registered.
- [ ] L5. Every loaded source passes the caller's `SourceGate` and the narration check; a manifest
  whose source fails either is refused with a typed error naming the description (re-establishes
  the 03b invariant).
- [ ] L6. The manifest is size-capped before parsing (a configurable or documented cap, test at
  the cap and one byte over); malformed JSON, unknown fields, a wrong format tag or version,
  duplicate descriptions or keys, an entry record whose root is not a listed function or whose
  component/digest differ from that function's, and a component listed under two different
  digests are each refused with a typed error.
- [ ] L7. Load is all or nothing: any refusal returns an error and no partial library or entry
  points.

arc-host residual:
- [ ] H1. `build_function` refuses a `cache_dir` that is a symlink, not a directory, not owned by
  the effective user, or group/world writable, before any build step writes to it; a missing
  `cache_dir` is created 0700 regardless of umask.
- [ ] H2. The built component file is 0600 regardless of umask, and the digest the build returns
  is the SHA-256 of exactly the bytes it wrote (a test replaces the file after the build returns
  and shows the returned digest and bytes are the built ones, and that `arc-build` compiles the
  returned bytes, not the file).
- [ ] H3. `arc-build` records the build-returned digest for each accepted function and entry
  record; existing arc-build and arc-host tests still pass.

Docs:
- [ ] D1. D45 row in `docs/ARCHITECTURE.md` (proposed), with the format, the trust decision and its
  alternatives, and the residuals left for 06/07; doc comments cite §2.2.1 / §2.2.2.

## Bounds
- Manifest bytes: bounded by the manifest cap (L6), tested at the cap and one byte over.
- Component bytes read at load and at save: bounded by the host's `max_component_bytes` (D29),
  checked on the open handle before reading, tested.
- Number of functions and entry records: bounded by the manifest cap (each record has a minimum
  size); state the implied bound in D45. No separate count cap unless the implementer finds one
  cheaper; 07 owns pipeline-wide caps.
- Embedding work at load: one embedding per description and per key, bounded by the above.

## Tests to add first
Mutation-confirmed (the PR shows each fails when its code is broken):
- `arc-build store::tests::round_trip_resolves_and_dispatches` (S1, L1)
- `arc-build store::tests::save_is_deterministic` (S1)
- `arc-build store::tests::files_are_private_under_permissive_umask` (S2, H1, H2 modes)
- `arc-build store::tests::save_refuses_foreign_or_mismatched_component` (S3)
- `arc-build store::tests::save_refuses_entry_record_mismatch` (S3)
- `arc-build store::tests::load_refuses_unsafe_dir` (L2: symlinked dir, group-writable dir)
- `arc-build store::tests::load_refuses_bad_component_names` (L3: `../x.wasm`, `/abs.wasm`,
  `a/b.wasm`, upper-case hex, wrong extension, name ≠ sha256(source))
- `arc-build store::tests::load_refuses_symlinked_component` (L3: symlink to a valid component
  inside the dir and to one outside)
- `arc-build store::tests::digest_mismatch_is_refused_before_compile` (L3)
- `arc-build store::tests::oversized_component_is_refused` (L3)
- `arc-build store::tests::stray_files_are_not_loaded` (L4)
- `arc-build store::tests::load_rechecks_gate_and_narration` (L5: a manifest whose source has no
  narration, one whose source the gate rejects, both with a matching name and digest)
- `arc-build store::tests::manifest_cap_and_schema_refusals` (L6)
- `arc-build store::tests::load_is_all_or_nothing` (L7)
- `arc-build store::tests::reuse_aliases_share_one_module` (D41 c aliases after a round trip)
- `arc-host` function-build tests: `cache_dir_owner_mode_checked` (H1),
  `returned_digest_is_of_written_bytes` (H2), component mode 0600 (H2)
- an `arc-build` implement test that the compiled module's digest equals the build-returned one
  even when the file is replaced after the build (H2/H3, fake `build_fn`).

Test temp dirs are 0700 (`phases::tests::private_tempdir()` or the arc-host equivalent), so the
tests pass under umask 002. Tests that need real components may use the existing guest fixtures
or fakes; no new real cargo builds unless one already exists for the same purpose.

## Platform-specific tests
Owner/mode, symlink and umask behaviour is Unix-specific and differs in temp-dir paths between
macOS (`/var` → `/private/var`) and Linux:
- all `store::tests` and the arc-host H1/H2 tests: macOS (local `gate-pr`) and Linux, evidence
  `scripts/gate-linux <head-sha> test` (umask 022) on the approval head.

## Out of scope
- The `build_cache` driver and the `arc build` CLI (06); where a build's store directory lives.
- Pipeline-wide caps (07), the environment-vs-source build error split (07).
- Signing the manifest or rebuilding on load (listed as D45 alternatives only).
- Merging per-sample caches into a master cache (§3.4, M6); concurrent writers to one store
  (06 decides whether a driver lock is needed; note it as a residual).

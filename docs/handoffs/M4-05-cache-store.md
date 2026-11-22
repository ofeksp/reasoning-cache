# Handoff: M4 / 05 cache store and loader (2026-11-22)

**From:** M4 lead (subagent, slice 05) **To:** next lead (via manager)

## Done
- 05: PR #86, merges with this handoff. Spec `docs/slices/M4/05-cache-store.md` (with
  "Amended in review"). Decision **D45** (proposed, M4/05). Closes **M3-end entry condition 1**
  and slice 08's residual (2).

## Design (short; full text D45)
- `arc_build::CacheStore::new(dir, StoreKey)`: `save(&FunctionLibrary, &EntryPoints)` and
  `load(&LoadEnv) -> LoadedCache { library, entry_points }` (`crates/arc-build/src/store.rs`).
  The store directory is the build's `cache_dir`: components stay at
  `<dir>/<sha256 of source>.wasm`; the manifest is `<dir>/manifest.json` (format
  `arc-cache-manifest`, version 1, strict JSON, deterministic), 0600, atomic replace.
- **Signed manifest (D45 c, alternative C):** first line is an HMAC-SHA256 over the JSON bytes
  with a per-user 32-byte key at `<state dir>/reasoning-cache/store.key` (`StoreKey::user()`,
  next to the D18 ledger; `store/key.rs`). Verified in constant time before any parsing, so a
  copied, untarred or hand-edited store is refused. `StoreKey::at(path)` is public only behind
  arc-build's `test-support` feature. Losing the key means rebuilding caches.
- Load checks, all or nothing, before anything is compiled: owner-only directory (no symlink,
  incl. `dir/`), manifest cap (16 MiB default), schema, component names exactly
  `sha256(source).wasm`, each file opened once with `O_NOFOLLOW`, regular, size-capped on the
  handle, digest-pinned; every source re-checked by the caller's `SourceGate` and the narration
  check (03b invariant); entry records re-validated (template slots vs parameters, caps) and
  pinned to their root's component and digest. Then compile (D28), re-embed with the caller's
  embedder, aliases share one module. Only listed files are read.
- arc-host: `build_function` checks `cache_dir` like the work dir (0700, owner, no symlink);
  new `build_component` returns `BuiltComponent { path, digest, bytes }`, the `.wasm` read with
  `O_NOFOLLOW` under the target lock and written 0600; arc-build compiles those bytes (no
  re-read) and records the digest in `LibraryEntry::digest`.

## Review
- Round 1: majors from security (nothing tied component bytes to source: swapped component +
  re-pinned digest loaded; lead chose to sign the manifest), tests (symlinked dir accepted via a
  trailing `/`; save-time module-digest check untested). Minors from all four (LoadEnv takes the
  `Executor`, typed problem enums, entry re-validation at load, D45 bounds). All fixed.
- Round 2 (all four): tests found a cold-cache flake in the store test fixture (guest builds are
  not reproducible; the shared component was overwritten by parallel processes), fixed
  test-only; minors (test-support key constructor, key-readable residual, extra tests) fixed in
  one lead-checked push. Security sign-off: yes.
- Size: about 768 production code lines against ~400 (lead-approved). A 05a/05b split was
  rejected because the store alone was ~520; signing added ~200.

## Next
1. **06** (`build_cache` driver, `arc build`, `e2e_build`): build with `cache_dir` = store dir,
   then `CacheStore::save`; use `StoreKey::at` (feature `test-support`) in tests so no real
   `store.key` is written. Decide whether a driver lock is needed for concurrent writers to one
   store (D45 residual) and where a build's store directory lives.
2. **07**: pipeline-wide caps; the environment-vs-source build error split (08 follow-up 1).
3. **M5 container slice**: the build environment must not see the key's state directory (a
   build-time escape could forge a signed store, D45 i).
4. Residuals in D45 (i): save's temp-file/persist goes by path (owner-only dir), an older manifest
   signed by the same user can be restored over a newer one, the key isn't zeroised; serving
   caches built by another user needs alternative B (rebuild on load).

## Gotchas
- Guest builds are not byte-reproducible across cold builds: never compare digests of two
  separate builds of the same source in tests.
- macOS reports a symlinked directory opened with `O_DIRECTORY|O_NOFOLLOW` as "not a directory";
  the loader `lstat`s first for a precise error.
- Waiting on a `SendMessage`-resumed implementer: poll the branch head *and* its task output for
  `end_turn`; it pushes before its last gate run finishes.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-build store::
```

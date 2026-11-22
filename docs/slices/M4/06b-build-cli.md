# Slice 06b: `arc build` CLI (M4)

**Branch:** `m4/06b-build-cli` **Depends on:** 06a (merged, PR #87)
**Classification:** code; paper semantics or money: yes (the CLI can construct the paid client and
run a build); sandbox, generated code, network, secrets, money or `unsafe`: yes (money, and it
prints model-written text)
**Reviewers:** tests, rust, security, spec, codex (round 1; money: full round 2 of the types that ran)
**Size:** about 780 production lines in `arc-cli` after review round 1 (non-blank lines including
doc comments, tests excluded; the estimate was 250): argument parsing, bounded file reads, the
environment snapshot, client and environment setup, the toolchain and store-path checks, signal
handling, ending the client, output. No change to any other crate.

## Goal
`arc build` runs 06a's `arc_build::build_cache` from the command line, on the free replay client
or, only through the existing live gating, on the paid client, and prints the outcome or the
failure with every untrusted string escaped.

## Paper reference
§2.2.1 (the construction pipeline, via 06a; the paper gives no CLI, store location or client
gating). The CLI's choices are recorded as **D53** (proposed), a new row, so slice 07's edits to
D46 do not collide with it.

## Design constraints (D53)
- **(a) Inputs.** `arc build --query F --transcript F --golden F [--store DIR] [--replay DIR]
  [--primitives]`. Each input path must name a regular file (after following symlinks: a symlink
  to a regular file is accepted, a FIFO, device, directory or socket is not), is read with at most
  its builder cap + 1 bytes (`BuilderConfig::default()`'s `max_query_bytes`,
  `max_transcript_bytes`, `max_text_bytes` for the golden label), and must be UTF-8. More than the
  cap is an error naming the file and the cap; no file is ever read beyond cap + 1 bytes (a
  device, a FIFO or a growing file cannot make the CLI read more). Text is passed to the driver as
  read (no trimming), so the driver's own checks (empty, caps) still apply. Opening an input
  never blocks: a FIFO without a writer is refused, not waited on. The type check is on the
  opened file, not a second lookup of the path. `--replay DIR` must name an existing directory.
  Argument values (paths) are taken as OS strings: a non-UTF-8 argument is an error, never a panic.
- **Order.** Parse arguments, check the environment, read the input files, check the store path,
  build the client (the live gate refuses here), check the guest toolchain, then
  `StoreKey::user()`, then `build_cache`. So argument, input-file, environment, store-path,
  client and toolchain errors leave no store directory and no key file behind; the driver's own
  refusals (blank text, an existing or locked store) run after `StoreKey::user()`, so the
  per-user key may then exist (created once per user, it holds nothing of the build). See D53
  for the round-1 additions (flag-like values, non-UTF-8 environment, store-path control
  characters, toolchain pre-check, ending the client, signals, closed pipes).
- **Signals** (review round 2). The first SIGINT/SIGTERM prints a stopping line at once, drops
  the build future and waits for the cleanup, then reports whether the cache had been saved;
  a second one exits immediately. Both exit 130. The immediate exit skips the remaining cleanup
  and may leave the store's lock file and swept components, as `kill` would.
- **(b) Client.** Without `--replay`, one client, `LlmClient::live_from_env` over the process
  environment, serves B, J and T: nothing is sent without `ARC_LIVE=1`, a key and
  `ARC_BUDGET_USD` (M2 guard, D48), and the build's D43 cap (`BuilderConfig::default()`,
  $10) applies on top through `build_cache`. With `--replay DIR` it is `LlmClient::replay` with
  `RoleConfigs::resolve` over the environment: free, and a missing fixture is an error, never a
  live fallback (`--replay` never reads `ARC_LIVE`). There is no other client path, no flag that
  raises or removes either cap, and no call outside `build_cache`. On the live path
  `ARC_RECORD=1` with `ARC_FIXTURES_DIR` records fixtures as `live_from_env` already allows
  (accepted; live runs are out of M4's scope).
- **(c) Primitives.** Off by default (`BuildEnv::primitives = None`: every primitive
  `unsupported`). `--primitives` passes the same client (with `LlmPrimitivesConfig::default()`)
  to 06a's primitives slot, so a dispatched function's model calls are metered by the build cap
  (D46 f) and, on the paid client, the guard. The command runs on a multi-thread tokio runtime
  (06a refuses a current-thread one when primitives are on).
- **(d) Store.** `--store DIR` or the default `<state dir>/reasoning-cache/caches/<first 16 lower
  hex of sha256(query bytes)>`, where `<state dir>` is the base `StoreKey::user` and the D18
  ledger use (`dirs::state_dir()`, else `dirs::data_dir()`); no environment override of our own.
  The manifest key is `StoreKey::user()`. Candidate components build under the store directory
  (`FunctionBuildConfig::new(store_dir)`, D45 a). A refused store (`ManifestExists`, `Locked`,
  `StoreDir`) is reported with how to proceed (pass another `--store`, or remove the directory;
  for `Locked`, wait for the other build). The default depends only on the query, so a second
  build of the same query with another transcript is refused as `ManifestExists` until the user
  passes `--store` or removes the first store.
- **(e) Embedder.** `FakeEmbedder` until M5 (D33). `arc build --help` and a notice printed before
  the build say that B's reuse search (D41 b) then ranks by noise and that the loader re-embeds
  (D45 d).
- **(f) Output.** On success (exit 0), stdout: the store directory, both entry keys, each
  accepted function's description (as `BuildOutcome` carries them; 06a exposes no ids), attempts, and spent (USD at the bundled prices). On failure
  (non-zero exit), stderr: the `BuildFailure` (error, attempts, spent). Every untrusted string or
  path printed (input paths, store path, keys, descriptions, failure text, I/O error text, and argument
  text echoed in usage errors) is
  passed through `arc_build::display_safe`, or printed through 06a's `Display` impls, which
  already do. Failures are printed with `Display`, never `{:?}` of a `BuildError`/`anyhow` chain
  (D46 g).

## Acceptance criteria
- [ ] C1 On the replay client with fixtures the test provides, `arc build` exits 0 and prints the
  store directory, both entry keys, each accepted function's description, attempts and spent; the store it
  names loads with `CacheStore::load` (same key).
- [ ] C2 Without `--replay` and without `ARC_LIVE=1` (the test removes `ARC_LIVE` from the child's
  environment; tests never set it), the command exits non-zero with an error that says live runs
  need `ARC_LIVE=1`, `ANTHROPIC_API_KEY` and `ARC_BUDGET_USD` or `--replay`, sends nothing and
  creates no store directory and no store key file.
- [ ] C3 A missing, non-regular (directory, FIFO without a writer: refused without hanging),
  oversized (cap + 1 bytes) or non-UTF-8 input file, a `--replay` path that is not a directory,
  an unknown flag, a missing required flag and an unknown subcommand each exit non-zero with a
  message naming the problem, before any client is built and with no store directory or key file
  created. A file exactly at its cap is accepted by the reader.
- [ ] C4 With `--replay DIR` and a needed fixture missing, the command exits non-zero with the
  replay miss reported; the paid client is never constructed on the replay path, so there is no
  live fallback.
- [ ] C5 An existing store (`manifest.json` present) is refused with a message naming the store
  and the way to proceed; its manifest and components are byte-identical afterwards and no
  component is added (the driver's lock file may appear, D46 d).
- [ ] C6 The default store directory is `<state dir>/reasoning-cache/caches/<16 hex>` and depends
  only on the query bytes (same query, same directory; different query, different directory).
- [ ] C7 `arc` with no subcommand still prints the role table (`e2e_cli` unchanged and passing).
- [ ] C8 `--primitives` reaches the build: with it, a function whose code calls a primitive gets
  the scripted reply through the build's client (its fixture or fake reply is consumed and the
  build succeeds); without it, the same primitive call returns `unsupported`. Shown on the replay
  or fake client.
- [ ] E1 Control (C0, DEL, C1) and format (Cf, U+2028/9) characters in printed keys,
  descriptions, failure text and paths are escaped and long values cut (06a's `display_safe`);
  shown through the binary with a control/format character in a printed path (e.g. `--store`
  or an input path), and for model-written text by printing a crafted `BuildFailure` (e.g.
  `RootFailed` text) through the CLI's failure printer (D37 validation keeps such characters out
  of accepted descriptions, so a replayed build cannot reach them).

## Bounds
- Input files: read at most cap + 1 bytes each (a, C3).
- Money: the M2 guard and the D43 per-build cap via `build_cache`; no CLI path around them (b).

## Validation rules for model output
n/a beyond 06a: the CLI only displays it, escaped (f, E1).

## Tests to add first
Binding tests are mutation-confirmed (`scripts/mutants`). Binary-level tests live in a test
binary named `e2e*` (e.g. `crates/arc-cli/tests/e2e_build_cli.rs`), so they run in `gate full`.
Every test that runs the binary sets `HOME`, `XDG_STATE_HOME` and `XDG_DATA_HOME` to a `0700`
temp dir (so `StoreKey::user`, the default store and the ledger never touch the user's real
state dir; on macOS `HOME` alone decides it, via `dirs::data_dir`), keeps `CARGO_HOME` and
`RUSTUP_HOME` pointing at the real ones (guest builds copy the registry and resolve the pinned
toolchain from them, `crates/arc-host/src/toolchain.rs`), and removes `ARC_LIVE`, `ANTHROPIC_API_KEY` and `ARC_BUDGET_USD` from the child's environment.
- Testing the command logic in-process needs a library target in `arc-cli` (e.g. `src/lib.rs`
  with a `run` entry point that takes the arguments, the environment lookup and, for tests, the
  clients); `main.rs` stays thin and maps errors to the exit code. New dependencies (`arc-build`,
  `arc-host`, `arc-embed`, `tokio` with the multi-thread runtime, `dirs`, `sha2`, `hex`, an
  argument parser if one is used) go through `[workspace.dependencies]` and pass `cargo deny`.
- C1 / C8: replay fixtures can be produced in the test from a scripted `FakeTransport` run
  of the same command logic (the fake's `requests()` paired with its scripted bodies, written as
  `Fixture { v, request, status: 200, body }`), then the binary is run with `--replay`. The
  implementer may instead test C1/C8 through an in-process entry point with injected fake
  clients, plus one binary-level replay run; keep the guest build count small (one function if
  possible; C8 needs one build with and one without `--primitives`; cold guest builds are slow,
  see the 06a handoff, and such tests may need the `function-build` nextest group).
- C2, C3, C4, C5, C6, C7: binary-level, no guest build needed.
- Unit tests for the bounded reader (exact cap, cap + 1, FIFO or `/dev/zero`, directory).

## Platform-specific tests
- None expected (the reader's FIFO/`/dev/zero` cases are Unix and behave the same on macOS and
  Linux; no rlimits or signals). If the implementer adds a Linux-only path, `scripts/gate-linux`.

## Out of scope
- Live runs (deferred by the user until after M4); a real embedder (M5); serving or `arc run`
  (M5); flags for builder config, caps or attempts; any change to `arc-build`, `arc-host`,
  `arc-llm` or `arc-core` (stop and ask the manager if the CLI needs one).

## Spec review
`reviewer-spec` (spec only, before code): 0 blockers, 2 majors, 8 minors, all applied. Majors: a
FIFO without a writer would hang the reader (now: opening never blocks, C3); `BuildOutcome`
carries descriptions but no function ids (ids dropped from f and C1). Minors: C5 compares
manifest and components (the lock file appears); `RUSTUP_HOME` kept in tests; C8 pinned to the
success/`unsupported` observables; a library target and the new dependencies named; E1's
model-text case via a crafted `BuildFailure`; argv text escaped and taken as OS strings; the
order that keeps C2/C3 from creating a key file; `--replay` must be a directory, `ARC_RECORD`
on the live path accepted, the same-query default store noted.

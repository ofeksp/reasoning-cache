# Slice 06b: `arc build` CLI (M4)

**Branch:** `m4/06b-build-cli` **Depends on:** 06a (merged, PR #87)
**Classification:** code; paper semantics or money: yes (the CLI can construct the paid client and
run a build); sandbox, generated code, network, secrets, money or `unsafe`: yes (money, and it
prints model-written text)
**Reviewers:** tests, rust, security, spec, codex (round 1; money: full round 2 of the types that ran)
**Size:** about 250 production lines in `arc-cli` (argument parsing, bounded file reads, client
and environment setup, output). No change to any other crate.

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
  read (no trimming), so the driver's own checks (empty, caps) still apply.
- **(b) Client.** Without `--replay`, one client, `LlmClient::live_from_env` over the process
  environment, serves B, J and T: nothing is sent without `ARC_LIVE=1`, a key and
  `ARC_BUDGET_USD` (M2 guard, D48), and the build's D43 cap (`BuilderConfig::default()`,
  $10) applies on top through `build_cache`. With `--replay DIR` it is `LlmClient::replay` with
  `RoleConfigs::resolve` over the environment: free, and a missing fixture is an error, never a
  live fallback (`--replay` never reads `ARC_LIVE`). There is no other client path, no flag that
  raises or removes either cap, and no call outside `build_cache`.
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
  for `Locked`, wait for the other build).
- **(e) Embedder.** `FakeEmbedder` until M5 (D33). `arc build --help` and a notice printed before
  the build say that B's reuse search (D41 b) then ranks by noise and that the loader re-embeds
  (D45 d).
- **(f) Output.** On success (exit 0), stdout: the store directory, both entry keys, each
  function's id and description, attempts, and spent (USD at the bundled prices). On failure
  (non-zero exit), stderr: the `BuildFailure` (error, attempts, spent). Every untrusted string or
  path printed (input paths, store path, keys, descriptions, ids, failure text, I/O error text) is
  passed through `arc_build::display_safe`, or printed through 06a's `Display` impls, which
  already do. Failures are printed with `Display`, never `{:?}` of a `BuildError`/`anyhow` chain
  (D46 g).

## Acceptance criteria
- [ ] C1 On the replay client with fixtures the test provides, `arc build` exits 0 and prints the
  store directory, both entry keys, each function's description, attempts and spent; the store it
  names loads with `CacheStore::load` (same key).
- [ ] C2 Without `--replay` and without `ARC_LIVE=1` (the test removes `ARC_LIVE` from the child's
  environment; tests never set it), the command exits non-zero with an error that says live runs
  need `ARC_LIVE=1`, `ANTHROPIC_API_KEY` and `ARC_BUDGET_USD` or `--replay`, sends nothing and
  creates no store directory.
- [ ] C3 A missing, non-regular (directory, FIFO), oversized (cap + 1 bytes) or non-UTF-8 input
  file, an unknown flag, a missing required flag and an unknown subcommand each exit non-zero with
  a message naming the problem, before any client is built or any store directory is created.
  A file exactly at its cap is accepted by the reader.
- [ ] C4 With `--replay DIR` and a needed fixture missing, the command exits non-zero with the
  replay miss reported; the paid client is never constructed on the replay path, so there is no
  live fallback.
- [ ] C5 An existing store (`manifest.json` present) is refused with a message naming the store
  and the way to proceed; the existing store is left unchanged.
- [ ] C6 The default store directory is `<state dir>/reasoning-cache/caches/<16 hex>` and depends
  only on the query bytes (same query, same directory; different query, different directory).
- [ ] C7 `arc` with no subcommand still prints the role table (`e2e_cli` unchanged and passing).
- [ ] C8 `--primitives` reaches the build: with it, a dispatched function's primitive call goes
  through the build's client (on replay: the fixture is used, or the miss is the error); without
  it, the primitive is `unsupported`. Shown on the replay or fake client.
- [ ] E1 Control (C0, DEL, C1) and format (Cf, U+2028/9) characters in printed keys,
  descriptions, failure text and paths are escaped and long values cut (06a's `display_safe`);
  shown with at least one printed path and one model-written string.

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
state dir), keeps `CARGO_HOME` pointing at the real cargo home (guest builds copy its registry),
and removes `ARC_LIVE`, `ANTHROPIC_API_KEY` and `ARC_BUDGET_USD` from the child's environment.
- C1 / E1 / C8: replay fixtures can be produced in the test from a scripted `FakeTransport` run
  of the same command logic (the fake's `requests()` paired with its scripted bodies, written as
  `Fixture { v, request, status: 200, body }`), then the binary is run with `--replay`. The
  implementer may instead test C1/C8 through an in-process entry point with injected fake
  clients, plus one binary-level replay run; keep the guest build count small (one function if
  possible; cold guest builds are slow, see the 06a handoff).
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
Pending.

# Slice 06: build driver, `arc build`, `e2e_build` (M4)

**Branch:** `m4/06-build-driver` **Depends on:** 05 (main at 0036cc3)
**Classification:** code; paper semantics or money: yes (§2.2.1 end to end; the D43 per-build
cap must cover every model call of a build, including the `Primitives` calls of dispatched
functions); sandbox, generated code, network, secrets, money or `unsafe`: yes (generated code is
built and run, model output reaches a terminal, a CLI that can construct a paid client)
**Reviewers:** tests, rust, security, spec (money and generated code: full round 2 for all four)
**Size:** about 470 production lines, excluding tests and docs: driver about 200, primitive
metering about 110 (arc-host hook plus arc-build side), display escaping about 30, CLI about 130.
If it runs past ~550, stop and tell the lead: the CLI (criteria C1–C4) splits off as 06b.

## Goal
One call, `build_cache(query, transcript, golden)`, runs the whole §2.2.1 construction pipeline
and leaves a signed, loadable cache in a store directory; `arc build` exposes it on the command
line. Every model call made during a build, including the ones dispatched functions make
through `Primitives`, is metered against the build's `BuildBudget` (closes the D43/D44 open item).
`e2e_build` proves it by rebuilding the GSM8K cache of `guests/gsm8k/` on scripted fakes and
serving it from disk.

## Paper reference
§2.2.1: Phases 1–4 (isolation, decomposition, parameter recognition, planning), Phase 5's
implement → verify loop per planned function (bottom-up), root-level validation (Stage 1
correctness, Stage 2 N extraction round-trips via T), registration of the template `q(•1…•n)`
and the original input `q(o)` as entry points. §2.2.2 IS1/IS2: the e2e serves the rebuilt cache
by matching a query against the entry points and running the root on the extracted parameters.
The paper gives no driver, retry policy, store location, concurrency rule or cost metering of
primitives: those are decision **D46** (proposed; the implementer adds the row to
`docs/ARCHITECTURE.md`, citing §2.2.1, §2.2.2, D8, D37–D45, removes the "slice 06" open items
from D43 a, D44 i and D45 i that this slice closes, and updates the "Construction pipeline" row
of "Concepts → crates").

## Design constraints (D46, proposed; lead's decisions within the rules)
- **(a) Pipeline.** Phases 1–4 (`Builder::analyze`), then `Builder::implement` for every
  function in `plan.order` (callees first, root last), then `Builder::validate_root`, then
  `EntryPoints::register`, then `CacheStore::save`. One `BuildBudget`, one `Builder` and one
  `Judge` sharing it; one `FunctionLibrary` per attempt. The build's `cache_dir` is the store
  directory, so components land where the manifest pins them (D45 a).
- **(b) Attempts (retry).** `BuilderConfig::build_attempts` (new, `u8`, default **1** = no
  retry, range 1..=3, validated like the other fields). Only two outcomes are retried: a
  `RootFailure` (D44 g, a value) and `ImplementError::Exhausted` (B's candidates kept failing).
  A retry re-runs the **whole** pipeline from Phase 1 with a fresh library, because D44 has no
  fix loop and only B can write a different root. Every other error (cost cap, model, host,
  invalid input, store) ends the build at once. All attempts share the one budget and its cap.
  From the second attempt on, Phase 1's data section carries a 0-based `attempt` index (absent
  on the first attempt, so first-attempt requests stay byte-identical to today's and each
  attempt has its own record/replay fixture). When attempts run out, the build fails with the
  last attempt's outcome.
- **(c) Store directory and lock.** The driver takes the store directory from the caller
  (library: a path argument; CLI: `--store DIR`, default
  `<state dir>/reasoning-cache/caches/<first 16 hex of sha256(query)>`, the D18/D45 base
  directory via `dirs`, no environment override). Before any model call the driver creates the
  directory (0700, as `build_function` does for `cache_dir`, D45 f), takes an **exclusive,
  non-blocking OS lock** on a lock file inside it, held until the build returns (any path), and
  refuses (typed error, nothing sent) if the lock is held or the directory already holds a
  manifest (one cache per store directory; merging is M6, §3.4). This closes D45 i's
  concurrent-writer residual for writers that go through the driver.
- **(d) Sweep.** When the build returns (any path, incl. a dropped future), components the
  build created in the store directory that the saved manifest does not list (failed
  attempts, D43 h leftovers) are removed best-effort; files that existed before the build are
  never touched. A failed removal never changes the result.
- **(e) Primitive metering.** During Phase 5 runs and root-validation runs, every model call a
  dispatched function makes through `Primitives` (`lm`, `extract`, the model half of
  `smart-convert`) is reserved against and charged to the build's `BuildBudget` exactly as
  D43 b–e meters B, J and T (max cost reserved before sending, actual cost charged after, the
  estimate on failure or drop; fake and replay clients metered the same way), on top of the M2
  guard, and only through `LlmClient::complete`. The driver, not its caller, builds the
  executor's primitives for a build: the caller can choose the primitives' client (or none:
  every primitive `unsupported`), but cannot hand the driver primitives that skip the budget.
  A primitive refused by the build cap reaches the guest as `llm("budget")` (D26) **and** ends
  the build with the cost-cap error: it is never turned into feedback to B (D43 f) or a
  `RootFailure`. The mechanism (e.g. a metering hook on arc-host's `LlmPrimitives`) is the
  implementer's; it must add no other way to send a request.
- **(f) Escaping.** Untrusted text (the query and raw query keys, transcript, golden label,
  `RootFailure` reasons and critiques, `Feedback`, any model output, manifest strings) shown by
  the CLI or put in a driver error's `Display` has every control character (C0, C1, DEL) and
  every Unicode format character (bidi overrides and isolates, zero-width) escaped, and is cut
  to a bounded length with a marker. The existing D37 hiding-character set (`validate.rs`) is
  the reference for "format character".
- **(g) Outcome.** `build_cache` returns, on success, the store directory, the entry points'
  keys, the function descriptions, and the budget's final `spent()`; on failure a typed error
  that tells apart: caller/config error (nothing sent), lock/store-directory refusal (nothing
  sent), phase error (with `Phase`), implement error (with the function id), cost cap (any
  role, including primitives), root validation failed (the `RootFailure` and the attempt
  count), store error. Spent money is reported on failure too.
- **(h) CLI embedder.** Until M5 brings the `candle` EmbeddingGemma (D33), `arc build` builds
  with `FakeEmbedder` and says so in `--help`. The store re-embeds on load with the loader's
  embedder (D45 d), so a cache built this way is not tied to it.

## Acceptance criteria
Driver (`arc-build`):
- [ ] D1 `build_cache` with scripted fakes runs Phases 1–4, implements every planned function in
  `plan.order`, validates the root, registers both entry keys and saves a manifest that
  `CacheStore::load` accepts; the returned outcome names the store directory, the keys and the
  descriptions.
- [ ] D2 Caller errors (blank or oversized texts, invalid config, `build_attempts` out of
  range, a store directory that is a symlink or foreign) are refused before any model call
  (the fake has seen zero requests).
- [ ] D3 A second build into a store directory whose lock is held, or that already holds a
  manifest, is refused before any model call; the lock is released on every return path,
  including an error and a dropped build future.
- [ ] D4 With `build_attempts = 1`, a Stage 1 or Stage 2 failure fails the build with the
  `RootFailure`, no manifest is written, and the build's components are swept. With
  `build_attempts = 2`, a first-attempt `RootFailure` (or `Exhausted`) followed by a passing
  second attempt yields a loadable cache; the second attempt's Phase 1 request carries
  `attempt: 1` and the first's carries no `attempt` field.
- [ ] D5 A cost-cap refusal, model error or host fault in any phase is not retried even with
  `build_attempts = 3` (exactly one attempt's requests are seen).
- [ ] D6 Sweep: a component built by a failed attempt is removed; a pre-existing unlisted
  `.wasm` in the store directory is left in place; every component the manifest lists exists.

Metering (`arc-build`, `arc-host`):
- [ ] M1 A Phase 5 candidate that calls `lm` (the `use-primitives` fixture or equivalent) has
  that call charged to the build budget: `spent()` after the build equals the sum of every B,
  J, T and primitive reply's cost at the bundled prices (paid fake or a fake whose usage is
  non-zero).
- [ ] M2 The same for a primitive call made during root validation (Stage 1 and Stage 2 runs).
- [ ] M3 A primitive whose estimate does not fit in what is left of the cap is not sent (the
  primitives' fake sees no request), the guest gets `llm("budget")`, and the build ends with the
  cost-cap error naming the function (Phase 5) or the root stage; B is not called again after
  the refusal.
- [ ] M4 There is no public way to run a build (`build_cache`) with primitives that bypass the
  budget: the driver's API takes at most a client for the primitives, and a test shows that a
  build given a primitives client meters it.

Escaping (`arc-build`, `arc-cli`):
- [ ] E1 A `RootFailure` critique, a query key and a `Feedback` message containing ESC
  sequences, `\r`, `\u{202E}` and a zero-width character appear escaped (no raw control or
  format character) in the driver error's `Display` and in `arc build`'s output, and are cut to
  the bound with a marker.

CLI (`arc-cli`, anyhow allowed):
- [ ] C1 `arc build --query F --transcript F --golden F [--store DIR] [--replay DIR]` reads the
  three texts from files (size-capped before reading, by the builder caps), builds and prints
  the store directory, entry keys, function descriptions and spent cost.
- [ ] C2 Without `--replay`, the client is `LlmClient::live_from_env` only, so without
  `ARC_LIVE=1`, a key and `ARC_BUDGET_USD` the command fails with a clear error and sends
  nothing; tests never set `ARC_LIVE`. With `--replay DIR` the client is the free replay client
  (a missing fixture is an error, never a live fallback).
- [ ] C3 A missing or oversized input file, an unknown flag and a missing required flag exit
  non-zero with a message, before any client is built.
- [ ] C4 The existing `arc` role table (no subcommand) still works (`e2e_cli` unchanged).

End to end:
- [ ] X1 `crates/arc-build/tests/e2e_build.rs` (multi-thread tokio, no network): scripted B, J,
  T fakes (sources from `guests/gsm8k/*.rs` via `include_str!`) rebuild the GSM8K cache with
  `build_cache` into a 0700 temp store with a `StoreKey::at` key (feature `test-support`; no
  real `store.key` written), load it with `CacheStore::load` in a fresh environment, resolve the
  original query and a reworded variant with different numbers through the loaded
  `EntryPoints`, run the root on the parameters (the variant's given as T would extract them),
  and check both answers.

## Bounds
- Build wall time and attempt count: bounded by `build_attempts` (≤ 3) × the existing per-phase
  bounds (D39 f, D41 f, D44 i); pipeline-wide caps are 07. Tested by D4/D5 (request counts).
- Primitive calls during a build: bounded per run by `HostConfig::max_primitive_calls` and
  `max_primitive_time` (D29) and in money by the build cap (M1–M3).
- Lock file: one per store directory, zero bytes; not listed in or read by the manifest.
- Escaped text: bounded length per field (E1).
- CLI input files: capped at the builder's `max_query_bytes` / `max_transcript_bytes` /
  `max_text_bytes` before reading (C3).

## Validation rules for model output
No new model-output parsing: B, J and T replies keep the D37–D44 rules. New rules:
- Model output and other untrusted text displayed or logged: escaped and cut (f, E1).
- The `attempt` field is host-written, never read from a model.

## Tests to add first
Binding tests are mutation-confirmed (`scripts/mutants`).
- `arc_build::driver::tests` (names the implementer's): D1–D6, M1–M4, E1 (driver half).
- `arc-host` llm adapter tests: the metering hook (if that is the mechanism) charges and
  refuses as M1/M3 require, and a refused call reaches the fake zero times.
- `arc-cli` tests: C1 on the replay client with fixtures the test writes, C2 (no `ARC_LIVE`:
  error, zero requests), C3, E1 (CLI half). C4 is the existing `e2e_cli`.
- `crates/arc-build/tests/e2e_build.rs`: X1. Temp dirs 0700 (umask 002 safe).

## Platform-specific tests
- The OS lock (D3) and the store directory checks: behaviour must match on macOS and Linux;
  evidence: `scripts/gate-linux <head-sha> test` (Actions is down).
- `e2e_build` builds guests: Linux evidence via the same `scripts/gate-linux` run.

## Out of scope
- Pipeline-wide caps (functions per plan, total build attempts across invocations, total
  B/J/T calls, prompt and response bytes, wall time) and the environment-vs-source build error
  split: slice 07.
- A real embedder for the CLI (M5, D33); serving (`serve()`, IS1–IS4 as a pipeline): M5.
- Merging per-sample caches (§3.4): M6. Locking for writers that bypass the driver.
- Any live or paid run.

## Spec review
<filled after the reviewer-spec pass>

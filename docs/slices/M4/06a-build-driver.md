# Slice 06a: build driver and primitive metering, `e2e_build` (M4)

**Branch:** `m4/06a-build-driver` **Depends on:** 05 (main at 0036cc3)
**Classification:** code; paper semantics or money: yes (§2.2.1 end to end; the D43 per-build
cap must cover every model call of a build, including the `Primitives` calls of dispatched
functions); sandbox, generated code, network, secrets, money or `unsafe`: yes (generated code is
built and run under a build budget; untrusted text reaches error messages)
**Reviewers:** tests, rust, security, spec (money and generated code: full round 2 for all four)
**Size:** about 500 production lines, excluding tests and docs: driver (pipeline, retry, typed
errors, outcome) about 220, store-directory lock and sweep about 90, primitive metering about
150 (an arc-host hook, since arc-host cannot depend on arc-build; the arc-build side; the
refusal check in `implement.rs` and `root.rs`), display escaping about 40. Over budget on
purpose (lead-approved): the money path is one unit. If it runs past ~650, stop and tell the
lead (the lock and sweep, criteria D3/D6, can split off).
**Split:** the `arc build` CLI is slice 06b (`06b-build-cli.md`), after this one merges.

## Goal
One call, `build_cache`, runs the whole §2.2.1 construction pipeline for `(query, transcript,
golden)` and leaves a signed, loadable cache in a store directory. Every model call made during
a build, including the ones dispatched functions make through `Primitives`, is metered against
the build's `BuildBudget` (closes the D43 a / D44 i open item). `e2e_build` proves it by
rebuilding the GSM8K cache of `guests/gsm8k/` on scripted fakes and serving it from disk.

## Paper reference
§2.2.1: Phases 1–4 (isolation, decomposition, parameter recognition, planning), Phase 5's
implement → verify loop per planned function (bottom-up), root-level validation (Stage 1
correctness, Stage 2 N extraction round-trips via T), registration of the template `q(•1…•n)`
and the original input `q(o)` as entry points. §2.2.2 IS1/IS2: the e2e serves the rebuilt cache
by matching a query against the entry points and running the root on the parameters.
The paper gives no driver, retry policy, store location, concurrency rule or cost metering of
primitives: those are decision **D46** (proposed; the implementer adds the row to
`docs/ARCHITECTURE.md`, citing §2.2.1, §2.2.2, D8, D37–D45, removes the "slice 06" open items
from D43 a, D44 i and D45 i that this slice closes, and updates the "Construction pipeline" row
of "Concepts → crates"; 06b amends D46 with the CLI items).

## Design constraints (D46, proposed; lead's decisions within the rules)
- **(a) Inputs.** `build_cache` takes the three texts (by name, as `RootTexts`, so a swap does
  not compile silently), the store directory, the `StoreKey`, and one build environment value
  holding only configuration and clients: `BuilderConfig`, `HostConfig`, `SourceGate`,
  `FunctionBuildConfig`, `ContextConfig`, the embedder and IS1 `min_score`, the B/J/T client(s)
  (one `Arc<LlmClient>` or one per role group, as the implementer chooses), and optionally a
  client plus `LlmPrimitivesConfig` for the primitives. It takes **no** `Executor`, `HostEnv`,
  `Primitives`, `Builder`, `Judge` or `BuildBudget`: the driver builds all of them, so no caller
  can pass primitives or a budget that skips the cap (a `compile_fail` doctest shows that a
  `HostEnv`/`Executor` is not accepted).
- **(b) Pipeline.** Phases 1–4, then Phase 5 for every function in `plan.order` (callees first,
  root last), then root validation (D44), then both entry keys registered, then
  `CacheStore::save`. One `BuildBudget`, one `Builder` and one `Judge` sharing it; one
  `FunctionLibrary` per attempt. The build's `cache_dir` is the store directory, so components
  land where the manifest pins them (D45 a).
- **(c) Attempts (retry).** `BuilderConfig::build_attempts` (new, `u8`, default **1** = no
  retry, range 1..=3, validated like the other fields). Only a `RootFailure` (D44 g, a value) is
  retried; everything else ends the build at once, including `ImplementError::Exhausted`
  (until 07 splits environment from source build errors, a broken toolchain ends as
  `Exhausted`, and retrying it would re-pay the whole pipeline). A retry re-runs the **whole**
  pipeline from Phase 1 with a fresh library: D44 has no fix loop and only B can write a
  different root. The retry is blind on purpose: B is not shown the previous `RootFailure`
  (J's critiques and T's output are an injection surface, and feeding them back is a design
  change beyond D44); the first attempt's paid, judged functions are discarded. From the second
  attempt on, Phase 1's data section carries a 0-based `attempt` index (absent on the first
  attempt, so first-attempt requests stay byte-identical to today's and each attempt has its own
  record/replay fixture). All attempts share the one budget. When attempts run out, the build
  fails with the last `RootFailure` and the attempt count. This per-build count is distinct from
  07's pipeline-wide caps.
- **(d) Store directory and lock.** The caller names the store directory (06b decides the CLI
  default). Before any model call the driver creates it if missing (0700, missing ancestors
  0700, as `build_function` does for `cache_dir`, D45 f) and checks it like D45 (not a symlink,
  owned by the effective user, not group/world writable); then opens a lock file inside it
  without following symlinks (created 0600; must be a regular file owned by the user) and takes
  an **exclusive, non-blocking lock with per-open-file semantics** (`flock`-style, so two builds
  in one process exclude each other too), held until the build returns on any path, including a
  dropped future. A held lock or an existing manifest is a typed refusal with nothing sent (one
  cache per store directory; merging is M6, §3.4). The lock file is not listed in or read by the
  manifest. This closes D45 i's concurrent-writer residual for writers that use the driver.
- **(e) Sweep.** Before the first attempt the driver records which `<64 hex>.wasm` files the
  store directory holds. When the build returns (any path, incl. a dropped future), every such
  file that was not there at the start and is not listed in the saved manifest (no manifest:
  all of them) is removed best-effort; files present at the start are never removed (a
  rebuilt identical-hash file counts as present). A failed removal never changes the result.
  Accepted bound (as D43 h): a guest build still running in its blocking task when the future
  is dropped can leave one file (≤ `max_component_bytes`) after the sweep.
- **(f) Primitive metering.** During Phase 5 runs and root-validation runs, every model call a
  dispatched function makes through `Primitives` (`lm`, `extract`, the model half of
  `smart-convert`) is reserved against and charged to the build's `BuildBudget` exactly as
  D43 b–e meters B, J and T (max cost at the bundled prices reserved before sending, actual
  cost charged after, the estimate on failure or drop; fake and replay clients metered the same
  way), on top of the M2 guard, and only through `LlmClient::complete`. Without a primitives
  client every primitive is `unsupported` (as `NoPrimitives`). A primitive refused by the build
  cap is not sent, reaches the guest as `llm("budget")` (D26), **and** ends the build with the
  cost-cap error after that run returns: no further B, J or T call is made, and it is never
  feedback to B (D43 f) or a `RootFailure`. The refusal is observed per run (a refusal in one
  run never fails a later run). The mechanism (e.g. a metering hook on arc-host's
  `LlmPrimitives`) is the implementer's; it must add no other way to send a request.
- **(g) Escaping.** Untrusted text in a driver error's or outcome's `Display` (texts, entry keys,
  descriptions, `RootFailure` reasons and critiques, `Feedback`, any model output, paths) has
  every control character (C0, C1, DEL) and every Unicode format character (general category
  Cf, incl. bidi overrides/isolates and zero-width characters; the D37 set in `validate.rs`)
  escaped, and each such field is cut to at most **256 bytes** of escaped text plus a fixed
  marker (the marker is not counted). One public helper does this, so 06b reuses it for
  everything the CLI prints. `Debug` (derived, already escaping) is not cut and not covered.
- **(h) Outcome.** On success: the store directory, the entry keys, the function descriptions,
  the attempt count and the budget's final `spent()`. On failure a typed error telling apart:
  caller/config error (nothing sent), store-directory or lock refusal (nothing sent), phase
  error (with `Phase`), implement error (with the function id), cost cap (any role, including
  primitives, naming the function or root stage when it was a primitive), root validation
  failed (`RootFailure`, attempts), store error; spent money is reported on failure too.

## Acceptance criteria
Driver (`arc-build`):
- [ ] D1 `build_cache` with scripted fakes runs Phases 1–4, implements every planned function in
  `plan.order`, validates the root, registers both entry keys and saves a manifest that
  `CacheStore::load` accepts; the outcome names the store directory, keys, descriptions,
  attempts and spent.
- [ ] D2 Caller errors (blank or oversized texts, invalid config incl. `build_attempts` 0 or 4,
  a store directory that is a symlink, foreign or group/world writable) are refused before any
  model call (the fakes saw zero requests).
- [ ] D3 A build into a store directory whose lock another build holds (same process), or that
  already holds a manifest, or whose lock file is a symlink, is refused before any model call;
  the lock is released on success, on an error and when the build future is dropped (a later
  build then gets it).
- [ ] D4 With `build_attempts = 1`, a Stage 1 or Stage 2 failure fails the build with the
  `RootFailure`, no manifest is written and the build's components are swept. With
  `build_attempts = 2`, a first-attempt `RootFailure` followed by a passing second attempt
  yields a loadable cache; the second attempt's Phase 1 request carries `attempt: 1` and the
  first's has no `attempt` field.
- [ ] D5 `Exhausted`, a cost-cap refusal, a model error and a host fault are not retried even
  with `build_attempts = 3` (exactly one attempt's requests are seen).
- [ ] D6 Sweep: a component built only by a failed attempt is removed; a pre-existing unlisted
  `.wasm` is left in place; after success every listed component exists and no unlisted
  component created by the build remains.

Metering (`arc-build`, `arc-host`):
- [ ] M1 A Phase 5 candidate that calls `lm` (the `use-primitives` fixture or equivalent) has
  that call charged: after the build, `spent()` equals the sum of every B, J, T and primitive
  reply's cost at the bundled prices (fakes with non-zero usage).
- [ ] M2 The same for primitive calls made during root validation (Stage 1 and Stage 2 runs).
- [ ] M3 A primitive whose estimate does not fit in what is left of the cap is not sent (its
  fake saw no request), the guest gets `llm("budget")`, and the build ends with the cost-cap
  error naming the function (Phase 5) or the root stage; no B, J or T request follows the
  refusal.
- [ ] M4 A build given a primitives client meters it (M1), and the `compile_fail` doctest of (a)
  shows no `HostEnv`/`Executor`/`Primitives` can be passed in.

Escaping (`arc-build`):
- [ ] E1 A `RootFailure` critique, an entry key and a `Feedback` message containing ESC
  sequences, `\r`, `\u{202E}` and a zero-width character appear escaped (no raw control or Cf
  character) in the driver error's `Display`, and a 1 KiB field is cut to 256 bytes plus the
  marker.

End to end:
- [ ] X1 `crates/arc-build/tests/e2e_build.rs` (multi-thread tokio, no network): scripted B, J,
  T fakes (sources from `guests/gsm8k/*.rs` via `include_str!`) rebuild the GSM8K cache with
  `build_cache` into a 0700 temp store with a `StoreKey::at` key (feature `test-support`; no
  real `store.key` written), load it with `CacheStore::load` in a fresh environment, resolve the
  original query and a reworded variant with different numbers through the loaded
  `EntryPoints`, run the root on each one's parameters (the variant's as T would extract them)
  and check both answers.

## Bounds
- Build wall time and calls: `build_attempts` (≤ 3) × the existing per-function and per-root
  bounds (D39 f, D41 f, D44 i); pipeline-wide caps are 07. Tested by D4/D5 request counts.
- Primitive calls during a build: per run by `HostConfig::max_primitive_calls` and
  `max_primitive_time` (D29); in money by the build cap (M1–M3).
- Lock file: one per store directory, empty (D3).
- Escaped fields: 256 bytes plus the marker (E1).
- Straggler component after a dropped future: one file ≤ `max_component_bytes` (e).

## Validation rules for model output
No new model-output parsing: B, J and T replies keep the D37–D44 rules.
- Untrusted text in error/outcome `Display`: escaped and cut (g, E1).
- The `attempt` field is host-written, never read from a model.

## Tests to add first
Binding tests are mutation-confirmed (`scripts/mutants`).
- `arc_build` driver module tests (names the implementer's): D1–D6, M1–M4, E1.
- arc-host llm adapter tests: the metering hook (if that is the mechanism) reserves, charges
  and refuses as M1/M3 require; a refused call reaches the fake zero times.
- `crates/arc-build/tests/e2e_build.rs`: X1. All temp dirs 0700 (umask 002 safe).

## Platform-specific tests
- The lock (D3) and the store-directory checks: macOS and Linux; evidence:
  `scripts/gate-linux <head-sha> test` (Actions is down).
- `e2e_build` builds guests: same `scripts/gate-linux` run.

## Out of scope
- The `arc build` CLI: 06b.
- Pipeline-wide caps (functions per plan, total attempts across invocations, total B/J/T calls,
  prompt and response bytes, wall time) and the environment-vs-source build error split: 07.
- A real embedder (M5, D33); `serve()` and IS1–IS4 as a pipeline: M5. Merging caches (§3.4): M6.
- Locking for writers that bypass the driver. Feeding a `RootFailure` back to B.
- Any live or paid run.

## Spec review
reviewer-spec (one pass, 2026-11-22): 0 blockers, 4 major, 6 minor. Changes: (a) defines the
driver's inputs and forbids passing an `Executor`/`HostEnv`/primitives (major 1, M4 now has a
`compile_fail` doctest); (f) and M3 say no B/J/T call follows a primitive refusal and the refusal
is per run, and the size counts the `implement.rs`/`root.rs` edits (major 2); (g) and E1 give the
256-byte bound and say `Debug` is not covered (major 3); the slice is split, CLI to 06b, and the
estimate raised (major 4); (d) pins `flock`-style per-open-file locking and a no-follow, owned,
regular lock file (minor 5); (c) retries only `RootFailure` and says the blind retry and the
07 distinction are deliberate (minor 7); (e) snapshots once before attempt 1 and states the
straggler bound (minor 8). Minors 6, 9, 10 (CLI primitives client, embedder notice, store
collision message, FIFO-safe reads) are in 06b.

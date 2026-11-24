# Slice 16: live-run guards (M4)

**Branch:** `m4/16-live-run-guards` **Depends on:** M4 closed (PR #133); runs in parallel with
15 (`arc-build` only)
**Classification:** code; paper semantics or money: money yes (the live gate of `arc build`),
paper no; sandbox, generated code, network, secrets, money or `unsafe`: yes (the source gate
for model-written Rust, the live build gate, the signing key's location)
**Reviewers:** tests, rust, security, codex (round 1)
**Size:** about 200 production lines, excluding tests and docs (A 70, B 50, C 45, D 25, E 10).
Crates: `arc-host`, `arc-cli`, `arc-llm` only. Slice 15 runs in `arc-build` in parallel: this
slice must not edit `arc-build` (nor `arc-core`, `arc-embed`, `guests/`).

**One-way door:** no. Every change adds a refusal to a boundary that already exists (the source
gate, the live gate, the store-path check) or changes message text; each is reversible, and no
WIT, on-disk format or "open" decision is touched.

## Goal
Land the live-run prerequisites of the M4 integration review (`docs/reviews/M4-triage.md`,
"Proposed fix-slice grouping", group 3) before M5's first live B run: security minor-2 (lint
escapes in generated source), security minor-1 (no live build on the bare host without an
explicit opt-in), Codex C2 (a `--store` that holds the signing key) and C17 (the ledger notice
can panic), plus the PLAN Follow-up on the replay-miss hint. Decision **D58** (proposed)
records the choices.

## Paper reference
n/a (the paper says nothing about how generated code is built, the CLI or local key storage;
D28, D35, D40, D53 and D55 are this project's).

## Acceptance criteria

**A. Lint escapes in generated source (security minor-2, `arc-host/src/source_gate.rs`).**

Measured by the lead with the pinned rustc 1.100.0 (`rustc --crate-type=lib`, scratch file, not
committed): `#[allow(long_running_const_eval)]` on a `const` whose initialiser loops lets rustc
spin until killed (60 s timeout). **The reviewer's proposed flag `-F long_running_const_eval`
does not stop it:** rustc reports E0453 ("incompatible with previous forbid") and then keeps
evaluating, with the lint downgraded to a warning, until the 60 s timeout. Without the `allow`
the lint stops the evaluation at once. `#[allow(warnings)]`, an uppercase spelling, and the
`allow` on a `const fn` instead of the `const` item do not disable the lint (`rustc -W help`
lists it in no lint group). So the fix must be in the source gate, not a compiler flag.

- [ ] A1. The default `SourceGate` accepts an `#[allow(..)]` attribute only when every argument
  is a lint path on a fixed allowlist (D58 a): `dead_code`, `unused`, `unused_variables`,
  `unused_mut`, `unused_imports`, `unused_assignments`, `unused_parens`, `unused_braces`,
  `unreachable_code`, `unreachable_patterns`, `non_snake_case`, `non_camel_case_types`,
  `non_upper_case_globals`, and any two-segment `clippy::<lint>` path (clippy never runs on
  generated code, so its lints change nothing). Anything else is refused before the filesystem
  is touched, with a `SourceError` that names the offending argument (escaped as the gate's
  other refusals are) and lists what is allowed, so B can fix it in one re-ask:
  `long_running_const_eval` in any position (on a `const`, a `static`, a `mod`, an `impl`, a
  function), any other lint name, a tool path other than `clippy::`, a path of more than two
  segments, a `key = value` argument (including `reason = ".."`), a literal, an empty `allow()`,
  `allow` without a list (`#[allow]`, `#[allow = ".."]`).
- [ ] A2. The token pass and the AST pass agree: there is no spelling (raw identifier
  `r#long_running_const_eval`, extra whitespace or a trailing comma inside the list, an `allow`
  inside another accepted attribute's arguments) that one pass lets through and rustc honours.
  A trailing comma after allowed arguments is accepted.
- [ ] A3. The gate change applies wherever the default gate runs on model-written source:
  `build_function` and the store loader's re-check (the loader calls arc-host's gate; no
  `arc-build` edit). Hand-written guests (`build_guest`) are not gated, as today.
- [ ] A4. `build_function_cpu_limit_kills_a_spinning_compiler` still proves that `RLIMIT_CPU`
  kills a compiler spinning in const evaluation. It may get the spinning source past the gate
  only through a test-only route (for example a gate built for the test), never by widening the
  default gate or adding a public production API that re-enables the lint.
- [ ] A5. No compiler flag is added for this (A's measurement); if the implementer finds a flag
  that does stop the evaluation, it may be added as defence in depth with a test that shows the
  flag alone bounds the build, and recorded in D58 a.

**B. No live build on the bare host without an opt-in (security minor-1, `arc-cli/src/build.rs`).**
- [ ] B1. `arc build` without `--replay` is refused (exit 1) unless `ARC_ALLOW_HOST_BUILD` is
  exactly `1`. The refusal says that a live build compiles model-written Rust on this machine
  without the M5 container build environment, and names both ways on: `ARC_ALLOW_HOST_BUILD=1`
  to accept that, or `--replay DIR` for a free replayed build. It is the D58 b decision.
- [ ] B2. The refusal runs before the client is built: no store directory, no key file, no
  ledger file is created and nothing is sent (the order of D53 becomes inputs, store path, host
  build opt-in (live only), client, toolchain, key). Tested with the other live variables set
  (`ARC_LIVE=1`, a sentinel key, `ARC_BUDGET_USD`), so it is this refusal that stops the run and
  not the live gate.
- [ ] B3. `ARC_ALLOW_HOST_BUILD=0` or unset refuses; any value other than `0` or `1` (empty,
  `yes`, ` 1`, `true`) is an error naming the variable and the accepted values, never read as
  either; a non-UTF-8 value is already an error by D53's environment rule (regression test).
- [ ] B4. With `ARC_ALLOW_HOST_BUILD=1` and a live build, a one-line warning on stderr says the
  build runs on the host without the container; nothing else changes (the live gate, the M2
  guard and the D43 cap still apply as before).
- [ ] B5. `--replay` builds are unaffected: they never read `ARC_ALLOW_HOST_BUILD` (a malformed
  value does not stop a replayed build) and print no warning. `arc --help` mentions the
  variable next to the live variables.

**C. A store that holds the signing key (Codex C2, `arc-cli/src/build.rs` `check_store_path`).**
- [ ] C1. `arc build` refuses (exit 1, before the client and the key, as D53's other store-path
  refusals) a store directory that is the per-user key's directory
  (`<state dir>/reasoning-cache`, the directory `StoreKey::user` and the D18 ledger use) or an
  ancestor of it, compared after canonicalization: through a symlinked store path or a
  symlinked ancestor, with a trailing `/` or `.` component, and whether or not the key directory
  exists yet. The message names the store path (escaped) and says it would contain the signing
  key.
- [ ] C2. A false refusal on a case-insensitive filesystem (a case variant of a path component)
  is acceptable; a missed refusal is not. The default store (`<state>/reasoning-cache/caches/<hash>`)
  and any other path inside the key directory or outside it is accepted as today.
- [ ] C3. The check is testable without the real state directory (the key directory is a
  parameter of the check, or equivalent); the production call passes the same base as
  `StoreKey::user` (`state_base()`), and when there is no state directory the check is skipped
  (the key step then fails as today).

**D. Ledger creation notice (Codex C17, `arc-llm/src/budget/ledger.rs`).**
- [ ] D1. Creating a new ledger file never panics when stderr cannot be written (a closed pipe):
  the notice's write error is ignored and the ledger is created as before.
- [ ] D2. The path in the notice has every control character (C0, DEL, C1) and the backslash
  escaped in `display_safe`'s `\u{..}` / `\\` notation, so a path cannot move the cursor or
  inject terminal sequences. (arc-llm cannot depend on `arc-build`; the implementer picks where
  the escaping lives inside arc-llm.)
- [ ] D3. Both are tested through a seam that takes the writer (a writer that always fails; a
  path with ESC and a newline), not by closing the test process's stderr.

**E. Replay-miss hint (PLAN Follow-up from quality/05b, `arc-llm/src/transport.rs`).**
- [ ] E1. `TransportError::ReplayMiss`'s message no longer tells every reader to re-record with
  `ARC_RECORD=1`: it names the request key and the missing fixture file `<key>.json`, says the
  request matches no recorded fixture, and says to re-make the fixtures the way that directory
  was made. Wording is the implementer's; the arc-llm test that asserted `ARC_RECORD=1` is
  updated to assert the key and the file name.
- [ ] E2. Optional: a short `README.md` in `crates/arc-cli/tests/fixtures/build/` saying the
  fixtures come from the ignored generator test in `crates/arc-cli/src/build/tests/fixtures.rs`,
  only if nothing reads every file in that directory (the replay transport reads by key; check
  the recorder, the secret scan and any fixture-listing test first). Skip it otherwise and say so.

**F. Docs.**
- [ ] F1. D58 (proposed) in `docs/ARCHITECTURE.md` records: (a) the `allow` allowlist, the
  measurement that rules out `-F`, and that the source gate is the enforcement; (b)
  `ARC_ALLOW_HOST_BUILD`, its accepted values, where it sits in D53's order, that it is a
  stopgap the M5 container slice replaces (and the trust note below), and that `--replay` is
  operator-chosen data and stays unaffected; (c) the store-path refusal and that library
  callers of `CacheStore` are not covered (deferred to an `arc-build` slice); (d) the notice and
  (e) the message changes. D53's order line and D28's source-gate row (or wherever the gate's
  attribute rule is recorded) point to D58.
- [ ] F2. The handoff lists the deferral of C2's `CacheStore` part (arc-build) for the manager to
  record in PLAN Follow-ups, and closes the PLAN Follow-up row on the replay-miss hint.

## Bounds
- A refused `allow` costs one B re-ask, bounded by `max_function_iterations` and the pipeline
  caps (D46, D52); nothing is built. Tested by A1's gate tests (no filesystem access).
- A build after `ARC_ALLOW_HOST_BUILD=1` is bounded as today (D29, D40, D55: CPU, wall, RSS,
  file size, `.wasm` and target caps); this slice adds no exclusion.

## Validation rules for model output
- `#[allow(..)]` arguments (A1, A2): only the listed lint paths and `clippy::<lint>`; refused
  with a `SourceError` naming the escaped argument and the allowlist. Every other gate rule is
  unchanged.

## Tests to add first
Binding tests are mutation-confirmed (`scripts/mutants`, `MUTANTS_JOBS=1`: one other lead shares
the machine).
- `arc_host` source gate tests: `#[allow(long_running_const_eval)]` on a `const`, a `static`, a
  `mod` and an `impl` refused, before any filesystem access; raw identifier, mixed list
  (`dead_code, long_running_const_eval`), a three-segment path, `rustc::x`, `reason = ".."`,
  empty list, `#[allow]` and `#[allow = ".."]` refused; each allowlisted lint and
  `clippy::type_complexity` accepted, with a trailing comma; the error names the argument and
  the allowlist.
- `arc_host` build test: a source with the `allow` reaches no cargo run through `build_function`
  (refused by the gate), and A4's CPU-limit test still passes.
- `arc_cli` build tests: B1–B5 (refusal text, nothing created, the strict values, the warning,
  replay unaffected by a malformed value); C1–C3 (equal, ancestor, symlinked store, symlinked
  ancestor, trailing `/`, missing key dir, default store and a sibling accepted).
- `arc_llm` ledger test: the notice through a failing writer does not panic and the ledger is
  created; the escaped path; the replay-miss message (E1).
- The CLI's replayed e2e (`e2e_build_cli`) still passes unchanged.

## Platform-specific tests
- A4's CPU-limit test is already Linux and macOS (RLIMIT_CPU). C1's symlink tests use POSIX
  symlinks (both). No new Linux-only code; `scripts/gate-linux <head> linux` on the final head is
  still required (arc-host is a `linux_crates` crate and its tests change).

## Out of scope
- Anything in `arc-build` (slice 15): `CacheStore`'s own key-location check (C2's library part),
  the builder prompts.
- The M5 container build environment, C4, C6 and D52 i(3).
- Other deny-by-default lints (`arithmetic_overflow`, `unconditional_panic`) are not on the
  allowlist; refusing them is a side effect, not a goal.

## Alternatives considered
n/a (not a one-way door). For A the triage offered a compiler flag or an allowlist; the flag
was measured and does not work (above).

## Spec review
Pending.

# Slice 06: scripts (quality)

**Branch:** `quality/06-scripts` **Depends on:** none (wave 2; runs beside 04 arc-core and 08 arc-llm)
**Classification:** code (tooling); paper semantics or money: no; sandbox, generated code,
network, secrets, money or `unsafe`: no, but `gate-linux` and the env reset are hook-adjacent
tooling that decides what a gate run sees, so security reviews it
**Reviewers:** tests, rust (the policy test and the overall design), security, codex
**Size:** about 250 production (script) lines touched, mostly moved; a net reduction overall

**One-way door:** no. Behaviour-preserving refactor of dev tooling; no WIT, on-disk format,
trust-boundary or open-decision change. Decision number reserved by the brief: D60, not expected
to be needed (note: open PR #121 also adds a D60; if one is needed, take `scripts/next-decision`).

Source: `docs/reviews/quality-2026-11-triage.md` B7; raw evidence
`docs/reviews/quality-2026-11-codex.md`, "Pass: cli" 2, 3, 6; `docs/PLAN.md` Follow-ups rows
"git-env-isolation ... clears the other variables itself", "clean-targets.test.sh B7 (a) ... 5 s"
and "Script-test phase is near its 150 s budget". Track rules: `docs/slices/quality/README.md`.

## Confirmation of the Codex items (lead, at `98568cd`)
- **Pass: cli 2 (env reset repeated): holds.** The same
  `unset $(env | sed -nE 's/^((GATE|MERGE_PR|PRE_COMMIT|PRE_PUSH)_...)` line plus
  `CARGO_INCREMENTAL CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR` is in
  `scripts/lib/script-pool.sh:103`, `scripts/test-gate-linux:25` and 9 `scripts/tests/*.test.sh`
  (clean-targets, gate-doc-features, gate-hook, gate-pr-lock, gate-script-pool, gate-slots,
  merge-pr-cleanup, merge-pr-update-cleanup, merge-pr-update). Most of those also list
  `GATE_SLOT_HELD GATE_SLOT_OWNER GATE_SLOT_WAIT GATE_NO_STAMP CARGO_TARGET_DIR ...` in an earlier
  `unset` that the prefix filter clears again.
- **Pass: cli 3 (AWK TOML): holds.** `scripts/lib/check-opt-profile:42-89` has three AWK
  parsers (lock names, lock members, manifest settings, the last with inline-table and
  "unreadable" handling) and a fourth AWK lookup per crate (`optimised`, :101).
- **Pass: cli 6 (embedded programs): holds.** `scripts/gate-linux:175-247` (Perl supervisor in
  `super='...'`) and `:253-312` (guest Bash in `guest='...'`); the supervisor source is passed
  twice to `limactl shell` (once to run it around the guest, once as the guest's `$11`).
- **PLAN Follow-up, B7 (a) flake: holds.** `scripts/tests/clean-targets.test.sh:676-679` gives
  clean-targets 50 x 0.1 s after the hold dir goes away; the `kill -9` cases above it (:661,
  :689) use the same 5 s loop.

## Goal
One sourced implementation of the "nothing of an enclosing gate reaches this" environment reset;
the dev/test profile policy checked by a Rust test over parsed TOML instead of AWK; the
`gate-linux` guest programs as ordinary files; and the clean-targets waiter tests robust under
machine load.

## Paper reference
n/a (dev tooling).

## Acceptance criteria
**B7 (a): one env reset**
- [ ] One sourced shell file under `scripts/lib/` defines the reset: git's local env vars
  (`git rev-parse --local-env-vars`), every `GATE_*`, `MERGE_PR_*`, `PRE_COMMIT_*`, `PRE_PUSH_*`
  variable, `CARGO_INCREMENTAL`, `CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR`,
  `CARGO_BUILD_BUILD_DIR`. The filter expression (the prefix match and the cargo list) occurs
  once, in that file; no other file under `scripts/` or `.claude/hooks/` repeats it (tests may
  still name individual variables they set; a grep in the PR shows it).
- [ ] `scripts/lib/script-pool.sh` and every test entry point that has the reset today
  (`scripts/test-gate-linux` and the 9 tests listed above) use it. The pool keeps what it keeps
  today: the job cap (`CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS`, `RUST_TEST_THREADS`) reaches
  each job, and the pool's own `GATE_SCRIPT_FAILED_DIR` still works for the pool (the existing
  `gate-script-pool.test.sh` env-dump and "kept output" cases pass with unchanged expectations).
- [ ] Scenario-specific settings stay with each test: `CI`, the job-cap variables a test clears,
  Git author identity, `GIT_CONFIG_NOSYSTEM`, `MERGE_PR_HEAD_WAIT` and the like. Variables that
  the shared reset already clears are not listed again in a test's own `unset`.
- [ ] Tests that only unset git's local env vars today (codex-review, review-copy,
  git-env-isolation) may use the helper or keep their one line; the PR says which. Either way
  every case passes under the hostile environment below.
- [ ] **PLAN Follow-up (per-test reset is pinned):** `git-env-isolation.test.sh` runs each case
  with a hostile environment of the enclosing gate, not only `GATE_SCRIPT_FAILED_DIR`: at least one
  variable per prefix family (for example `MERGE_PR_UPDATE_AUTH=/nonexistent/auth`,
  `GATE_SLOT_WAIT`, `PRE_PUSH_...`, `PRE_COMMIT_...`) plus `CARGO_INCREMENTAL`, alongside the
  sentinel target variables it sets today. Every case passes under it. Mutation-confirmed: removing the reset from
  `gate-hook.test.sh` (reviewer-tests' m8 on #113, comment 7103998762, showed it is load-bearing
  through `MERGE_PR_UPDATE_AUTH`) makes that case fail. The PR shows the mutant run.
- [ ] A direct test of the helper (in an existing script test, not a new file unless that is
  shorter): after sourcing and calling it with one variable of each family plus the four cargo
  variables and a git local env var set, all are unset, and an unrelated variable and the job-cap
  variables survive.

**B7 (b): opt-profile policy as a Rust test**
- [ ] `scripts/lib/check-opt-profile` and `scripts/tests/opt-profile.test.sh` are deleted; no live
  file references them afterwards: the `Cargo.toml` profile comment (~121-126) and any script,
  test message or current doc point to the new test instead. Frozen history (handoffs, review
  docs, past slice specs) stays as it is.
- [ ] A Rust test reads the repository's `Cargo.toml` and `Cargo.lock` as `toml::Table` and
  enforces the same policy:
  1. every Cargo.lock package whose name matches the compiler-stack pattern of today's checker
     (`cranelift-*`, `wasmtime*`, `pulley-*`, `regalloc2`, `wasmparser`, `wasm-encoder`,
     `wasmprinter`, `wasm-metadata`, `wit-parser`, `wit-component`, `gimli`, `object`,
     `target-lexicon`) is optimised in test builds or exempt with a reason (the same exempt list
     and reasons as today);
  2. "optimised in test builds" is the test profile's effective `opt-level`:
     `profile.test.package.<name>.opt-level` if set, else `profile.dev.package.<name>.opt-level`;
     it passes when it is the integer 1, 2 or 3 or the string `"1"`, `"2"`, `"3"`, `"s"` or `"z"`
     (today's script strips quotes, so `"2"` passes; keep that). Anything else fails: 0, `"0"`,
     a missing value, another type;
  3. no `opt-level`, `debug-assertions` or `overflow-checks` in `profile.dev`, `profile.test`,
     their `package."*"` tables, or `profile.{dev,test}.package.<member>` for a workspace member:
     a name is a member if **any** Cargo.lock entry with that exact name has no `source` (as
     today's script; a name with both a path entry and a registry entry is a member).
  A failure names each offending crate or table and what to do (as the script's messages do).
- [ ] Every TOML spelling the AWK parser handled is handled because the TOML parser handles it:
  dotted keys, inline tables, quoted keys, and nested inline tables all resolve to the same table
  paths. No spelling-specific code. **One intended reporting change:** a nested inline table
  (`[profile.dev] package = { arc-host = { opt-level = 3 } }`), which the script rejected as
  "unreadable", is now judged on its content (that example still fails, as a member setting; a
  nested inline table that optimises a compiler crate now counts as covered). The PR states this.
- [ ] Table-driven fixture tests, each a small manifest/lock pair (inline strings, not copies of
  the real files), cover at least what `opt-profile.test.sh` covers today: the real repository
  passes with a positive control (it names at least one optimised crate, e.g. `wasmtime`); an
  uncovered compiler crate fails, named; an exempt crate passes unoptimised; test-over-dev
  inheritance both ways (test overrides dev to 0 fails, test sets 2 over unset dev passes);
  `opt-level = 0`/`"0"` and a missing opt-level fail; each forbidden key in each workspace table
  fails; a member `package.<member>` fails while a non-member `package.<dep>` passes; a name with
  both a path and a registry lock entry counts as a member; a string `"2"` counts as optimised;
  the dotted, inline-table, quoted-key and nested-inline-table spellings of a forbidden setting
  fail; a compiler crate optimised only through an inline table (`[profile.dev.package]
  regalloc2 = { opt-level = 2 }`, today's `opt-profile.test.sh` "inline-ok") or a dotted key
  counts as covered. Mutation-confirmed: the PR shows at
  least three hand mutants of the policy function killed (for example dropping the test-over-dev
  rule, accepting `0`, skipping the member check).
- [ ] **Placement:** the test lives where it costs no new test binary and has `toml` already. The
  lead's expectation is a new module in arc-host's existing unit-test tree
  (`crates/arc-host/src/tests/`), next to the existing manifest/lockfile policy test in
  `primitives.rs`: arc-host owns the wasmtime/Cranelift dependency the policy is about, `toml` is
  already its dependency, and a module in the lib test binary adds no link step (a
  `tests/*.rs` integration binary would link wasmtime again). The implementer may choose
  otherwise with a reason in the PR. The policy code is `#[cfg(test)]` only; no production code.
  Reusing existing test helpers (e.g. `workspace_root` in `crates/arc-host/src/tests/mod.rs`)
  is preferred over copying them.

**B7 (c): gate-linux guest programs as files**
- [ ] The Perl supervisor and the guest Bash program live in their own files under
  `scripts/lib/` (names the implementer picks), with the header comments that describe their
  arguments and exit codes today. `scripts/gate-linux` no longer contains either body.
- [ ] `gate-linux` reads both files from its own directory on the host (beside the running
  `gate-linux`, as it already locates `lib/gate-lib.sh`, `gate-linux:89`), never from the commit
  being gated, so gating an older commit (one that predates these files) works. `test-gate-linux`
  covers this with a gated throwaway commit that has no copies of these files, and the PR shows a
  hand mutant that reads them from the gated checkout failing that case. If either file is
  missing or unreadable on the host, `gate-linux` fails before any `limactl` call, naming the
  file, with a non-zero exit and its usual final FAIL line.
- [ ] The host-EOF behaviour is unchanged: the guest's stdin is the fifo whose only writer is the
  host shell; when the host side dies (`kill -9`), the guest run stops and the lock is freed. The
  existing B14 cases in `test-gate-linux` (host killed, timeout) pass unchanged.
- [ ] Exit codes, the final result line, argument validation and the guest's refusals are
  unchanged; every existing `test-gate-linux` case passes without edits to its expectations.
- [ ] Both files pass a syntax check (`perl -c`, `bash -n`), and a script test that `gate test`
  runs performs that check (nothing runs one today, so add it, e.g. in `test-gate-linux`, which
  `git-env-isolation.test.sh` runs as a gate case). The supervisor file must work when its text is
  passed to `perl -e` (no `#!` line with switches that would change its meaning).
- [ ] Program text still reaches the guest without depending on the guest's checkout (the guest
  checkout is the gated commit). Passing it as arguments, as today, is fine.
- [ ] **Linux evidence:** if the Lima VM exists on this machine, `scripts/gate-linux <head-sha>`
  (default level) is run on the final head and its result line is in the PR; otherwise the PR says
  plainly that it was not run and why. (`test-gate-linux` with the fake `limactl` runs either way.)

**PLAN Follow-up: clean-targets waiter tests under load**
- [ ] The four waiter checks in `clean-targets.test.sh` (B7 (a) "hold dir removed while
  clean-targets runs", B7 (b) "clean-targets killed, hold dir kept", and the `kill -9` loop's two
  iterations over `CLEAN_TEST_HOLD`/`CLEAN_TEST_HOLD_RENAMED`) end as soon as the awaited event
  happens (the process exits, or `pgrep` no longer finds the waiter) and otherwise fail after a
  generous bound: at least 60 s and at most 120 s, well below the 600 s after which the
  `hold_pl` fixture processes exit by themselves (`clean-targets.test.sh:24`), so the bound, not
  the fixture's self-exit, decides a hung case. A passing run takes no longer than today. The
  failure messages state the new bound (no "5 s" left).
- [ ] The behaviour checked is unchanged: each case still fails if the waiter never ends (a hand
  mutant that keeps the waiter alive, e.g. ignoring the hold dir's removal, fails within the
  bound; the PR shows it).

**Budget**
- [ ] The script-test phase stays within about 150 s on this machine unloaded, and
  `clean-targets.test.sh` does not get slower (PLAN Follow-up). The PR reports the per-test times
  from `gate test`'s summary on the final head, before and after.
- [ ] Net line reduction over the touched files (scripts, tests, the new Rust test included);
  the PR states before/after line counts per file.

## Bounds
- clean-targets waiter checks: bounded by the new bound (60-120 s) per check, tested by the hand
  mutant above.
- Otherwise none.

## Validation rules for model output
n/a (no model output).

## Tests to add first
- The hostile-environment `git-env-isolation.test.sh` cases (fail with the gate-hook reset removed).
- The helper's direct test (fails if a family is dropped from the helper).
- The Rust fixture table for the profile policy (fails under the policy mutants above), then the
  real-repository case.
- The `test-gate-linux` older-commit case, if no existing case already gates a commit without
  the new files.

## Platform-specific tests
- `scripts/gate-linux` (B7 (c)): Linux guest, evidence: `scripts/gate-linux <head-sha>` if the
  Lima VM exists here, else stated as not run; `scripts/test-gate-linux` (fake limactl, macOS)
  always.

## Out of scope
- Any crate code except the new `#[cfg(test)]` profile-policy module (and, if it moves a shared
  helper such as `workspace_root`, the minimal `pub(crate)` change in arc-host's tests).
- Changing the profile policy itself, the compiler-stack pattern, the exempt list, or
  `Cargo.toml`'s profile.
- Splitting `clean-targets.test.sh` (only if the phase drifts over budget, which this slice
  should not cause).
- Pre-push hook robustness (PLAN Follow-up, separate tooling slice).
- `scripts/clean-targets` behaviour.

## Alternatives considered
n/a (not a one-way door).

## Spec review
`reviewer-spec` on `docs/slices/quality/06-scripts.md` at `ce52ce82780c42c4db1c9efb2a5c93b25e9c4ee5`:
0 blockers, 1 major, 9 minors (https://github.com/ofeksp/reasoning-cache/pull/124#issuecomment-7111804664).
All taken: M1 fixtures now cover nested inline tables, quoted keys and inline/dotted coverage,
and the nested-inline reporting change is called out; m1 string opt-levels pass as today; m2
member rule ("any entry without `source`"); m3 frozen docs exempt, `Cargo.toml` comment updated;
m4 `workspace_root` location; m5 every case must pass the hostile env, expectations unchanged;
m6 "filter expression occurs once"; m7 four waits, bound 60-120 s below `hold_pl`'s 600 s,
`pgrep` waits, messages; m8 a syntax check that `gate test` runs; m9 missing-file failure mode,
`gate-linux:89` precedent and the read-from-checkout mutant.

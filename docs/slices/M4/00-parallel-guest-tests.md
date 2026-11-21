# Slice 00: parallel guest-building arc-host tests (M4, pre-M4 infrastructure)

**Branch:** `m4/00-parallel-guest-tests` **Depends on:** none (main at 9dc4401)
**Reviewers:** rust, tests (review matrix approved by the user 2026-11-21; no spec or security
reviewer: no production behaviour changes)
**Source:** proposal B2 in `docs/orchestration-review.md`.

## Goal
The arc-host tests that build wasm guests run in parallel instead of one at a time, so
`scripts/gate test` and `gate full` get much faster, without weakening any assertion and without
hiding what the build and cargo-isolation tests exercise.

## Background (state on main)
- `.config/nextest.toml` puts almost every arc-host test in test group `guest-build`
  (`max-threads = 1`). nextest runs each test in its own process, so the `OnceLock` in
  `tests::guest()` (`crates/arc-host/src/tests/mod.rs`) builds once per *process*, not per run:
  every test calls `build_guest` into the shared `target/guests`, and one test's cargo can
  re-link a `.wasm` while another test reads it.
- `tests::function` builds with `build_function` into the shared `target/guests-fn` and work dir
  `target/guests-fn-work`; D35 already serialises builds sharing a target or work directory with a
  `flock`, held until the `.wasm` is read.
- `tests::isolation` runs real cold `build_function` builds in temp dirs (child processes, spy
  `cc`). `tests::build` exercises `build_guest` itself (command, env scrub, config overrides,
  timeout, relative paths), partly against the shared `target/guests`.
- CI (run 44887612090, Linux, 4 vCPU): test step 1,510 s, serial groups dispatch 488 s, function
  202 s, isolation 166 s. This Mac has 12 cores.

## Intended behaviour and bounds
1. **Fixture guests are built at most once per test run per package** (or per test, into a
   private target dir, if measurement shows that is as fast; the PR must justify the choice with
   numbers). A test that only *uses* a fixture guest never observes a `.wasm` that another test's
   cargo is writing: either the fixture is complete before any reader opens it (e.g. built under
   an exclusive file lock and published by an atomic rename or a stamp written after the build),
   or each writer has its own target dir. Concurrency must be safe across **processes** (nextest),
   not only threads. Plain `cargo test -p arc-host` (one process, many threads) must stay correct.
2. **Staleness is impossible:** if a guest's sources (`guests/**`, `wit/**`) or the toolchain
   change, the next run rebuilds; a stale fixture must never be served. If the mechanism uses a
   stamp/key, state in the PR what the key covers and why that is enough. Simplest acceptable
   answer: always invoke `build_guest` once per package per run under the lock (cargo decides
   freshness), and let later processes skip it only through a per-run marker.
3. **Build and isolation tests keep testing real builds.** `tests::isolation` keeps cold,
   isolated builds in their own temp dirs (no shared fixture, no prebuilt artifacts). `tests::build`
   tests that check `build_guest` behaviour (timeout, env scrub, config overrides, relative paths,
   failure paths) still run `build_guest` for real; if one of them writes into the shared
   `target/guests`, it moves to a private target dir or stays serialised with the fixture writer.
   `tests::function` tests that check target-dir/work-dir handling, the target lock, size caps or
   cold builds keep doing so for real.
4. **No assertion is weakened, removed or skipped.** Test names may move between modules only if
   needed; every existing test still runs under `scripts/gate test`. Count tests before and after
   (`cargo nextest list -p arc-host --all-features | wc -l`) and put both numbers in the PR.
5. **`max-threads = 1` goes away where it is no longer needed.** Any group that stays (e.g. heavy
   cold builds capped at 2–4 so they don't starve each other into the 3 × 60 s watchdog,
   `BuildOptions::timeout` 300 s or `RLIMIT_CPU` 240 s on a 4-vCPU Linux runner) must be justified
   in a comment in `.config/nextest.toml` with the reason and the measured numbers. The watchdog
   override stays.
6. **No production behaviour change.** Changes are in test code (`crates/arc-host/src/tests/**`,
   test-only helpers) and `.config/nextest.toml`. A production change is allowed only if it is
   strictly needed and test-neutral; justify it in the PR. Don't edit `scripts/gate` (another
   slice, B8, is changing it); if it is unavoidable, keep it minimal and say so in the PR.
7. **Linux and macOS.** Use only mechanisms that work on both (e.g. `flock` via an existing
   workspace dep such as `rustix` or `std::fs::File::lock` if the pinned toolchain has it stable;
   no new dependency unless essential, and then in `[workspace.dependencies]` and passing
   `cargo deny`). Note anything platform-specific in the PR.

## Acceptance criteria
- [ ] AC1: No arc-host test except those justified in AC4 is in a `max-threads = 1` group;
      `.config/nextest.toml` comments explain what remains and why.
- [ ] AC2: Fixture guests are built once per run (or into private dirs) and no reader can see a
      partially written `.wasm` across processes; a test shows the shared-fixture helper is safe
      under concurrent use from several **processes** (e.g. spawning the test binary N times or
      threads plus a lock-held check), and that it rebuilds when the source changes or the marker
      is from another run (whichever applies to the chosen design).
- [ ] AC3: `tests::isolation` and the cold-build/target-dir tests in `tests::function` and
      `tests::build` still run real builds in their own dirs; none reads a shared prebuilt fixture.
- [ ] AC4: Any remaining serial or capped group is justified by a measurement in a comment.
- [ ] AC5: Test count unchanged (or higher); no assertion removed or weakened.
- [ ] AC6: Timings in the PR description, measured on this Mac with the same commands before
      (main 9dc4401) and after: `cargo nextest run -p arc-host --all-features --locked`
      wall time, **cold** (after `rm -rf target/guests target/guests-fn target/guests-fn-work`
      and any new fixture dir; test binary already built) and **warm** (immediately repeated),
      plus one warm `scripts/gate test` total. Report nextest's slowest tests before/after.
- [ ] AC7: `scripts/gate test` passes; three consecutive warm and one cold arc-host nextest runs
      pass with no flake (report it).

## Tests to add first
- `arc_host::tests::<fixture module>::concurrent_fixture_users_*`: several processes (or the
  test binary re-invoked with a filter, as `tests::isolation` does with `isolation_child`) request
  the same fixture at once; all get identical, complete bytes that compile; the build ran once
  (or each writer used its own dir).
- `arc_host::tests::<fixture module>::*rebuilds*`: a changed source or a marker from another run
  causes a rebuild (if the design has a marker/stamp).

## Out of scope
- `scripts/gate` changes (B8), CI workflow changes (B1), the e2e binaries' own guest builds
  (unless they share the same helper trivially).
- Speeding up wasmtime compilation of components in tests.

# Slice 09: Linux test fixes and a local Linux gate (M4)

**Branch:** `m4/09-linux-test-fixes` **Depends on:** 08 (merged, main at d921103); touches only
`crates/arc-host`, `scripts/` and docs. Slice 03b runs in parallel in `crates/arc-build`: do
not edit `crates/arc-build`.
**Classification:** code; paper semantics or money: no; sandbox, generated code, network,
secrets, money or `unsafe`: yes (the `build_function` toolchain check and its tests, D40)
**Reviewers:** tests, rust, security (security slice: the types that ran keep a full round 2)
**Size:** well under 400 production lines: error text in `toolchain.rs` plus
`scripts/gate-linux` (shell, counted as production). Tests and docs excluded.
**Decision:** none new expected (D40 amended in place). If one is needed: D42 (re-check
`scripts/next-decision`; 03b holds D41).

## Goal
With GitHub Actions down, the first Linux run of `main` (Lima VM `ebpf`, Ubuntu 24.04 aarch64,
rustup 1.100.0, manager 2026-11-22) found three test failures and a umask problem. Make
`scripts/gate test` pass on Linux under both `umask 022` and Ubuntu's default `umask 002`
(toolchain fixed per the error's advice), make the toolchain check's refusal actionable, and
add `scripts/gate-linux` so any lead can produce Linux evidence for an exact SHA while Actions
is down.

## Paper reference
n/a (host build infrastructure and test tooling, D35/D40).

## Findings (manager's Linux run of main d921103)
1. `tests::isolation::isolation_parent_dir_config_never_reaches_the_build` and
   `isolation_user_cargo_home_config_never_reaches_the_build` fail on Linux: the isolation child
   passes the spy `cc` directory to `Toolchain::from_parts` (M4/08, 46f0c50), so the build's
   fixed `PATH` is the toolchain `bin` + the spy dir, without `/usr/bin`; gcc's `collect2` then
   reports "cannot find 'ld'" when linking build scripts.
2. `tests::function::build_function_memory_limit_stops_a_huge_build` (Linux-only) expects
   rustc's E0080 "tried to allocate more memory than available to compiler"; on aarch64 with
   1.100.0 rustc instead aborts with "rustc-LLVM ERROR: out of memory" (SIGABRT). The limit
   works; the assertion is too narrow.
3. Under `umask 002`: (a) the toolchain check refuses a normal rustup install as group-writable
   (correct, fail-closed per D40) with an error that doesn't say how to fix it; (b) arc-host
   tests that create directories with `tempfile::tempdir()` get `0775` and trip the owner/mode
   checks. (The same problem in `crates/arc-build` is 03b's, not this slice's.)
4. No scripted way to get Linux evidence for an exact SHA.

## Acceptance criteria
- [ ] **Isolation tests on Linux.** Both isolation tests pass on Linux and macOS and still prove
  what they proved: the spy `cc` and the planted config would be detected if they reached the
  build (mutation-confirmed: e.g. letting a parent `.cargo/config.toml` or the user
  `CARGO_HOME` config through makes the test fail). The fix is in the test (e.g. the spy
  directory also provides the linker the real compiler needs, such as a link to the system
  `ld`), not a relaxation of the production fixed `PATH`.
- [ ] **`ld` beside `cc` (production; lead's decision: document, don't change).** Production
  behaviour is unchanged. The default `cc` comes from `/usr/bin` or `/bin`, where the distro's
  `ld` lives too; a `cc` directory given through `Toolchain::from_parts` must provide whatever
  the compiler driver looks up on `PATH` (gcc finds `ld` via `PATH` unless its own libexec has
  one). D40 states this, and that a missing linker fails the build with the linker error; the
  `PATH` is never widened.
- [ ] **Memory-limit test.** `build_function_memory_limit_stops_a_huge_build` accepts exactly
  the two known rustc out-of-memory reports (E0080 "tried to allocate more memory than
  available to compiler"; "LLVM ERROR: out of memory" with the abort) and still fails on any
  other outcome (another error, another signal, a success), and still runs the control build
  that proves the source builds without the limit. A unit test of the classification (or an
  equivalent check) shows an unrelated crash log is rejected.
- [ ] **Actionable toolchain refusal.** When the toolchain check refuses a path as group or
  world writable (`ToolchainError::Writable`), the message names the offending path and tells
  the operator the fix (e.g. `chmod -R g-w,o-w <toolchain dir>`, noting that `umask 002`,
  Ubuntu's default, produces such installs). Same for `ForeignOwner` if a short fix exists.
  The check itself is unchanged (still fail-closed). Tested by asserting the message on a
  group-writable sysroot fixture.
- [ ] **arc-host tests are umask-independent.** Every arc-host test helper that creates a
  directory that is later owner/mode-checked creates it `0700` (e.g.
  `tempfile::Builder::permissions`) regardless of the process umask. Tests that deliberately
  create a writable directory to test the refusal keep doing so. `crates/arc-build` is
  excluded (03b).
- [ ] **`scripts/gate-linux [<ref>] [fast|test|full]`.** Defaults: ref `HEAD`, level `test`.
  Resolves the ref to a full SHA on the host, bundles it with `git bundle`, copies the bundle
  into the Lima instance (`LIMA_INSTANCE`, default `ebpf`), fetches and checks out that exact
  SHA (detached) in a checkout on the guest's native disk (default `~/src/reasoning-cache`,
  overridable; never a virtiofs mount), verifies the checked-out SHA, runs `scripts/gate
  <level>` there under `umask 022` (overridable, so `002` can be exercised) with the guest's
  `~/.cargo/env`, and prints a final line with PASS/FAIL, the level, the full SHA and
  `linux/<arch>`; its exit status is the gate's. It starts the VM only if it was stopped and
  stops it afterwards only in that case (also on failure or interrupt). It touches no guest
  state beyond that checkout and the bundle file (never the `shared/` mount or the eBPF setup)
  and refuses `live`. Local changes are discarded only inside that guest checkout.
  `scripts/gate-linux --help` documents usage; shellcheck-clean if shellcheck is available.
- [ ] **Docs.** `docs/ORCHESTRATION.md` (Gates and the "CI unavailable" paragraph) names
  `scripts/gate-linux <head-sha> test` as the Linux evidence for slices with Linux-only code
  while Actions is down, and notes the VM is aarch64 while CI is x86_64 (an arch-specific
  difference can still slip through). D40 mentions the `chmod -R g-w` fix for group-writable
  installs and the `ld` rule above. `docs/slices/TEMPLATE.md` "Platform-specific tests" names
  `scripts/gate-linux` as an evidence option.

## Bounds
- `scripts/gate-linux` runs a gate in a VM: bounded by the gate itself; no paid calls (`live`
  refused).

## Tests to add first
- `arc-host` toolchain test: group-writable sysroot fixture → `ToolchainError::Writable` whose
  `Display` contains the path and the `chmod` advice.
- `arc-host` memory-limit classification: both rustc OOM reports accepted; an unrelated log
  (e.g. a SIGSEGV or a different error) rejected.
- Test-helper umask independence: a helper-created directory is `0700` even when created under
  a permissive umask (if changing the umask in-process is too racy under the parallel runner,
  show it with `scripts/gate-linux` under `umask 002` and say so in the PR).

## Platform-specific tests
- The isolation tests, the memory-limit test and the whole suite: Linux evidence via
  `scripts/gate-linux <head-sha> test` (Lima `ebpf`, aarch64) under `umask 022`, plus one run
  under `umask 002` with a non-group-writable toolchain; macOS via `scripts/gate-pr <n> full`.

## Out of scope
- `crates/arc-build` (03b fixes its own umask issue).
- Relaxing the owner/mode checks or the fixed `PATH`.
- An x86_64 Linux run (no such VM; CI when it returns).
- Installing anything new in the VM beyond what the manager installed.

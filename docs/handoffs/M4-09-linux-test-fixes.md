# Handoff: M4 / 09 Linux test fixes and a local Linux gate (2026-11-22)

**From:** M4 lead (subagent, slice 09) **To:** next lead (via manager)

## Done
- 09: first Linux run of `main` (Lima VM `ebpf`, Ubuntu 24.04 aarch64) made green for
  arc-host; `scripts/gate-linux` added. PR #83, merged with this handoff. Spec:
  `docs/slices/M4/09-linux-test-fixes.md`. No new decision; D40 amended in place.
- Isolation tests: the spy `cc` directory also links the system `ld` (gcc's collect2 finds
  `ld` via `PATH`); production fixed `PATH` unchanged. D40 now states the rule: a `cc`
  directory given via `Toolchain::from_parts` must provide what the compiler driver looks up
  on `PATH`; a missing linker fails the build, the `PATH` is never widened.
- Memory-limit test: accepts only rustc's E0080 or "LLVM ERROR: out of memory" with SIGABRT
  (aarch64/1.100.0 reports the latter); unit-tested classifier; control build kept.
- `ToolchainError::Writable` names the path and a shell-quoted `chmod -R g-w,o-w` fix and
  mentions `umask 002`; the check is unchanged (fail-closed).
- arc-host test helpers create `0700` directories regardless of umask.
- `scripts/gate-linux [<ref>] [fast|test|full]`: bundles the exact SHA into the VM, checks it
  out in a checkout it created itself (marker `.git/gate-linux-checkout`; `GATE_LINUX_ADOPT=1`
  adopts an existing git checkout), holds a guest `flock` (`~/.cache/gate-linux.lock`) across
  checkout, gate and a post-gate HEAD/clean check, prints `gate-linux: PASS|FAIL <level> <sha>
  linux/<arch>`; starts/stops the VM only if it was stopped (and only if the lock is free).

## Review
- Round 1 (tests, rust, security): 2 majors, both in `gate-linux` and raised by all three:
  non-repo checkout dir could be `git clean`ed (reproduced: data loss under `~/src`), and no
  lock on the shared guest checkout (false PASS under concurrent runs). Fixed in 4c9aa57 with
  the minors (quote-safe chmod advice, FAIL line on host setup failure, instance-name charset,
  fsmonitor off, hooked checkouts refused).
- Round 2 (all three, security slice): both majors confirmed fixed; minors only (the lock fd
  inherited by the gate's processes, a failed VM start left running, narrow hook detection,
  no committed test for the script, interrupt wording). Fixed in one lead-checked cleanup
  push (9b7e000): gate runs with the lock fd closed, `flock -w` (`GATE_LINUX_LOCK_WAIT`,
  default 1800 s), stop unless the lock is positively held, guest git uses an empty
  script-owned hooks dir, and `scripts/test-gate-linux` (fake `limactl` + fake guest, 39
  checks, not wired into `scripts/gate`). Security sign-off: yes.
- Accepted residuals: `chmod -R` advice can't fix a writable symlink target outside the
  sysroot (text only); `ld` in an operator-given `cc` dir is not owner/mode-checked.

## Open / for later
- **umask 002 outside arc-host**: under Ubuntu's default umask, arc-llm (32) and arc-embed (2)
  tests fail on owner/mode checks of temp dirs (arc-build's 4 were 03b's). Needs a small
  follow-up slice (same `tempfile::Builder::permissions(0o700)` pattern). Until then run
  Linux gates under `umask 022` (the `gate-linux` default).
- `gate-linux full` needs cargo-deny and gitleaks in the guest (not installed); use `test`.
- Residual: a run still bundling/copying (before it takes the lock) can see another run stop
  the VM; documented.
- aarch64 VM vs CI's x86_64: arch-specific differences can still slip through until CI returns.
- shellcheck not installed on host or guest; the script was not shellchecked.

## Gotchas
- Lima shared folders change ownership/modes: keep checkouts on the guest's native disk.
- The guest toolchain must not be group-writable (`chmod -R g-w ~/.rustup ~/.cargo`).

## Resume
```sh
scripts/gate-linux HEAD test     # Linux evidence for an exact SHA (VM `ebpf`)
cargo nextest run -p arc-host
```

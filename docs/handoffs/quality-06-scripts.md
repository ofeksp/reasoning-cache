# Handoff: quality / 06-scripts (2026-11-24)

**Done:** quality/06 (one env reset `scripts/lib/env-reset.sh`; opt-profile policy as the Rust
test `crates/arc-host/src/tests/opt_profile.rs`; `gate-linux` guest programs in
`scripts/lib/gate-linux-{supervisor.pl,guest.sh}`; clean-targets waiter checks follow the helper
by PID with a 90 s bound), PR #124 (merged with this handoff). Decisions: none.

## Next
1. Proposed deferral (manager to record): `opt_profile.rs` member check misses a profile key written
   as a URL-form package ID spec (`"path+file:///...#0.1.0"`); pre-existing in the AWK checker;
   reviewer-tests round 2, comment 7115319825. Target: the next tooling slice that touches
   repository policy tests.
2. Script-test phase was 183 s on the final head under load (budget ~150 s); `clean-targets.test.sh`
   133 s. Split it if an unloaded run stays over budget (existing PLAN Follow-up).

## Gotchas
- A hand mutant of `scripts/clean-targets` that removed the waiter's end conditions leaked an
  orphan perl process; the old machine-wide `pgrep -f wt/...` suffix match in other gates' copies
  of the test saw it and failed #121/#123 merge gates. Tests now scope to their own PIDs and the
  EXIT trap kills `$t/wt/` leftovers, but mutants of shared scripts must still clean up.
- `gate-linux` reads its programs from beside itself on the host, never from the gated commit.
- New variable families for the reset go in `env-reset.sh` only; `git-env-isolation.test.sh`
  runs every case with one hostile variable per family.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host opt_profile
scripts/test-gate-linux
```

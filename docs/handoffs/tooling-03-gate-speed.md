# Handoff: tooling / 03 gate speed (2026-11-23)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** tooling/03 gate speed, PR #113 (merged with this handoff). Decisions: none (owner
decisions O1 (d), O2 (a), O3 keep are recorded in the spec).

## Next
1. Merge it with `scripts/merge-pr --update 113 <sha>`: the first real use of `--update`.
2. Follow-ups proposed to the manager (PR #113 triage comment 7100384414 and this handoff):
   - A3 script phase missed (median 162 s under load, 148.5 s over all 9 runs, target 150 s): the
     long pole is `clean-targets.test.sh` (~110 s, real cargo builds) and its A14 rerun. Split it
     (lead's decision per the spec: accept the miss, follow-up slice).
   - prek passes the pre-push hook only the first pushed ref and skips files missing from the
     working tree, so the pre-push gate can be dodged today independent of this slice; and the
     `gate-test` hook's `files` filter skips non-Rust pushes (Codex 2). A tooling slice on hook
     robustness.
   - Linux evidence for the script pool / run-in-group (`ps`, perl `setpgrp`, bash 5): see Gotchas.
3. Candidates if the gate grows slow again (spec "Out of scope"): arc-build out of the serial
   `function-build` group (B4, measured -26 s warm, not attempted), `tests::dispatch` module reuse,
   the 10 s `source_gate` nesting test, wasmtime `parallel-compilation`.

## Gotchas
- The biggest win was one profile setting: Cranelift/wasmtime at opt-level 0 in tests. A wasmtime
  bump that adds a compiler crate is caught by `scripts/lib/check-opt-profile`.
- The Lima VM has 3 GB free against its 5 GB floor, so `scripts/gate-linux` refused this slice
  before building; nobody deleted anything shared there. Free space (manager) and rerun
  `scripts/gate-linux <head> test` for the script pool.
- Reviewers must never `pkill` by pattern on this shared machine: round 1's reviewer-rust did and
  may have killed other sessions' script-test supervisors (exit 143, "run-in-group: got SIGTERM").
- The pre-push skip for `merge-pr --update` is an accident guard, not a defence against a
  same-user forger; `gate full` on the exact head before the merge is the guarantee.

## Resume
```sh
git fetch origin && git switch --detach origin/main
scripts/gate test
```

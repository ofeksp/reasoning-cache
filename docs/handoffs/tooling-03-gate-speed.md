# Handoff: tooling / 03 gate speed (2026-11-23)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** tooling/03 gate speed, PR #113 (merged with this handoff). Decisions: none (owner
decisions O1 (d), O2 (a), O3 keep are recorded in the spec).

## Next
1. Merge it with `scripts/merge-pr --update 113 <sha>`: the first real use of `--update`.
2. Follow-ups proposed to the manager (PR #113 triage comment 7100384414 and this handoff):
   - A3 script phase: met on the final head (136 s in the cold `gate-pr full`, 9.7 min total), but
     it ran 148-189 s under load earlier; `clean-targets.test.sh` (~110 s, real cargo builds) and
     its A14 rerun are the long pole. Split it if the phase drifts past 150 s.
   - reviewer-tests' r4 minor (comment 7103998762): A14's sentinel covers only
     `GATE_SCRIPT_FAILED_DIR`, so the per-test variable clearing is untested (the pool's central
     strip is mutation-tested). Apply the patch in that comment in the next tooling slice.
   - prek passes the pre-push hook only the first pushed ref and skips files missing from the
     working tree, so the pre-push gate can be dodged today independent of this slice; and the
     `gate-test` hook's `files` filter skips non-Rust pushes (Codex 2). A tooling slice on hook
     robustness.
3. Candidates if the gate grows slow again (spec "Out of scope"): arc-build out of the serial
   `function-build` group (B4, measured -26 s warm, not attempted), `tests::dispatch` module reuse,
   the 10 s `source_gate` nesting test, wasmtime `parallel-compilation`.

## Gotchas
- Script tests must be hermetic against everything gate, gate-pr, merge-pr and the pre-push hook
  export: the first `merge-pr --update` failed because gate-pr's `GATE_SCRIPT_FAILED_DIR` reached a
  test's inner fake gate. `gate test` cannot catch this class; only a `gate-pr` run does. The pool
  now strips `GATE_*`, `MERGE_PR_*`, `PRE_COMMIT_*`, `PRE_PUSH_*` and the cargo target variables.
- The biggest win was one profile setting: Cranelift/wasmtime at opt-level 0 in tests. A wasmtime
  bump that adds a compiler crate is caught by `scripts/lib/check-opt-profile`.
- The Lima VM ran short of disk (3 GB free, 5 GB floor) during this slice; the manager freed it and
  `gate-linux test` passed on 1237df2.
- Reviewers must never `pkill` by pattern on this shared machine: round 1's reviewer-rust did and
  may have killed other sessions' script-test supervisors (exit 143, "run-in-group: got SIGTERM").
- The pre-push skip for `merge-pr --update` is an accident guard, not a defence against a
  same-user forger; `gate full` on the exact head before the merge is the guarantee.

## Resume
```sh
git fetch origin && git switch --detach origin/main
scripts/gate test
```

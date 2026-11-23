# Brief: tooling slice 03, gate speed (for independent design drafts)

Read `docs/ORCHESTRATION.md` (Gates), `scripts/gate`, `scripts/gate-pr`, `scripts/merge-pr`,
`scripts/pre-push-gate`, `scripts/lib/gate-lib.sh`, `.config/nextest.toml`.

## Problem
A merge costs ~25-37 min of wall time on one 12-core Mac shared by several agent sessions (2
machine-wide gate slots, 6 build jobs / 6 test threads each): the lead's last push runs the
pre-push `scripts/gate test` in its worktree (warm, incremental), then `scripts/merge-pr` runs
`scripts/gate full` on the same head in a fresh throwaway worktree with a fresh `target/` (cold,
`CARGO_INCREMENTAL=0`; owner decision 2026-11-23: no shared target, so no other PR's build output
can reach a merge result).

## Measured (2026-11-23, origin/main 90b07fe, load average 4-9 from other sessions)
Cold `gate full`, per phase (s): fmt 0.4, clippy 29.7, clippy guests 8.4, machete 0.1, clippy
x86_64-linux cross-check 29.2, test build 28.7, nextest (non-e2e, 1171 tests) 566.8, doctests 3.9,
arc-host featureless doctest (D26) 14.8, script tests 378 (git-env-isolation 215, clean-targets 99,
wait-pr 19, gate-slots 12, others < 10 each), e2e (31 tests) 257, cargo-deny x3 2.7, gitleaks
0.8, release build 65. Total 1386 s (23 min). Warm (no change): nextest 438, e2e 244.
- nextest wall = the serial `function-build` test group chain (implement 197 + driver 183 + root
  84 + arc-host tests::function 91 s of test time). Sum of test times 1403 s.
- Cranelift/wasmtime are compiled at opt-level 0 in the test profile. Experiment: opt-level 2 for
  cranelift-*, regalloc2, wasmtime, wasmtime-environ, wasmtime-internal-{cranelift,core},
  wasmparser, gimli, object: +29 s one-off rebuild, nextest 438 → 151 s, sum of test times
  1097 → 382 s, e2e 244 → 208 s, all tests pass.
- e2e: arc-host `e2e_gsm8k` 7 tests × ~24.5 s, each builds the same 3 guest sources cold
  (per-source target dirs, no memo), serially (function-build group).
- Script tests run serially; run in parallel (except git-env-isolation) they pass, wall 91 s
  (clean-targets is the long pole) vs 163 s serial. git-env-isolation reruns every other script
  test with GIT_DIR and cargo target variables pointed at sentinels (A14 guard).
- Script tests leak processes (4 alive 10-15 h, stub `cargo nextest` loops of gate-slots.test.sh
  spinning on a deleted dir): cleanup kills only direct children, then deletes the dir.
- wasmtime is code-generated 3 times per gate (test, featureless arc-host doctest, release) and
  checked twice (clippy, Linux cross-check). `cargo test --workspace --doc --features
  arc-embed/onnx` resolves the same deps as `--all-features` minus arc-host's test-support: 5 s
  warm, no rebuild.

## Questions for the draft
1. A ranked plan (savings, risk, coverage cost) to bring a merge (pre-push `test` + merge-pr
   `full`) under ~12 min without weakening what the merge gate proves.
2. The duplicate run: pre-push `gate test` then merge-pr `gate full` on the same tree. Options and
   their guarantee changes (keep both; let the approval push run only `fast` with merge-pr as
   backstop; let merge-pr skip `test` phases given some evidence; other). Which evidence would
   be trustworthy, and what does the clean-checkout run catch that the worktree run cannot?
3. A shared dependency cache for cold merge gates (sccache, or a read-only prebuilt
   registry-deps target keyed by Cargo.lock + toolchain + profile, cloned per run): does it bring
   back the cross-PR contamination risk the owner removed? Is it worth it once tests are faster?
4. Anything in the measurements above that looks wrong or missing.

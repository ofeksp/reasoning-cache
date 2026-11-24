# Handoff: M4 / 15b Phase 3/4 checks, preflight and D56 (2026-11-24)

**Done:** 15b, PR #143 (merged with this handoff). Decisions: D57 (f) onward (`proposed
(M4/15b)`); D37, D41 d, D44 c/d/i, D56 (now implemented) and D58 c amended. Triage group 2
(C10, C12, C13, C9, C8, spec m1, optional C11 and C7) and C16 closed; the two `docs/PLAN.md`
Follow-ups rows from slice 16 (key-directory refusal with accessor, D58 c; shared
control-character escaping) are done and can be removed by the manager. The M4 cleanup slice
(15a + 15b + 16) is complete.

## Next
1. M5 prompt tuning: the Phase 3 "no whole-problem parameter" rule is a prompt line plus a
   slots-only/multi-sentence heuristic (D57 f); abbreviations (`Mr. Lee`) are a known false
   re-ask. Re-check against real B output in the first live run.
2. M5 `e2e_mvp`: D56 means Stage 2 makes no J call when T recovers the Phase 3 values, so a
   root that ignores its parameters is still not caught by Stage 2 (M4 report risk 2); the
   variants in `e2e_mvp` remain the real test.
3. Builder-written `expected_output` now reaches J as the root's Phase 5 reference (capped,
   escaped, data section only; the golden label stays the final check). Watch for it in live
   runs.

## Gotchas
- `Builder::plan` takes `&Isolation`, and `validate::isolation` takes the config; the store
  loader keeps the plain Phase 3 check (no isolated input is saved), but the parameter-count cap
  applies at load.
- The store-vs-key check is one public arc-build function (`StoreKey::check_store_dir`) that the
  CLI calls; it refuses any `..` in a store path, and walks the key directory's ancestors by
  `statat` from its handle (search permission only, at most 256 levels).
- arc-cli's committed build fixtures were regenerated (10 → 9 files; demo `spent` $0.014000).
  Any request change in arc-build needs the ignored generator in
  `crates/arc-cli/src/build/tests/fixtures.rs` (scripted fake, no paid call).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build -p arc-cli
```

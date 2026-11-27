# Handoff: M5 / 08f1 serve log store (2026-11-27)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 08f1, PR #223 (merged with this handoff). Decisions: D67 (e), part 1 (08f2 completes
it).

**Peak context:** implementer r1 242k, r2 ~263k (resumed once), r3 259k; first lead ~255k
(interim handoff), replacement lead ~130k.

## Next
1. **08f2** (spec "### 08f", 08f2 bullet): the record through `serve()`. Build records with
   `LogRecord::new`, `insert`, `insert_raw`; pass `client.may_contain_secret` through
   `ServeLog::with_secret_scan`; scores under `SCORES_FIELD`, rounded to 4 decimals (spec
   amended); digest `StoreKey::question_digest`. `LogError` is neither `Clone` nor `PartialEq`
   while `Served` derives both: the brief chooses the return shape. Cost fix may use
   `arc-build` `cost.rs` and `phases.rs` (09a merged). `crates/arc-serve/src/render.rs` belongs
   to 09c (PR #225): don't touch it. Input bounds: strings over 64 KiB and containers over 4,096
   members are dropped whole and listed in `cut`, so 4,096 scores fit, 4,097 would not.
2. **08g**: G5 calls `check_store_path` twice, before any write (read-only, on the absent
   default paths) and again after the log directory exists (identity comparison). Also Codex
   spec B4 (calibration ACLs) and M8 (S text without an answer line), from the manager.
3. Follow-up row in PLAN.md (this PR): macOS ACLs, inherited entries included, on the key dir,
   ledger and serve log.

## Gotchas
- Implementers end their turn with `gate test` in the background unless the brief insists on
  waiting; r3 waited.
- The writer API invites "handle any input" findings round after round; the bounded-input
  amendment (ce06516) is the answer, not cleverer streaming. Same for modes: no repair, ever.
- `scripts/mutants 223` runs the whole arc-serve suite per mutant (~147 s each on a loaded
  machine); run cargo-mutants directly with `--jobs 1` on the log/key tests instead.
- `gate-linux test` fails on aarch64 (gemm-f16 Follow-up): Linux evidence is `gate-linux linux`
  plus the targeted `log::` and `store::key` tests in the VM at umask 022 and 002.
- `arc-host tests::watchdog::completion_after_deadline_before_next_poll_terminates` flaked once
  in r3's gate test (passed on re-run).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-serve log
```

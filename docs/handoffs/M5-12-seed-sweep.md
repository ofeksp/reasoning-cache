# Handoff: M5 / 12 seed sweep (2026-11-27)

**Done:** M5/12 seed sweep, PR #251 (merged with this handoff). Decisions: D71. 15 seeds in
`demo/seeds/`, `scripts/showcase --demo-dir` with S's answer as the golden, `scripts/seed-sweep`
(runner, `report`, `cost`). Worst case $9.00 per seed, **$135.00 for the 15**; expected about
$3-7.

**Peak context:** implementer r1 281k, r1a 275k (handed off), r1b 265k, r2 282k, r3 284k;
first lead about 255k (interim hand-off after round 1), replacement lead about 140k.

## Review
- Round 1 at `ae9825c` (tests, security, Codex): triage comment 7224438229, fixed by r2.
- Round 2 at `26b9f67` (tests, security, Codex `--since ae9825c`): triage comment 7226065705,
  rows 1-8 fixed by r3 in `8f99e23` (snapshot checks with the sweep's admitted worst case,
  `golden refused` seed result, signal after a child wait, absolute `HOME`, per-seed costs by
  prefix, tests). Security confirmed the row-3 prefix accounting neither under-counts nor
  matches other runs. Spec amended at `58c8dcb` (manager's row-7 decision; explicit `--replay`).
- r3's pre-ready Codex (comment 7226823327) was triaged by the lead (comment on the PR): all
  deferred or dismissed, see Next 2.

## Next
1. The manager's live sweep (the approval request has the exact command).
2. Follow-ups, After MVP (hardening freeze): round-1 rows 10 (FIFO/oversized `caps.env` or
   `variants.tsv` under `--check`), 25 (SIGKILL/SIGHUP of the sweep orphans the showcase), 28
   (URLs and bidi characters in summary.md); round-2 rows 10 (damaged `run_id_prefix` in a
   record), 11 (grace-timing test), 12 (`RecursionError` on a deeply nested ledger line), 13
   (key reaches `--check` and git helpers); r3 Codex B1 (a cap shift committed during the
   showcase's start that keeps the admitted total: pass the seven admitted caps and compare
   them before any paid step), M2 (a signal as a variant solve's wait returns drops that
   solve's row from the per-variant breakdown), M3 (a snapshot refusal leaves `--out`), m5
   (`HOME` unset with an absolute `XDG_STATE_HOME` is refused). Also: `arc serve
   --record-fixtures` records only `demo/showcase` variants (D69 b), so seed serves are not
   recorded (`SERVE_RECORD=off`, B1g); widening it is a Rust change.

## Gotchas
- `python3 -I` puts no script dir on `sys.path`, and imports write `__pycache__` unless
  bytecode is off (a `.pyc` was committed once; now gitignored).
- Implementers end their turn while their own background jobs run; brief them to wait.
- `scripts/ci-usage` did not finish within 170 s on 2026-11-27.

## Resume
```sh
git fetch origin && git switch --detach origin/main
scripts/tests/seed-sweep.test.sh && scripts/tests/sweep-report.test.sh && scripts/tests/seeds.test.sh
```

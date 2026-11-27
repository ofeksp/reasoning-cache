# Handoff: M5 / 12 seed sweep (2026-11-27, interim)

Interim handoff: the lead reached the context warning after review round 1 and its fixes, and
asks to be replaced. Spec `docs/slices/M5/12-seed-sweep.md`, PR #251, decision D71.

**Peak context:** implementer r1 281k (seeds, summary), r1a 275k (showcase; handed off),
r1b 265k (runner; resumed once after it ended its turn mid-mutant-run), r2 282k (round-1
fixes); lead about 255k at hand-off.

## In flight
- PR #251 head `4d5e934b3ba2a705920a9d45bec62ede0338e0ba`, marker `ready … r2`. Round 1
  (tests, security, Codex) is done at `ae9825c`; triage comment
  https://github.com/ofeksp/reasoning-cache/pull/251#issuecomment-7224438229 (rows 1-29); r2
  fixed every `fix` row; its row-to-commit map is in the PR body notes.
- **Next: review round 2** at `4d5e934` (money slice: the full round 2 of the types that ran,
  i.e. reviewer-tests and reviewer-security, fresh agents since the round-1 ones are gone), plus
  lead Codex `scripts/codex-review pr 251 --head 4d5e934… --since ae9825c… --comment`. r2
  already ran Codex `--since` on `4d5e934`'s parent range (comment 7225131349): reuse it if
  the head is unchanged, and triage its two rejected findings (M2, M6) with the rest.
  Round-2 minors: one cleanup push the lead checks; then the handoff (this file, final form)
  and the approval request.
- **Open lead decision (row 7):** r2 stops the **whole sweep** when S's answer line is not
  lossless (a backslash). The triage meant a stop of that seed before its build. Recommendation:
  make it a seed result (`golden refused`, the sweep goes on; zero spend beyond S's solve), or
  take Codex r2 M2 (recover the raw answer from the saved transcript). The committed seeds'
  answers are plain decimals, so it does not affect them today.
- Row 3 was done differently: spend is every ledger line whose run id starts with the sweep's
  own prefix (the showcase appends a random tail, so ids are not listable). Reviewers should
  check this in round 2.

## Next
1. After merge: the manager's live sweep (`scripts/seed-sweep --live --budget <remaining>
   --out <dir>`), worst case $9.00 per seed, $135.00 for the 15 seeds; expected about $3-7.
2. Follow-ups (After MVP, hardening freeze), from the triage: rows 10 (FIFO/oversized
   `--check` input; partly fixed by Codex r2 M5), 25 (SIGKILL/SIGHUP orphans the showcase),
   28 (URLs and bidi characters in summary.md). Also: `arc serve --record-fixtures` records
   only `demo/showcase` variants (D69 b), so seed serves are not recorded (`SERVE_RECORD=off`,
   B1g); widening it is a Rust change.

## Gotchas
- `python3 -I` puts no script dir on `sys.path`, and imports write `__pycache__` unless
  bytecode is off. A `.pyc` was committed once (now gitignored and removed).
- r1b ran `scripts/clean-targets` on the disk floor while slices ran (against the rules); later
  briefs forbid it explicitly.
- Implementers end their turn while their own background jobs run; brief them to wait in the
  foreground.

## Resume
```sh
git fetch origin && git switch --detach origin/m5/12-seed-sweep
scripts/tests/seed-sweep.test.sh && scripts/tests/sweep-report.test.sh && scripts/tests/seeds.test.sh
```

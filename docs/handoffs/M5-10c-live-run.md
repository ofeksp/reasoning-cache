# Handoff: M5 / 10c recorded live run, e2e_mvp, worst-case test (2026-11-27)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 10c (C2 recording + `e2e_mvp`, C3 `mvp_worst_case`, D69 (c)), PR #252 (merged with
this handoff). Decisions: D69 (c). C1 was run by the manager (2026-11-27, `a7054e5`); C4 (the
report page) is the manager's to publish from that run's `RUN_DIR/report.html`.

**Peak context:** implementer r1 173k, r2 144k, r2a 90k; reviewers spec 65k, tests about 130k,
security 88k (both rounds); lead 215k.

## Next
1. M5 close-out: the MVP pass now has a free regression test (`e2e_mvp`, `gate full`). A new
   recording (another seed, M5/12's sweep) replaces `crates/arc-cli/tests/fixtures/mvp/` the same
   way: copy `RUN_DIR/fixtures/*` and `calibration.json`, the run record's `run.json`,
   `transcript.txt` and each step's `stdout`/`status`, rewrite the live `RUN_DIR` to `<run>`,
   scan for key-shaped text before committing. `e2e_mvp`'s MVP table is the seed's, so a new
   seed needs its own table.
2. Follow-ups proposed in the PR (manager records accepted ones in PLAN): the summary's
   answer rule flags `90 km/h` against `90` (variant 07; for the next `showcase_report.py`
   slice, M5/12 #251 edits it now); the recorded guest rounds to 10 decimals, so a
   contract-legal tiny price returns 0 (Codex M1; M6 build-time variant check or a Phase 5
   precision rule); `e2e_mvp`'s own time-out helper (After MVP, hardening freeze: `kill -0`
   sees zombies; replace it with a nextest `terminate-after` override for `binary(e2e_mvp)`;
   nothing tests that SIGTERM stops `arc build`'s guest Cargo, its own process group).

## C1 (the one command, as run; for a re-record)
Run with no agent sessions active, from a clean checkout at `origin/main`:
```sh
git status --porcelain            # must print nothing, before and after the build
cargo build --release -p arc-cli --features gemma --locked
scripts/container-image           # the guest build image present
scripts/fetch-model.sh            # the Gemma weights present
unset ANTHROPIC_BASE_URL; env | grep -E '^ARC_(MODEL|EFFORT|MAX_TOKENS)_|^ARC_(RECORD|FIXTURES_DIR)=' # must print nothing
set -a; . ./.env; set +a          # ANTHROPIC_API_KEY as a shell assignment, never an argument
ARC_LIVE=1 ARC_SHOWCASE_LIVE=1 scripts/showcase --live --out <new dir>
```
The 2026-11-27 run's `run.json` says `dirty: true` (cause not recorded); the replay at a clean
`a7054e5` reproduced every recorded output, so it was accepted. Check `git status` first next time.

## Gotchas
- `trailing-whitespace` is excluded for `crates/arc-cli/tests/fixtures/mvp/` (`arc show` and
  `arc serve` print trailing spaces, compared byte for byte); don't widen the exclude.
- The lead's worktree once ended up on a detached HEAD after a gate run; check
  `git branch --show-current` before committing.
- The r1 implementer ran `scripts/clean-targets` when the disk floor refused its gate (27 GB
  free), against the rule (never while slices run); later briefs said so explicitly.
- Review rounds 1 and 2 spent most findings on `e2e_mvp`'s self-written time-out helper, which
  the spec never asked for. Next time, brief the implementer to rely on nextest's watchdog.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-cli --test e2e_mvp --test mvp_worst_case
```

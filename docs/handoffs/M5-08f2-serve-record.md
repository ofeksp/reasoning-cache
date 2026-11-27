# Handoff: M5 / 08f2 serve record (2026-11-27)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 08f2, PR #226 (merged with this handoff). Decisions: D67 (e) part 2 (D67 complete
through e; f is 08g).

**Peak context:** implementer r1 286k (handed off at the threshold), r2 (r1's successor,
token renamed from `r1b`) 186k, r3 267k, r4 163k, r5 97k (umask-002 test fixtures); lead ~220k (08f1 finish and 08f2).

## Next
1. **08g** (spec "### 08g", G5 and the rest), building on this PR:
   - `serve()` returns `Serving { result, trace, log: Logged }`; a logging session is
     `ServeEnv.log: Some(LogSetting { log, raw })`; print `Logged::Failed(LogError)` on stderr
     (F4). `error_record` builds the record of an error outside `serve()`.
   - G5: `check_store_path` twice, before any write (read-only, on the absent default paths)
     and again after the log directory exists. A logging session already refuses an
     overlapping store at open, and binds relative log and store paths to absolute ones once.
   - `Serving.trace` and `Fallback` (`detail`, `differences`) hold raw text and derive `Debug`:
     never print them outside `--log-raw-question` (security i1, A16).
   - The new arc-llm scan (without the "not JSON and has a backslash" verdict): switch the
     log's extra scan to it; test `a_raw_question_with_a_backslash_loses_its_raw_part_today`
     pins today's behaviour and must flip (A17).
2. Follow-ups proposed in the PR for the manager: A7 (`s_model` absent when S's reply exceeds
   its estimate; needs an arc-llm error change).

## Gotchas
- `scripts/mark-ready` accepts only `r<digits>` tokens while `wait-pr` accepts `r1b`: name a
  hand-off successor's token `r2`, not `r1b`.
- Reported cost may be over the guard's charge (the estimate), never under: Codex keeps
  raising over-reports as blockers; they are dismissed by F1's wording (triage rows A3, C1).
- Tests that create store or ledger directories must make them private: use
  `tests::private_tempdir()` in arc-serve (r5), never bare `tempfile::tempdir()`, which is
  0777 minus the umask; 7 arc-serve tests from 08e2 failed under umask 002 on main until r5.
- arc-host tests `completion_after_deadline_before_next_poll_terminates` and
  `b3_a_lock_wait_ends_when_the_build_is_cancelled` flaked once each (timing).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-serve
```

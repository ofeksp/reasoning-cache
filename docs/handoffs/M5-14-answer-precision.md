# Handoff: M5 / 14 no premature rounding in cached functions (2026-11-28)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 14 (spec `docs/slices/M5/14-answer-precision.md`, criteria P1-P9 with round-1 and
round-2 amendments), PR #263 (merged with this handoff). Decisions: D73.

**Peak context:** implementer r1 250k (handed off), r1a 155k, r2 276k (handed off; gate refused
by the disk floor), r2a 153k, r3 234k; lead about 230k.

## Next
1. **Re-record before merge (manager):** the MVP showcase (`crates/arc-cli/tests/fixtures/mvp/`)
   is stale (new Phase 4, Phase 5 and J prompts) and the Q6 recording
   (`crates/arc-build/tests/fixtures/q6_spike/`) was deleted, as 13b did, so `q6_spike_replay`
   skips until it is re-recorded. Both land on this branch. The new recording should no longer
   round in helpers (P3 refuses it), which also covers 13c's deferred Codex r4a #2 (the recorded
   root's 1e9 rounding: `.round()` in a non-exempt root is refused).
2. **Live sweep 3** (after 13c and 14): watch for (i) builds failing on `precision` feedback
   (P3's known false refusals: a scale-up inside a divisor, `(x * 100.0 / size).floor()`); (ii)
   J failing exact helpers where S displays rounded values (P5 should pass them); (iii) the
   report's `rounding` rows, which now need S to show a nonzero decimal digit.
3. Follow-ups (deferred in the triage comments, for `docs/PLAN.md`):
   - P3's known misses (D73 list: `mul_add`, split factors, `ops::Mul::mul`,
     `f64::from(100u8)`, `fract`, `String::from(format!(..)).parse()`,
     `(x / (1.0 / 100.0)).floor()`, `(x / 0.1f64.powi(2)).floor()`, rule (c) in unparsed macro
     tokens): M6's build-time variant check.
   - After MVP (hardening freeze): raw-token heuristics in `matches!` guards (Codex r2 M3, M4);
     the nesting-limit message for ~100 top-level functions (security r2-m2).
   - Accepted residual: the phrase rule over-matches (`places`, `cents` as ordinary words exempt
     the root from P3; Codex r3 blocker, rejected): that is today's behaviour, and narrowing it
     would leave J's P5 exception on for roots of questions that ask a precision.

## Gotchas
- `q6_spike_replay` is not an `e2e*` binary: `gate test` replays the Q6 recording, so any prompt
  change breaks `gate test`, not only `gate full`.
- The synthetic CLI build recording (`crates/arc-cli/tests/fixtures/build/`) records the J
  request: regenerate it with its fake generator (`regenerate_the_committed_build_fixtures`)
  after any Phase 5 or J prompt/request change.
- Mutation runs on `precision.rs` take an hour or more; scope them (`MUTANTS_ONLY`).
- Disk: three finished implementer `target/`s were 19 GB; the lead deleted its own finished
  implementers' targets to get above the gate's 30 GB floor.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build -E 'test(precision) | test(judge) | test(p5_)'
scripts/tests/sweep-report.test.sh
```

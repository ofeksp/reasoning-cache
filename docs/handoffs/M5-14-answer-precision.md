# Handoff: M5 / 14 no premature rounding in cached functions (2026-11-28)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 14 (spec `docs/slices/M5/14-answer-precision.md`, criteria P1-P9 with round-1 and
round-2 amendments), PR #263 (merged with this handoff). Decisions: D73.

**Peak context:** implementer r1 250k (handed off), r1a 155k, r2 276k (handed off; gate refused
by the disk floor), r2a 153k, r3 234k; lead about 230k.

## Next
1. **Re-records done (manager, on bc9c54e; committed by r4 at 56e0fdc):** the MVP showcase
   (`/private/tmp/claude-501/showcase-14`, about $0.29 traced; 01-04 hit with 437.5, 680.0, 437.5,
   181.5; 05 `unexplained-number`, 06 `not-equivalent`, 07 `below-threshold`) and the Q6 spike
   (PASS, every phase first try). The recorded build has no `.round()` anywhere, so 13c's
   deferred Codex r4a #2 (the recorded root's 1e9 rounding) is gone. 07's S answer is S's own
   `90 km/h`; `e2e_mvp` compares stdout byte for byte, nothing compares it to a bare `90`.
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
   - **Float noise in unrounded answers (Codex r4 B1, on the new recording; for M6 or a serve
     slice):** without premature rounding, f64 sums can show binary noise (break-even values
     `[1,3,0.1,0,1,0.3]` give a tiny positive profit, not 0). Not materially wrong, but S says 0
     and the report calls it `wrong`. Candidate fix: serve or the root normalises numeric answers
     to about 12-15 significant digits (a D73 amendment; not done here).
   - Generated-code integer overflow (Codex r4 M2: the recorded revenue helper's `i64`
     multiply wraps for 2^32 x 2^31) and `680.0` printed for an integral answer (Codex r4 m3):
     pre-existing generated-code classes, for M6's build-time variant check.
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

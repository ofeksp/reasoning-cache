# Slice 14: no premature rounding in cached functions (M5)

**Branch:** `m5/14-answer-precision` **Depends on:** M5/13b (#259, merged). Runs beside M5/13c,
which edits `arc-serve` (T's equivalence prompt and trace); this slice does not touch those files.
**Classification:** code; paper semantics: yes (§2.2.1 Phases 4-5, J's judging); sandbox,
generated code, network, secrets, money or `unsafe`: generated code (a new static check on B's
sources and a J prompt rule).
**Reviewers:** spec, tests, rust, security, codex.
**Size:** about 250 production lines: one static source check in `arc-build` beside the narration
check (about 150 with its `syn` visitor), the precision-phrase rule on the template (about 30),
wiring and feedback (about 30), prompt text (Phase 4, Phase 5, J; about 20), the report's verdict
rule in `scripts/lib/sweep_report.py` (about 10). One implementer context.

**One-way door:** no. No WIT, manifest, entry-record or reply-schema change. The check only refuses
candidates; the prompt text is reversible. The one new serialized value is a feedback stage name
inside B's data section (not stored on disk).

## Goal
A cached function never rounds an intermediate value; only the root rounds, only its final answer,
and only when the question asks for a precision. Premature rounding fails the candidate at build
time (B gets feedback and retries) instead of shipping a cache that is right on the seed's values
and wrong on others.

## Evidence (why, from the live data)
- **Showcase recording (`crates/arc-cli/tests/fixtures/mvp/`, #259; live store
  `/private/tmp/claude-501/showcase-13b/store`, `arc show`).** Every one of the 4 functions rounds
  to cents: the revenue helper `(revenue * 100.0).round() / 100.0`, the daily total, the daily
  profit and the root. The seed's question asks for no precision. On the seed's values every
  intermediate is already a whole number of cents, so Phase 5 (J) and root validation (Stage 1,
  Stage 2, which only re-extracts the seed query) pass. An untested price of 1.125 over 8 days
  answers 565.04 instead of 565 (Codex r3a, confirmed by the 13b r3a implementer).
- **M5/10c follow-up.** The earlier recording's guest rounded to 10 decimals, so a contract-legal
  tiny price answered 0 (`docs/handoffs/M5-10c-live-run.md`, Next item 2).
- **Seed sweep 2 (`/private/tmp/claude-501/seed-sweep-2/summary.md`), soup-lentils 04:** the
  cache answered 6.1425, S answered `$6.14`; the report classes it `rounding`. Here the cache is
  the exact one and S rounded. But the report's rule (round the cache answer to S's decimals)
  would also class the showcase's 565.04 against an exact S `565` as `rounding`, hiding a wrong
  hit.
- **Why B rounds.** Phase 5's prompt says nothing about precision, J compares each function's
  outputs with the values S wrote (S writes money as `$67.50`), so rounding to S's display looks
  like agreement.

## Paper reference
§2.2.1 Phase 4 (planning), Phase 5 (implementation, the judge J, the static narration check this
sits beside), root-level validation. The paper gives no precision rule; this is a "paper leaves it
unspecified" choice, recorded as D73.

## Options weighed
1. **Prompt rule only** (Phases 4-5). Cheapest, but the model wrote the rounding with the current
   prompt's "never fixed decimals" already in place; no enforcement. Taken, as the first layer.
2. **Static source check (taken).** The guest source is in hand before the run (the narration
   check already parses it with `syn`). Flag rounding calls in every non-root function, and in the
   root unless the question states a precision. Deterministic, no model or API call, catches both
   recorded cases (cents and 10 decimals). Misses rounding written another way (an integer cast,
   string formatting stored away and parsed later): those stay for M6.
3. **Perturbation run** (run the root on the seed values nudged slightly and compare with an exact
   recomputation from the sub-functions). There is no exact reference to compare with: the
   sub-functions are the code under suspicion, and the only independent reference is S on new
   values, which is M6's build-time variant check (paid calls). A self-consistency test (tiny
   nudge leaves the answer unchanged, so it must be stepped) also fails legitimate step functions
   (whole boxes, `floor` of a count). Rejected.
4. **Host-side primitive audit of the component** (`f64.nearest` and friends in the wasm).
   Rust's `round` compiles to a libm routine, not one instruction, and `floor`/`trunc` have
   legitimate uses. Rejected: the source check sees intent better.

**What M6 still adds:** running the root on new values against S catches every premature rounding
this check misses (casts, formatting, a hidden helper), and every other hard-coded-parameter fault
(13b's B3, the hard-coded text slot).

## Acceptance criteria
- [ ] **P1 (Phase 4 prompt).** `PLANNING` states: no function rounds or truncates an
  intermediate value; only the root may round, only its final answer, and only when the question
  asks for a precision (decimal places, nearest unit).
- [ ] **P2 (Phase 5 prompt).** `IMPLEMENT` states the same rule, says that computations keep full
  precision (no rounding to cents or to a number of decimals to match how S displayed a value),
  and states the P3 check up front (what is refused, that a refused file is not run).
- [ ] **P3 (static precision check).** Before a Phase 5 candidate runs (with the narration check,
  same placement and the same "not run" outcome), its source is checked. A candidate fails when a
  checked function of the file (`run` and the free functions it reaches, as the narration check
  defines reachability) contains any of:
  (a) a call of a method or function named `round` or `round_ties_even` (`x.round()`,
  `f64::round(x)`, `f32::round(x)`, by any path ending in that name);
  (b) a `floor`, `ceil` or `trunc` call whose receiver or argument is a product or quotient with a
  power-of-ten literal other than 1 (`10.0`, `100.0`, `1e2`, `1e10`, `1000`) on either side: the
  scale-and-cut form of rounding to decimals;
  (c) a `format!` (or `write!`/`writeln!`) whose format string has a precision spec (`{:.2}`,
  `{x:.3}`, `{:.*}`) and whose result is parsed back to a number (`.parse` in the same method
  chain): rounding through text.
  `floor`, `ceil` and `trunc` on anything else, integer division and casts are not flagged (they
  carry meaning: whole boxes, full weeks).
  A failing candidate gets one feedback entry per offending site (new stage `precision`; line
  number, the rule, the call's text, cut and escaped like other host text), within the existing
  try budget and cost cap; it is not sent to J.
- [ ] **P4 (the root's exception).** The root (`"root": true`) is exempt from P3 exactly when the
  problem template states a precision, decided on the template text by a fixed, case-insensitive
  phrase rule: a word `round`, `rounded` or `rounding` not followed by `trip` (`round trip`,
  `round-trip` do not count), `nearest`, `decimal place(s)`, or `significant figure(s)` /
  `significant digit(s)`. The rule and its phrases are in D73. Helpers are never exempt.
- [ ] **P5 (J).** J's prompt adds one agreement rule, in one direction only: when S's solution
  marks a value as rounded (`≈`, "about", "approximately", "rounded") or the question asks for a
  precision, an output agrees with that value if rounding the output to the decimal places S shows
  gives S's value. Any other difference is still a disagreement; an output with fewer decimals
  than S's value never agrees by this rule.
- [ ] **P6 (serve).** Unchanged, and D73 says so: serve compares no answers; it returns the root's
  value as computed (unrounded unless the question asked). Display rounding is the caller's.
- [ ] **P7 (sweep report).** `sweep_report.py`'s `verdict` classes a numeric mismatch `rounding`
  only when S's answer has at least one decimal place, the cache's answer has more decimal places
  than S's, and the cache's answer rounded half-up to S's places equals S's. Every other numeric
  mismatch is `wrong`. So `6.1425` against `$6.14` stays `rounding`; `565.04` against `565`, or
  `6.14` against `6.1425`, is `wrong`. The docstring and `scripts/tests/sweep-report.test.sh`
  follow.
- [ ] **P8 (decision).** D73 in `docs/ARCHITECTURE.md`: the rule, P3's three patterns, P4's
  phrases, P5, P6, P7, the wrong-hit argument below, and what M6 adds.
- [ ] **P9 (fixtures).** The replayed fixtures that record Phase 4, Phase 5 or J prompts
  (`crates/arc-cli/tests/fixtures/mvp/`, `crates/arc-build/tests/fixtures/q6_spike/`) become
  stale. The PR does not hand-edit them; the lead hands the re-record to the manager (one-time
  live runs, the manager's call). `scripts/gate test` passes without them (they run in `full`).

## Wrong-hit argument
P3 and P4 only refuse candidates; a refused candidate is retried or the build fails, and serve
falls back. P4's exemption lets the root round exactly as today's code may; its phrase rule can
only be too generous (exempt a root that should not be), which is today's state, never stricter
than today in a way that serves more. P1 and P2 are prompt text. P7 is report-only and moves cases
from `rounding` to `wrong`, never the other way. P6 changes nothing.
P5 is the only new acceptance path: J may now pass an output that differs from S's written value.
Bounds: (i) only where S marks the value as rounded or the question asks for a precision; (ii) only
to S's shown decimal places, and only an output with more places than S's value (an exact value
S rounded); (iii) P3 has already refused rounding in the function, so the output is the computed
value, not a rounded guess; (iv) J still checks the steps against S's transcript. Residual: an
output wrong by less than half a unit of S's last shown place on the seed values passes where it
failed before; J's other checks (the transcript's steps, the narration) still apply. Without P5,
the exact functions P2 asks for would fail J wherever S displays rounded values (a hit-rate loss,
not a wrong hit), so P5 is kept narrow rather than dropped; the security reviewer judges it.

## Bounds
- P3's check: bounded by the narration check's own limits (source size and nesting checked before
  `syn` parses, the parse thread), which it shares; tested by a test that a source at the size cap
  is checked without fault.
- Feedback: at most one entry per site, under the existing D39 f feedback caps.

## Validation rules for model output
- B's source (P3): the three patterns, per checked function; reported as `precision` feedback,
  candidate not run, try consumed.
- No new reply field or schema.

## Tests to add first
- `arc-build` precision check unit tests: each of (a), (b), (c) flagged in a helper, with the line
  in the message; the showcase's revenue helper source flagged; `floor` of a count (`(n / size)
  .floor()`), `ceil`, an integer cast and `{:.2}` used only in `narrate` not flagged; a rounding
  call in an unreached free function not flagged; root with a precision phrase in the template
  exempt; root without it flagged; `round trip` not a phrase; helper with a phrase still flagged.
- `arc-build` implement tests: a flagged candidate is not run and not sent to J, B's next request
  carries the `precision` entry, the try budget counts it.
- Prompt tests: Phase 4, Phase 5 and J texts contain the P1, P2 and P5 rules.
- `scripts/tests/sweep-report.test.sh`: 6.1425/`$6.14` rounding; 565.04/565 wrong; 6.14/6.1425
  wrong; existing cases unchanged.
All mutation-confirmed (`scripts/mutants`, or a hand mutant per rule).

## Platform-specific tests
none

## Out of scope
- M6's build-time variant check (S on new values).
- Rounding written as an integer cast, or via text stored and parsed in another statement.
- J's or T's prompts beyond P5; `arc-serve` (13c's files).
- Re-recording fixtures (the manager).

## Alternatives considered
n/a (not a one-way door); options above.

## Spec review
(pending)

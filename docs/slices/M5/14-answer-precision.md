# Slice 14: no premature rounding in cached functions (M5)

**Branch:** `m5/14-answer-precision` **Depends on:** M5/13b (#259, merged). Runs beside M5/13c,
which edits `arc-serve` (T's equivalence prompt and trace); this slice does not touch those files.
**Classification:** code; paper semantics: yes (§2.2.1 Phases 4-5, J's judging); sandbox,
generated code, network, secrets, money or `unsafe`: generated code (a new static check on B's
sources and a J prompt rule).
**Reviewers:** spec, tests, rust, security, codex.
**Size:** about 300 production lines: one whole-file static source check in `arc-build` beside the
narration check (about 200 with its `syn` visitor and macro-token scan), the precision-phrase rule on the template (about 30),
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
  asks for a precision (decimal places, nearest unit) or the answer must be a whole number.
- [ ] **P2 (Phase 5 prompt).** `IMPLEMENT` states the same rule, says that computations keep full
  precision (no rounding to cents or to a number of decimals to match how S displayed a value),
  and states the P3 check up front (that rounding in any form is refused outside P4's exceptions
  and that a refused file is not run), without listing the check's exact patterns (round-1
  amendment, security m3: a list steers B toward the unlisted forms).
- [ ] **P3 (static precision check).** Before a Phase 5 candidate runs (beside the narration
  check, with the same "not run" outcome), its source is checked. The check covers the **whole
  file**: every function, method, nested item and closure, reached from `run` or not, and the
  arguments of every macro call (`json!`, `vec!`, `format!`, `narrate(&format!(..))` and the
  rest), where a macro's tokens are checked even when they do not parse as expressions. A
  candidate fails when the file contains any of:
  (a) any reference to a method or function named `round` or `round_ties_even`: a call
  (`x.round()`, `f64::round(x)`) or a path used as a value (`.map(f64::round)`), by any path
  ending in that name, or a function or method the file itself defines under that name;
  (b) a `floor`, `ceil` or `trunc` call whose receiver or argument expression contains, anywhere
  inside it, a scale-up by a power of ten: a multiplication by a power of ten above 1 (`10.0`,
  `100.0`, `1e2`, `1e10`, `1000`, a negative one such as `-100.0`, or a `powi`/`powf`/`pow` of
  10) or a division by a power of ten below 1 (`0.01`) (so `(x * 100.0 + 0.5).floor()` is
  flagged): the scale-and-cut form of rounding to decimals. A division by a power of ten above 1
  (`(n / 10.0).ceil()`, boxes of 10; `(n * pct / 100.0).floor()`) is not flagged (round-1
  amendment: it is a count, not a rounding to decimals);
  (b2) a remainder or Euclidean step by a power of ten below 1 (`x % 0.01`, `rem_euclid(0.001)`,
  `div_euclid(0.001)`): cutting decimals without a cut call;
  (c) a precision-formatted string parsed back to a number: a `format!` (or `write!`/`writeln!`)
  whose format string, including one built by `concat!` from literals, has a precision spec
  (`{:.2}`, `{x:.3}`, `{:.*}`, with fill and alignment), and whose result reaches a parse in the
  same expression (`.parse`, `str::parse(..)`, `f64::from_str(..)`, `FromStr::from_str(..)`,
  through references, indexing or slicing): rounding through text.
  `floor`, `ceil` and `trunc` on anything else, integer division and casts are not flagged (they
  carry meaning: whole boxes, full weeks). Known misses (a scaled value bound to a variable and
  cut later, `as i64` casts, text parsed in another statement, split factors such as
  `* 25.0 * 4.0`, `mul_add`, `ops::Mul::mul`, `f64::from(100u8)`, `fract` arithmetic, rule (c)
  inside macro tokens that do not parse) are listed in D73 and left to M6 and to the prompt (P2);
  the check catches the forms B wrote in the recorded builds and their near variants, not every
  form.
  **Fail closed (round-1 amendment):** a source the check cannot fully check (over the size or
  nesting limits, unparseable, or over a fixed work budget for the scan, which bounds the
  repeated walks of nested macro groups and cut chains) fails P3 with one `precision` entry
  saying so. This applies to a reused source too (Codex r1 M3).
  A failing candidate gets one `precision` feedback entry per offending site (new stage
  `precision`; line number, which of (a)-(c), the site's text, cut and escaped like other host
  text), at most 8 sites listed and then one entry with the count of the rest; the entries come
  right after the narration entries and before gate and build entries, under the D39 f caps. The
  try counts against the existing try budget and cost cap; the candidate is not run or sent to J.
- [ ] **P4 (the root's exceptions).** The root (`"root": true`) is exempt from P3 exactly when
  (i) the problem template states a precision, decided on the template text by a fixed,
  case-insensitive phrase rule: a word `round`, `rounded` or `rounding` not followed by `trip`
  or `trips` (`round trip`, `round-trips` do not count), `nearest`, `decimal place(s)`,
  `decimals`, `d.p.`, `to the cent`, or `significant figure(s)` / `significant digit(s)`
  (round-2 amendment, security r2-m1, tests: also the words `decimal`, `places`, `dp`/`d.p`
  with a word boundary on both sides (not `d.p.m.`), `cent`, `cents`, `penny`, `pennies`,
  `tenth(s)`, `hundredth(s)`, `thousandth(s)`, `closest`, `whole number`; over-matching is safe,
  see the wrong-hit argument); or (ii) Phase 3's answer contract has kind
  `integer` (the root may round its float result to the whole number the contract requires).
  Helpers are never exempt. The rule and its phrases are in D73. Residuals, stated in D73: an
  exempt root may still round an intermediate (P1/P2 forbid it; M6 checks it); a problem that
  mandates rounding an intermediate cannot build (P3 refuses the helper; serve falls back).
- [ ] **P5 (J).** J's prompt adds one agreement rule, in one direction only: an output agrees with
  a value S wrote when S's value has a nonzero digit after the decimal point (it shows a
  precision, like `$6.14`; not `565` or `565.0`), the output has more decimal places than S's
  value, and rounding the output to S's decimal places (half up or half to even) gives S's value
  numerically, **and** the output equals the value the step gives at full precision from the
  inputs S used (J recomputes it; round-1 amendment, security m1: an output cut to more places
  than S showed is not that value). Any other difference is still a disagreement; an output with
  fewer decimals than S's value never agrees by this rule. **The root's answer when the question
  asks for a precision (round-1 amendment, Codex r1 B1):** J's request for a root run carries a
  host-set flag, from P4 (i)'s phrase rule on the template, that the question states a precision;
  with it set, the rule does not apply to the root's answer (it must match S's rounded value).
  Helpers' runs never carry it. Round-2 amendment (Codex r2 B1): J's request also carries a
  host-set flag saying whether the run is the root's; J's precision clauses (the host flag, and
  r2a's "the transcript shows a precision request in any wording") apply only to the root's
  answer, never to a helper's output, so a correct unrounded helper is not failed because S was
  asked to round the final answer.
- [ ] **P6 (serve).** Unchanged, and D73 says so: serve compares no answers; it returns the root's
  value as computed (unrounded unless the question asked). Display rounding is the caller's.
- [ ] **P7 (sweep report).** `sweep_report.py`'s `verdict` classes a numeric mismatch `rounding`
  only when S's answer has a nonzero digit after the decimal point, the cache's answer has more
  decimal places than S wrote, and the cache's answer rounded half up or half to even to the
  places S wrote equals S's numerically (P5's condition; round-1 amendment: the places as
  written, so `6.14` against `$6.10` is `wrong`, and both rounding modes, as J). Every other
  numeric mismatch is `wrong`. So `6.1425` against `$6.14` stays `rounding`; `565.04` against
  `565` or `565.0`, and `6.14` against `6.1425`, are `wrong`. The docstring and
  `scripts/tests/sweep-report.test.sh` follow.
- [ ] **P8 (decision).** D73 in `docs/ARCHITECTURE.md`: the rule, P3's three patterns and known
  misses, P4's exceptions and residuals, P5, P6, P7, the wrong-hit argument below, and what M6
  adds.
- [ ] **P9 (fixtures).** The replayed fixtures that record Phase 4, Phase 5 or J prompts
  (`crates/arc-cli/tests/fixtures/mvp/`, `crates/arc-build/tests/fixtures/q6_spike/`) become
  stale. The PR does not hand-edit them; the lead hands the re-record to the manager (one-time
  live runs, the manager's call), and the re-recorded fixtures are committed on this branch
  before the merge (`merge-pr` runs `gate full`, which replays them, on the exact head).
  Amended in round 1 (the r1 implementer ran it): `q6_spike_replay` is not an `e2e*` binary, so
  `gate test` replays the Q6 recording and fails on the new Phase 4 and J prompts. As 13b did
  (7d75790), the slice deletes the stale `crates/arc-build/tests/fixtures/q6_spike/` recording;
  the test then prints its skip line and passes until the re-record restores it. The MVP
  recording stays (only `gate full` replays it). The offline CLI build recording
  (`crates/arc-cli/tests/fixtures/build/`, synthetic, from its fake generator) is regenerated in
  the PR (Codex pre-ready r1a B3).

## Wrong-hit argument
P3 and P4 only refuse candidates; a refused candidate is retried or the build fails, and serve
falls back. P4's exemptions let the root round exactly as today's code may. The phrase rule has
two effects (round-2 amendment, security r2-m1): it exempts the root from P3, and it sets J's
precision flag, which turns P5 off for the root's answer. Over-matching is safe on both (an
exempt root is today's state; P5 off is stricter). Under-matching (a precision phrasing the rule
misses) refuses the root's rounding (safe) but leaves P5 available for the root, so J could accept
an unrounded answer to a question that asked for a precision; J's prompt still tells it to refuse
that when the question asks in any wording, and the rule's phrase list is kept wide for this
reason. The value served would be over-precise, not numerically wrong. P1 and P2 are prompt
text. P7 is report-only; it moves cases from `rounding` to `wrong`, except one: a half-even tie
(`6.145` against `$6.14`), which the old half-up rule called `wrong`, is now `rounding`, to match
J's rule. P6 changes nothing.
P5 is the only new acceptance path: J may now pass an output that differs from S's written value.
Bounds: (i) only where S's value shows a precision (a nonzero decimal digit), so an S integer such
as `565` never absorbs a `565.04`; (ii) only to S's shown places, and only an output with more
places (the exact value S displayed rounded); (iii) P3 refuses the common rounding forms in every
function, so such an output is usually the computed value rather than a rounded one (not always:
P3's known misses); (iv) J still checks the steps against S's transcript and the narration.
Residual: on the seed values, an output wrong by less than half a unit of S's last shown place now
passes J where it failed before. Without P5, the exact functions P2 asks for would fail J wherever
S displays a rounded value (soup-lentils' `$6.14` for 6.1425), a hit-rate loss, so P5 is kept
narrow rather than dropped; the security reviewer judges it.

## Bounds
- P3's check: bounded by the narration check's own input limits (source size and nesting checked
  before `syn` parses, the parse thread), which it shares; macro token scanning is linear in the
  token count under the same size cap; tested by a test that a source at the size cap is checked
  without fault.
- Feedback: at most 9 entries (8 sites and a count), under the existing D39 f feedback caps.

## Tests to add first
- `arc-build` precision check unit tests: each of (a), (b), (c) flagged in a helper, with the line
  in the message; the showcase's revenue helper source (`crates/arc-cli/tests/fixtures/mvp/` or
  `arc show` of the live store) flagged; the 10-decimal form flagged; `(x * 100.0 + 0.5).floor()`
  flagged; `.map(f64::round)` flagged; a rounding call inside an impl method, a nested fn, an
  unreached free function, `json!(..)` and `vec![..]` flagged; `floor` of a count
  (`(n / size).floor()`), `ceil`, an integer cast and `{:.2}` used only in `narrate` not flagged;
  root exempt with a precision phrase in the template, exempt with an `integer` answer contract,
  flagged otherwise; `round trip` / `round-trip` not a phrase; a helper with a phrase still
  flagged; more than 8 sites gives 8 entries and a count.
- `arc-build` implement tests: a flagged candidate is not run and not sent to J, B's next request
  carries the `precision` entries after any narration entries, the try budget counts it.
- Prompt tests: Phase 4, Phase 5 and J texts contain the P1, P2 and P5 rules.
- `scripts/tests/sweep-report.test.sh`: 6.1425/`$6.14` rounding; 6.104/`6.10` rounding;
  565.04/565 wrong; 565.04/565.0 wrong; 6.14/6.1425 wrong; existing cases unchanged.
All mutation-confirmed (`scripts/mutants`, or a hand mutant per rule).

## Platform-specific tests
none

## Out of scope
- M6's build-time variant check (S on new values).
- P3's known misses (a scaled value bound to a variable and cut later, casts, text parsed in
  another statement).
- J's or T's prompts beyond P5; `arc-serve` (13c's files).
- Re-recording fixtures (the manager; committed on this branch before the merge).

## Alternatives considered
n/a (not a one-way door); options above.

## Spec review
`reviewer-spec` on `docs/slices/M5/14-answer-precision.md` at
ecc89bbb1f9f20977a25e4a3697fa80f44f68d21:
https://github.com/ofeksp/reasoning-cache/pull/263#issuecomment-7236474383 (0 blockers, 3 majors,
6 minors). Changed: M1, P5's trigger is now "S's value shows a nonzero decimal digit" (covers
soup-lentils' `$6.14` without a marker), aligned with P7; M2, P3(b) looks for a power-of-ten scale
anywhere inside the receiver or argument (`+ 0.5` forms, `powi`), (a) covers `round` as a path
value, and the known misses are stated rather than claimed covered (wrong-hit bound iii softened);
M3, P3 scans the whole file, macro arguments included. Minors: the root is also exempt for an
`integer` answer contract; P4's residuals (intermediate rounding in an exempt root, problems that
mandate intermediate rounding) are stated; P5's rounding mode and trailing zeros defined; P7
strips S's trailing zeros (so `565.0` cannot hide `565.04`); P9 says the re-record lands on this
branch; `precision` feedback order and cap defined. Size up to about 300.

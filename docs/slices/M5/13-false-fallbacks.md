# Slice 13: reduce false fallbacks (M5)

**Branches:** `m5/13a-false-fallbacks` (13a), then `m5/13b-false-fallbacks` (13b, after 13a merges:
both touch `arc-build`'s Phase 5 code). **Depends on:** M5/12 (#251, merged) and its live sweep.
**Classification:** code; paper semantics: yes (§2.2.1 Phases 3-5, §2.2.2 IS3/IS4); sandbox,
generated code, network, secrets, money or `unsafe`: generated code (checks on B's root and plan)
and the serve gate (D4 accounting in 13a, T's equivalence prompt in 13b).
**Reviewers:** spec, tests, rust, security, codex (both sub-slices).
**Size:** 13a about 150 production lines (two `arc-build` checks with their feedback text, one
`arc-serve` accounting rule, one report helper in `scripts/lib/`); 13b about 80 (prompt text, the
answer contract in Phase 5's root data, fixture bookkeeping). Each fits one implementer context.

**One-way door:** no. No format, WIT or trust-boundary change: 13a only refuses more at build time
and partners two spellings of one unvalued word at serve; 13b changes prompt text (reversible).
The serve's checks (D67 c-e) and the manifest stay as they are.

## Goal
The live M5/12 sweep (2026-11-27, `/private/tmp/claude-501/seed-sweep-1/`) served 0 wrong hits in
47, but 28 of 75 serves on matching variants fell back to S without need (hit rate 62.7%). Remove
the causes the data shows, without any change that can create a wrong hit.

## Root causes (from the sweep's logs, traces and stores)
1. **fuel-trip, `answer-kind` on all 6 matching variants (near miss included).** Phase 3's answer
   contract is `money`, but S's answer was `22.50`, so Phase 2 planned a formatting step and the
   root stores the string `"22.50"`. Serve checks the root's answer against the contract
   (`arc-serve` `check.rs` `Checked::answer` → `validate::contract::check_value`) and refuses a
   string for `money`. The build never compares the root's output with the answer contract: Phase
   5 runs the root and asks J (who accepts `"22.50"` against the golden `22.50`), and root
   validation (`root.rs` `Root::check`) does the same. Phase 5's root data does not show B the
   answer contract.
2. **lake-cycle, `answer-missing` ×4 and `value-type` ×1.** The plan's root lists two outputs
   (total hours; whole hours and minutes). D67 b saves `answer_output: null` for such a root (no
   output is picked by matching), and serve then answers `answer-missing` on every query, so the
   entry could never hit. Nothing at build time refuses it. Variant 04's `value-type` came before
   dispatch (unrecorded extraction; the variant swaps cycling and walking against
   seed-specific descriptions) and would have hit `answer-missing` anyway.
3. **`not-equivalent` ×11 (T).** 5 subject variants differ from the template only by a name and
   pronouns (bike-rental, nurse-shifts, savings-interest, phone-bill, soup-lentils), 2 by a name
   Phase 3 left literal (outfit-count, painting-rooms); T's prompt (`arc-serve` `model.rs`
   `EQUIVALENCE_SYSTEM`) says nothing about names or pronouns, and T (Haiku) accepted 6 other
   pronoun swaps. The other 4 (garden-fence 03, jacket-discount 03/04, phone-bill 04) are
   rewordings T judged strictly; T's reasons were not logged. **None of the 15 near misses
   differs by a name or pronoun**: each keeps every name and number and asks a different unknown.
4. **`unchecked-condition` ×4 (coffee-blend, painting-rooms; new numbers and both).** Phase 3 set
   `other_conditions: true` because a `valid_range` says "a positive number" and inclusive `min 0`
   cannot say "> 0" (`prompts.rs` `PARAMETERS`); the serve then refuses every untested tuple.
   soup-lentils had the same words and set it false: Phase 3 is inconsistent.
5. **`value-not-in-question` ×3.** soup-lentils 02/04: the template keeps "per 100 grams" literal;
   the variants say "per 250 grams" and T converted the price to a per-100 g figure, which D4
   rightly refuses (no change to the check). test-average 03: "score"/"scores" are unvalued
   number words (`arc-serve` `account.rs` `OTHER_NUMBER_WORDS`) partnered only by the identical
   word; the template's "average score" and the reworded "mean of his scores" leave one each.
6. **Report:** coffee-blend's `54` against S's `54%` is counted `unparsed`
   (`scripts/lib/sweep_report.py` `verdict` via `showcase_report.same_answer`).

## Split
- **13a, host-side only (no prompt change, no recorded fixture changes):** causes 1, 2 (the
  build-time guarantee), 5 (test-average) and 6. Expected: about 10 hits recovered (fuel-trip 5,
  lake-cycle 4-5, test-average 1) and 3 hits reclassified from `unparsed` to `correct`.
- **13b, prompt changes:** causes 3, 4, 5 (soup-lentils), plus the up-front statements matching
  13a's checks (so B passes them at the first try). Expected: about 13 more (7 names/pronouns, 4
  unchecked-condition, 2 soup-lentils). It changes B's Phase 3-5 requests and T's equivalence
  request, so the real recordings `crates/arc-cli/tests/fixtures/mvp/` (the showcase run that
  `e2e_mvp` replays) and `crates/arc-build/tests/fixtures/q6_spike/` go stale: 13b needs the
  manager's paid re-record before merge (13b Fixtures).
- Not addressed: the 4 rewording refusals (needs T's reasons from a re-serve with
  `--log-raw-question`, a paid step; deferred as a follow-up with that command), and seed-specific
  parameter descriptions (lake-cycle 04).

## Paper reference
§2.2.1 Phase 3 (parameter recognition), Phase 4 (planning), Phase 5 (implementation, root
validation); §2.2.2 IS3 (the parameter check, D4) and IS4 (the equivalence check). The paper
leaves the root's output form, the answer check and T's prompt unspecified; the choices go into
**D72** (a: 13a, b: 13b).

## Acceptance criteria: 13a
- [ ] **A1 (cause 1).** In Phase 5, a root candidate whose run on the seed values produces an
  answer (its single output) that fails Phase 3's answer contract (kind, shape, bounds: the rule
  serve applies, `check_value`) is not accepted and is not sent to J; B's next try for that
  function gets feedback naming the contract and the offending value (bounded and escaped like
  other build feedback). The try counts against the function's existing try budget and cost cap
  (no new budget). A candidate whose answer fits is handled exactly as today.
- [ ] **A2 (cause 1, backstop).** Root validation refuses (no entry saved) a root whose answer on
  the seed values fails the answer contract, with an error naming the rule; Stage 2 is unchanged.
- [ ] **A3 (cause 2).** Phase 4's plan check refuses a plan whose root function lists anything
  other than exactly one output, with a problem text saying the root stores exactly one output,
  the final answer; B is re-asked as for any other plan problem. A plan with one root output is
  unaffected. The cache loader still accepts `answer_output: null` in an existing manifest (no
  format change).
- [ ] **A4 (cause 5, test-average).** In serve's D4 accounting, the singular and the plural of an
  unvalued number word (`score`/`scores`, `pair`/`pairs`, `couple`/`couples`,
  `quarter`/`quarters`, `hundred`/`hundreds`, `thousand`/`thousands`, `million`/`millions`,
  `billion`/`billions`) partner each other; every other word partners only itself, as today, and
  valued words (`dozen` = 12, `half`) and their plurals keep today's rule. Such a pair still
  differs in text, so it never reaches the fast accept: T's equivalence call still decides.
- [ ] **A5 (cause 6).** The sweep report compares a hit's answer with S's after removing at most
  one trailing `%` and at most one leading currency symbol (`$`, `€`, `£`, `¥`, also after a
  leading `-`) from each side, then trimming; `54` vs `54%` and `12.5` vs `$12.50` are `correct`,
  `0.54` vs `54%` is `wrong`. Unit words are not stripped (`54` vs `54 kg` stays `unparsed`), the
  existing unparsed case (garbage vs `$587.50`) stays unparsed, and `showcase_report.same_answer`
  (the showcase's golden check) is unchanged.
- [ ] **D72 (a)** in `docs/ARCHITECTURE.md` records A1-A4 (A5 is report-only) with the wrong-hit
  argument below.

## Acceptance criteria: 13b
- [ ] **B1 (cause 3).** T's equivalence prompt states that another person's name, with pronouns
  and gendered words changed consistently with it, is not a difference, provided every quantity
  still belongs to the same person or role; and that a change in who does what (quantities or
  actions moved between people) is a difference. Nothing else in the prompt's two checks changes.
- [ ] **B2 (cause 4).** Phase 3's prompt states that a restriction excluding only a bound itself
  ("positive", "more than 0", "non-zero" for a quantity that cannot be negative) is written as
  that inclusive bound (`min 0`) in the contract and kept in `valid_range`, and does not by itself
  set `other_conditions`; every other restriction keeps today's rule.
- [ ] **B3 (cause 5, soup-lentils).** Phase 3's prompt states that the reference amount of a rate
  or price ("per 100 grams", "every 3 hours") is a parameter like any other value a similar
  problem could change.
- [ ] **B4 (with A3).** Phase 4's prompt states that the root stores exactly one output, the final
  answer.
- [ ] **B5 (with A1).** Phase 5's data for the root carries the answer contract (kind, shape,
  bounds), and the prompt states that the root stores the answer as a JSON value of that kind,
  never a formatted string (no currency sign, unit, padding or fixed decimals).
- [ ] **D72 (b)** records B1-B5 with the wrong-hit argument below.
- [ ] **13b Fixtures.** The PR states which recorded fixtures the changed requests invalidate. The
  Q6 recording is deleted as M5/11 did (its live test is ignored; the manager re-records it,
  D65). `e2e_mvp`'s fixture is replaced by the manager's re-record on the PR head (approval
  request: the M5/10c C1 command, hard worst case $12.00, last actual $0.37); a fix-round
  assignment copies it in as M5/10c's handoff describes and updates `e2e_mvp`'s table if outcomes
  change. Scripted fixtures (`tests/fixtures/build`, `tests/fixtures/serve`) are regenerated with
  their free generators.

## Wrong-hit argument per change (reviewers: check each)
- **A1, A2:** only refuse candidates or entries; a refused root cannot serve. J still judges every
  accepted candidate. The serve's answer check is unchanged, so no answer is served that is not
  served today.
- **A3:** only refuses plans; an entry with a null answer output already never served. B's
  single output must then also pass A1, so it cannot be an intermediate that merely fits.
- **A4:** affects only `unexplained`/`not_in_question` counts for those word pairs; the pair never
  reaches the fast accept (text differs), so T's equivalence check still decides every such
  serve, as it does for any reworded question. Residual: "two pairs" against a template's "a
  pair" still has the numeral `2` unexplained.
- **A5:** report-only; no serve effect. Residual: a served `54` meaning "54 kg" against S's `54%`
  would read `correct`; the served answer's kind is in the entry's contract if a reader checks.
- **B1:** the guard keeps role changes a difference. None of the 15 near misses differs by a name
  or pronoun. Residual: T is a model; a two-person role swap stated only through pronouns relies
  on T applying the guard. The sweep's near-miss and two-person seeds (painting-rooms) check it.
- **B2:** the only newly admitted untested value is the bound itself (e.g. 0). A root that divides
  by it produces a non-finite number or traps; either fails closed (the implementer adds or cites
  a test that a non-finite root answer is never served). A finite result at the bound is the
  formula's value for that degenerate question. Residual: S may call such a question ill-posed.
- **B3:** D4 still refuses any value T computes instead of copying; a new parameter adds the same
  generic risk as every parameter (a root hard-coding a value instead of loading it), which Stage
  2 with J checks today and M6's build-time variant check will tighten.
- **B4, B5:** state 13a's checks to B; no new acceptance path.

## Bounds
- A1's feedback carries the offending value: capped and escaped like other Phase 5 feedback
  (existing caps; test that an oversized value is cut). No other exclusions.

## Validation rules for model output
- A1/A2: B's root answer must pass `check_value` against the answer contract (existing rule,
  newly applied at build time); a failure is feedback (A1) or a root-validation refusal (A2).
- A3: B's plan reply: the root lists exactly one output; otherwise a plan problem (re-ask).
- B1-B5: prompt text only; reply schemas unchanged.

## Tests to add first (mutation-confirmed: each fails before the fix)
- 13a `arc-build`: a scripted Phase 5 build whose root first stores `"22.50"` for a `money`
  answer is rejected without a J call and with feedback naming the contract; the next candidate
  storing `22.5` is accepted (A1). A root whose seed answer fails the contract is refused at root
  validation (A2). `validate::plan` lists a problem for a two-output root and none for one (A3).
- 13a `arc-serve`: the test-average shape ("average score" in the template, "mean of his scores"
  in the question) gives no `value-not-in-question`/`unexplained` and no fast accept; `scores`
  against a template without `score` is still unexplained (A4).
- 13a scripts: `scripts/tests/sweep-report.test.sh` cases for A5's examples.
- 13b: request-content tests that T's equivalence request carries B1's rule and its role guard,
  Phase 3's carries B2 and B3, Phase 4's B4, and the root's Phase 5 request the answer contract
  and B5's rule (a non-root function's request does not carry the contract). The behaviour is
  checked by the manager's live sweep, not by tests (no live calls in tests).

## Platform-specific tests
none

## Out of scope
- Relaxing serve's answer-kind check (accepting numeric strings): D67 c keeps it strict, and A1
  removes the cause at build time.
- Picking one of several root outputs at serve (D67 b, spec review B6: unsafe).
- An exclusive-bound contract field (a manifest format change).
- The 4 rewording refusals and seed-specific parameter descriptions (Split).

## Alternatives considered
n/a (not a one-way door). Options weighed per cause are in the PR description.

## Spec review
(filled in after review)

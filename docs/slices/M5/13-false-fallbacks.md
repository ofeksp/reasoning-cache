# Slice 13: reduce false fallbacks (M5)

**Branches:** `m5/13a-false-fallbacks` (13a), then `m5/13b-false-fallbacks` (13b, after 13a merges:
both touch `arc-build`'s Phase 5 code). **Depends on:** M5/12 (#251, merged) and its live sweep.
**Classification:** code; paper semantics: yes (§2.2.1 Phases 3-5, §2.2.2 IS3/IS4); sandbox,
generated code, network, secrets, money or `unsafe`: generated code (checks on B's root and plan)
and the serve gate (D4 accounting in 13a, T's equivalence prompt in 13b).
**Reviewers:** spec, tests, rust, security, codex (both sub-slices).
**Size:** 13a about 150 production lines (two `arc-build` checks with their feedback text, one
`arc-serve` accounting rule, one report helper in `scripts/lib/`); 13b about 80 (prompt text, the
answer contract in Phase 5's root data, fixture bookkeeping; plus B1a's seed files and two
script-test bounds, data only). Each fits one implementer context.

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
- **13a, host-side only (no prompt change; no real recording changes; a scripted fixture A3
  affects is regenerated with its free generator):** causes 1, 2 (the
  build-time guarantee), 5 (test-average) and 6. Expected: about 10 hits recovered (fuel-trip 5,
  lake-cycle 4-5, test-average 1) and 3 hits reclassified from `unparsed` to `correct`.
- **13b, prompt changes:** cause 3 (cause 5's soup-lentils part, B3, dropped in review), plus the up-front statements matching
  13a's checks (so B passes them at the first try; until 13b, a root that formats its answer
  costs one failing try). Expected: about 7 more (names/pronouns; B3's 2 soup-lentils dropped). Cause 4 stays
  (B2 below: the manager kept today's rule, 2026-11-28). It changes B's Phase 4-5 requests and T's equivalence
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
  answer (its single output) that fails the rule serve applies to an answer (`check_value`
  against Phase 3's answer contract: kind, shape, bounds; and the `MAX_ANSWER_BYTES` size cap) is not accepted and is not sent to J; B's next try for that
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
- [ ] **A6 (with A3; review round 1: security major, Codex blocker 1).** Every root run that J
  judges (Phase 5, root validation Stage 1 and each Stage 2 round) must store exactly its planned
  output and nothing else; a run that stores any other output is refused like a failed run
  (Phase 5: feedback to B naming the extra outputs; Stage 1: root validation refuses; Stage 2: the
  round fails) and is not sent to J. J's request is unchanged. Without it, J judges every stored
  output while serve returns only the planned one, so a root storing an intermediate under the
  planned name and the answer under another passes J and serves the intermediate.
- [ ] **A4 (cause 5, test-average).** In serve's D4 accounting, the unvalued number words `score`
  and `scores` partner each other; every other word partners only itself, as today (spec
  review: other plurals such as `hundred`/`hundreds` name different quantities, and the data
  shows only this pair), and valued words (`dozen` = 12, `half`) keep today's rule. Such a pair still
  differs in text, so it never reaches the fast accept: T's equivalence call still decides.
- [ ] **A5 (cause 6).** The sweep report compares a hit's answer with S's after removing at most
  one trailing `%` and at most one leading currency symbol (`$`, `€`, `£`, `¥`, also after a
  leading `-`) from each side, then trimming; `54` vs `54%` and `12.5` vs `$12.50` are `correct`,
  `0.54` vs `54%` is `wrong`; two finite numbers whose stripped spellings are equal are `correct`
  even outside the plain-decimal grammar (`1e-8` vs `1e-8%`, review round 1). Unit words are not stripped (`54` vs `54 kg` stays `unparsed`), the
  existing unparsed case (garbage vs `$587.50`) stays unparsed, and `showcase_report.same_answer`
  (the showcase's golden check) is unchanged.
- [ ] **D72 (a)** in `docs/ARCHITECTURE.md` records A1-A4 (A5 is report-only) with the wrong-hit
  argument below.

## Acceptance criteria: 13b
- [ ] **B1 (cause 3).** T's equivalence prompt states that another person's name, with the
  pronouns and gendered words that refer to that person changed consistently with it, is not a
  difference, provided every quantity and action still belongs to the same person or role and
  the name itself does not enter the computation (its length or spelling; Codex r1 B2); that a
  change in who does what (quantities or actions moved between people) is a difference; and that
  when the question's unknown is a person or a name, or the answer may contain a name (in a
  sentence, a value, a key or a label; Codex r2, implementer and lead), any change of a name is a difference
  (Codex pre-ready r1; review r1 spec m1/m2, rust m1). Nothing else in the prompt's two checks
  changes. The prompt's doc comment names all three rules.
  The sweep's seed set gains at least one near-miss variant that differs from its seed only by
  moving quantities or actions between two named people (spec review: the sweep has no negative
  case for the guard); a hit on it in the manager's live sweep blocks 13b.
  **B1a (the variant, lead 2026-11-28).** No existing seed has one: in painting-rooms the answer
  depends only on the two rates' sum, so a swap cannot change it, and every other seed has one
  person. 13b adds a 16th seed in the showcase layout under `demo/seeds/` with two named people
  and one directed action between them that the template cannot carry as a value (who pays
  whom), e.g. "Ben has 45 dollars. Ana pays him 7 dollars for a book and 12 dollars for a lamp.
  How many dollars does Ben have now?" Its `near miss` variant keeps every name and number and
  reverses who does the action (e.g. "... He pays Ana 7 dollars ..."), so the right answer
  changes (64 against 26) while D3 and D4 pass and only T's equivalence check can refuse it; its
  `subject` variant renames both people with their pronouns, consistently, word for word in
  place (B1's positive case with two names). The seed follows every rule in
  `demo/seeds/README.md` and `scripts/tests/seeds.test.sh` (the seed itself needs no relation
  between its quantities: the asked person only receives); the README gets its row and says
  that this seed's near miss moves an action between people. `seeds.test.sh`'s count bound goes
  from 12-15 to 12-16 (M5/12 B1a amended here) and `sweep-report.test.sh`'s committed-seeds
  total becomes `$144.00 (16 seeds)`.
- [x] **B2 (cause 4): decided, not in 13b.** The manager chose option (i), keep today's rule, on
  2026-11-28: (ii) admits a possible wrong hit at a bound value (spec review, major, walked:
  a finite answer at 0 from a default branch or a `max`, which Stage 2 never tests), and (iii)
  is a later follow-up, "serve fallback for untested values at a bound" (After MVP; a new
  reason code, so a serve-record change). The 4 `unchecked-condition` fallbacks stay. Phase 3's
  prompt keeps its current text on bounds and `other_conditions`. D72 (b) records the decision.
- [x] **B3 (cause 5, soup-lentils): dropped in review round 1 (security major, ran).** Making a
  rate's reference amount a parameter turns today's D4 refusal of a changed amount ("per 250
  grams" against a literal "per 100 grams") into a fast accept, and nothing at build time runs
  the root on any value but the seed's (Stage 2 re-extracts the seed query each round,
  `root.rs`), so a root that hard-codes `/100` passes every check and serves a wrong answer
  without a T call. The original wrong-hit argument's claim that Stage 2 with J checks this was
  wrong. B3 waits for M6's build-time variant check (a root run on other values); the 2
  soup-lentils fallbacks stay. Phase 3's prompt keeps today's text.
- [ ] **B4 (with A3).** Phase 4's prompt states that the root stores exactly one output, the final
  answer.
- [ ] **B5 (with A1).** Phase 5's data for the root carries the answer contract (kind, shape,
  bounds), and the prompt states that the root stores the answer as a JSON value of that
  contract: `shape` is the outer JSON structure (scalar, list, table, record) and `kind` the rule
  for each leaf (Codex r1 M4); a numeric leaf is a JSON number within the bounds, never a
  formatted string (no currency sign, unit, padding or fixed decimals); a `text` leaf is a string
  with every significant character kept (leading zeros included; Codex pre-ready r1, spec m3).
- [ ] **B6 (13a follow-up, tests N1 on #256).** A test pins `other_outputs_refusal`'s list at
  exactly `MAX_LISTED_OUTPUTS` (4) extra outputs: all 4 listed and no "and 0 more"; a fifth is
  counted ("and 1 more"). It kills the surviving `>` to `>=` mutant at `implement.rs`. The
  feedback text itself does not change.
- [ ] **D72 (b)** records B1, B4, B5, the B2 decision, B3's drop and the new seed, with the wrong-hit argument below.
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
- **A3:** only refuses plans; an entry with a null answer output already never served. With A6,
  the planned output is the only value J sees from any judged root run, so J's verdict is on the
  value serve returns; that, not A1 (kind only), keeps an intermediate from being cached as the
  answer. Without A6, A3 would turn never-serving two-output plans into one-output plans whose
  extra stored values could mislead J (review round 1).
- **A6:** only refuses runs; J's request and serve are unchanged.
- **A4:** affects only `unexplained`/`not_in_question` counts for `score`/`scores`; the pair never
  reaches the fast accept (text differs, `check.rs` `same_text`), so T's equivalence check still
  decides every such serve, as it does for any reworded question. Residual: "a score of" (20)
  against "scores of" (many) is then left to T alone; such wording is rare in word problems,
  while "score" as a test score is common.
- **A5:** report-only; no serve effect. Residual: a served `54` meaning "54 kg" against S's `54%`
  would read `correct`; the served answer's kind is in the entry's contract if a reader checks.
- **B1:** the guard keeps role changes a difference. None of the 15 near misses differs by a name
  or pronoun. Residual: T is a model; a two-person role swap stated only through pronouns relies
  on T applying the guard. The sweep's near-miss and two-person seeds (painting-rooms) check it.
- **B2 (not taken, manager 2026-11-28):** the only newly admitted untested value would be the
  bound itself (e.g. 0). A root that divides by it produces a non-finite number or traps, which
  fail closed; but a finite result at the bound (a default branch, a `max`) is untested and can
  be wrong. Hence option (i): nothing changes.
- **B1a, B6:** a seed and a test; no serve or build path changes.
- **B3 (dropped, review round 1):** a new parameter adds the generic risk of every parameter, a
  root hard-coding the seed's value instead of loading it, and no build check runs the root on
  another value (Stage 2 re-extracts the seed query), so a changed reference amount, which D4
  refuses today, would fast-accept a wrong answer. It waits for M6's build-time variant check.
- **B1's person-answer rule** only adds refusals. Residual (Codex r1 B1, pre-existing): a name
  in a text slot that a root hard-codes (returns the seed's name) is invisible to T, which sees
  the new name in both question and rendering; this is the generic hard-coded-parameter risk
  above, unchanged by 13b, for M6's variant check.
- **B4, B5:** state 13a's checks to B; no new acceptance path.

## Bounds
- A1's feedback carries the offending value: capped and escaped like other Phase 5 feedback
  (existing caps; test that an oversized value is cut). No other exclusions.

## Validation rules for model output
- A1/A2: B's root answer must pass `check_value` against the answer contract (existing rule,
  newly applied at build time); a failure is feedback (A1) or a root-validation refusal (A2).
- A3: B's plan reply: the root lists exactly one output; otherwise a plan problem (re-ask).
- A4 changes no parsing; it is a serve accounting rule on the user's question and the template.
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
  Phase 4's B4 (B2 not taken, B3 dropped), and the root's Phase 5 request the answer contract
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
`reviewer-spec` on this file at `7fc0d6f8dd2015083d2583b7ae1e48c4c5927c6f` (PR #256, comment
7228362004): 0 blockers, 3 majors, 4 minors. Changed: A4 limited to `score`/`scores` (major);
B2 held for the manager with options (major); B1 gains a role-swap near-miss variant that blocks
13b on a hit (major); A1/A2 name `MAX_ANSWER_BYTES`; the Split says scripted fixtures A3 affects
are regenerated; A3's wrong-hit sentence credits J and Stage 1, not A1; the Split notes the
failing try 13a costs until 13b's prompt statement.

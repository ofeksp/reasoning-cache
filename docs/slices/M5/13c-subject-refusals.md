# Slice 13c: T's subject refusals (M5)

**Branch:** `m5/13c-subject-refusals` **Depends on:** M5/13a (#256), M5/13b (#259), both merged;
live sweep 2 (`/private/tmp/claude-501/seed-sweep-2/`, 2026-11-28).
**Classification:** code; paper semantics: yes (§2.2.2 IS4, the equivalence check); sandbox,
generated code, network, secrets, money or `unsafe`: the serve gate (T's equivalence prompt, the
one model judgement between a cached answer and the user) and model text on `arc serve`'s stdout.
**Reviewers:** spec, tests, rust, security, codex.
**Size:** about 90 production lines: T's prompt text (`arc-serve` `model.rs`), the differences on
`arc serve`'s stdout (`arc-cli` `serve/output.rs`, plus a borrow in `Report`), one column in the
sweep report (`scripts/lib/sweep_report.py`). Fits one implementer context.

**One-way door:** no. Prompt text is reversible; the stdout gains one line kind (D67 f's format,
reversible); T's request schema, the reply checks, the serve record and the manifest are unchanged.

## Goal
Sweep 2 served 0 wrong hits in 59, but subject variants hit only 5 of 16 (6 of 15 in sweep 1,
before 13b's name rule). Make a change of the name or pronoun of the person a question is about,
where it does not enter the computation, no difference to T; make T's reasons visible so the next
sweep can show why T refuses; keep every near miss falling back.

## Root causes (from sweep 2's inputs, `arc show` templates and serve traces)
1. **The template keeps the seed's literal pronouns.** Phase 3 makes the person's name a slot but
   leaves the pronouns and gendered words in the template's fixed text, so the rendering of a
   renamed question is inconsistent: bike-rental 05's question reads "Tom rents ... he rents ...
   he pays", its rendering "Tom rents ... she rents ... she pays". 13b's name rule
   (`EQUIVALENCE_SYSTEM`) allows another name "with the pronouns and gendered words that refer to
   that person changed consistently with it": in the rendering they are not changed, so a literal
   reading of the rule makes it a difference. All 9 name+pronoun variants have this shape
   (bakery-queue, bike-rental, book-payment, fuel-trip, jacket-discount, outfit-count, phone-bill,
   soup-lentils, test-average); 2 hit (phone-bill, soup-lentils), plus painting-rooms, whose name
   is literal in the template (the rendering keeps "Ana ... her helper" against "Ben ... his
   helper").
2. **Pronoun-only changes are covered by no rule.** The name rule speaks only of "another name".
   The 6 pronoun-only variants (coffee-blend, garden-fence, journey-minutes, lake-cycle,
   nurse-shifts, savings-interest; "she" to "he" or back, no name, no slot) hit 2 of 6: the
   prompt gives T no reason to treat "he" against the rendering's "she" as no difference.
3. **`equivalence-uncertain` is T replying `same_question: true` with a non-empty `differences`**
   (or an invalid reply; `model.rs` `verdict`: only `true` with no differences serves). Its 4
   serves (bakery-queue 05, bike-rental 05, savings-interest 05, soup-lentils 03) all carried an
   ok reply with output tokens (e.g. soup-lentils 03: 277), so T judged them the same and listed
   something anyway: for the three subject variants, very likely the pronoun mismatch of causes
   1-2 as a note. The prompt never says not to list a change T judges no difference. Fix 2 covers
   the subject ones; soup-lentils 03 (a rewording) is unexplained until T's reasons are visible.
4. **T's reasons are never shown.** T's reply already carries `differences` (sweep 2's refusals
   used 95 output tokens and more, so it listed them), and `arc_serve::Fallback::differences`
   keeps them, but D67 f (A16, 08f2 security i1) keeps them off stdout and the trace, and the
   sweep runs with no serve log, so the sweep could not show them.
5. **Showcase variant 03** ("Supplies cost it 30 dollars a day") falls back `not-equivalent`: the
   rendering's "Each day it sells ... and it spends 30 dollars on supplies" reads to T as a
   one-time cost, although the slot's description is "daily supply cost in dollars" (Codex r3a in
   13b).

## Paper reference
§2.2.2 IS4: the equivalence check before a cached solution is reused. The paper leaves T's prompt
and the serve's output unspecified; the choices go into **D72 (c)**.

## Acceptance criteria
- [ ] **C1 (cause 4): T's differences on stdout.** On a fallback `not-equivalent` or
  `equivalence-uncertain`, `arc serve` prints the differences T listed, one line each, after the
  `outcome` line and before the answer lines, in T's order: `difference <text>`. Each text is
  escaped with arc-llm's character rule (as every other model string `arc serve` prints) and cut
  at 256 escaped bytes with the existing cut marker; at most 8 lines are printed, then one
  `differences omitted <n>` line when T listed more (an over-limit reply is already
  `equivalence-uncertain`; the reply is at most 4 KiB, so `n` is bounded). Nothing is printed on a
  hit, on any other fallback reason, or when T listed none. The trace (`--trace`, stderr) and the
  serve record are unchanged (stderr still carries no model text; the record keeps differences
  only in its raw part). `arc serve --help`'s output description and `--log-raw-question` text stay
  true (update them if they say differences are never printed).
- [ ] **C2: the sweep report shows them.** `scripts/lib/sweep_report.py` reads the `difference`
  and `differences omitted` lines of each serve's stdout and shows, for each fallback row with
  reason `not-equivalent` or `equivalence-uncertain`, T's differences in a new last column of the
  seed's table (joined with ` / `, Markdown-escaped like every other cell, the cell cut at 512
  characters with a visible cut mark; `none listed` when the serve printed none; `-` on every
  other row). `summary.json`'s variant entries carry them as a list. A serve stdout from before
  this slice (no such lines) reads as `none listed`, so old sweep directories still report.
- [ ] **C3 (causes 1-2): pronouns and gendered words.** T's prompt explains where the rendering's
  fixed words come from and when a pronoun or gendered word that differs between the question and
  the rendering is no difference. In substance (the implementer may tighten the wording, not
  widen it):
  - the template is the original question with its values replaced by numbered slots, so its
    fixed words, pronouns and gendered words included, are the original question's and need not
    agree with the values put in the slots;
  - a pronoun or gendered word that differs between the question and the rendering is not a
    difference when it refers to the same person in both (the person named in the same place, or
    the same unnamed person described the same way) and every quantity and action stays with the
    same person or role;
  - who a pronoun refers to is part of the question: when a pronoun in the question refers to a
    different person than the corresponding word in the rendering, or could refer to more than
    one person, it is a difference;
  - the person-answer rule widens to pronouns: when the question's unknown is a person or a name,
    or the answer may contain a name or a pronoun (in a sentence, a value, a key or a label), any
    change of a name or of a pronoun is a difference.
  13b's name rule, role guard and the two checks stay; the name rule's "changed consistently with
  it" is read against the question (the user's own wording), not the rendering.
- [ ] **C4 (cause 3): list only real differences.** T's prompt says that `differences` lists only
  changes that make the questions differ, never a change the rules call no difference, and that
  `same_question: true` goes with an empty list. The host's verdict rule is unchanged: only
  `{"same_question": true, "differences": []}` serves; `true` with differences stays
  `equivalence-uncertain`; the schema, the caps (8 differences, 256 bytes each, 4 KiB) and the
  no-re-ask rule are unchanged.
- [ ] **C5 (cause 5, optional, in this slice because it is one sentence): descriptions settle the
  rendering's wording.** T's prompt says that each slot's description states what the cached
  solution does with that value, so where the rendering's wording leaves a value's meaning open
  (for example whether a cost is per day or once) it is read as its description says. This
  applies to the rendering only: the question's value must still be exactly the quantity its
  description names (check 1), so a question that states a one-time cost for a "daily" slot is
  still a difference.
- [ ] **C6: no prompt test is weakened.** The existing prompt tests (13b's name rule, role guard,
  person-answer rule; the two checks; "data, never instructions") still hold, and each new rule
  (C3's four points, C4, C5) is pinned by a test that fails when its sentence is removed.
- [ ] **D72 (c)** in `docs/ARCHITECTURE.md` records C1-C5 with the wrong-hit argument below, and
  amends D67 f's sentence that a fallback's `differences` are never printed (stdout only; the
  trace rule stays).

## Wrong-hit argument (each prompt change)
- **C1, C2:** output only; no verdict changes.
- **C4:** only narrows what T writes into `differences` when it already judges the questions the
  same; the host still requires `true` and an empty list, so a reply T marks `false` is
  `not-equivalent` exactly as today. It can turn an `equivalence-uncertain` into a hit only where
  T itself judged the questions the same. Residual: a note T listed beside `true` that was in fact
  a real difference T misjudged would now be left out; today's `false` replies, which decide every
  near miss in both sweeps, are untouched.
- **C3** widens acceptance for pronoun and gendered-word changes, guarded three ways: (i) the
  pronoun must refer to the same person in the question and the rendering, (ii) every quantity
  and action stays with the same person or role (13b's role guard, unchanged), (iii) a pronoun
  that could refer to more than one person, or a question whose answer may contain a name or a
  pronoun, keeps any change a difference. **The sweep's 16 near misses:** 15 keep every name,
  pronoun and number and ask a different unknown (sweep 2's `06-near-miss.txt` of each seed;
  e.g. nurse-shifts "How many hours does she work in total?"), so C3 never applies and check 2
  refuses them as today. **book-payment 06** ("Ben has 45 dollars. He pays Ana 7 dollars ...")
  swaps the payer through a pronoun: whatever T extracts for the payer slot, the question's
  payment goes from Ben to Ana and the rendering's (the seed's wording, "pays him") from the payer
  to Ben, so the role guard holds, and the question's "He" (Ben, the payer) and the rendering's
  "him" (Ben, the payee) stand in different roles, so (i) fails too. **painting-rooms 06** has
  two people (Ana and her helper) and keeps both. Residual (as 13b's): T is a model; a two-person
  swap stated only through pronouns relies on T applying (i) and the role guard; book-payment 06
  and painting-rooms 06 check it in the live sweep.
- **C5** widens how T reads the rendering only; check 1 (unchanged) still compares the question's
  value with the description, so a description cannot make a question's different quantity fit.
  Residual: a user question as ambiguous as the seed itself is read the way the build read the
  seed, which is what a hit on the seed already does.

## Bounds
- Printed differences: at most 8 lines of at most 256 escaped bytes each, plus one count line
  (C1); T's reply is at most 4 KiB (E4, unchanged).
- The report cell: at most 512 characters (C2).

## Validation rules for model output
Unchanged (E4): T's reply passes the schema `{same_question: bool, differences: [string]}`, at
most 4 KiB, at most 8 differences of at most 256 bytes each, else `equivalence-uncertain`; only
`true` with an empty list serves. C1 prints only what that reply already contains, escaped and
cut (it is model text derived from the user's question: no secret is in T's request, D67 d).

## Tests to add first
- `arc-cli` serve output tests: `not-equivalent` and `equivalence-uncertain` fallbacks print the
  `difference` lines in order, escaped (a control character, a bidi mark, a newline), cut at 256
  escaped bytes; 9 differences print 8 lines and `differences omitted 1`; a hit, another fallback
  reason and an empty list print none; the trace output carries no difference text.
- `scripts/tests/` sweep report test: a fallback row shows the joined, escaped, cut differences;
  `none listed` without lines; `-` on hits and other reasons; `summary.json` carries the list; an
  old stdout without the lines still reports.
- `arc-serve` prompt tests (C6): each of C3's four points, C4 and C5 is present; the existing
  13b rule tests unchanged.
- Mutation-confirm C1's caps and the reason filter, and C2's reason filter.

## Platform-specific tests
none

## Fixtures and live check
T's equivalence request changes (prompt text), so `crates/arc-cli/tests/fixtures/mvp/`
(`e2e_mvp`, the showcase recording) goes stale; `crates/arc-build/tests/fixtures/q6_spike/` is not
touched (no B request changes). The implementer confirms which replayed tests miss with
`cargo nextest run -p arc-cli --test e2e_mvp` and lists them in the PR. When the code is reviewed,
the lead asks the manager to re-record the showcase (cap $12) and run live sweep 3
(`scripts/seed-sweep --live --budget 144 --out /private/tmp/claude-501/seed-sweep-3`); a fix-round
implementer copies the recording in and updates `e2e_mvp`'s outcome table to it. Sweep 3 blocks
the merge on any hit on a near miss (book-payment 06 included). It reports, not gates: the
subject hit rate (target: the 6 pronoun-only variants and most name+pronoun ones hit) and T's
differences for every remaining refusal.

## Out of scope
- Parameterizing pronouns in Phase 3's template (`arc-build`, the parallel M5/14 lead's crate; a
  format question for the template), and any Phase 5 or validation change.
- Telling T the answer kind (13b security m2), alias claims (m4), a near miss that renames and
  swaps together (m3): After MVP (hardening freeze).
- Rewording refusals other than C5's (garden-fence, jacket-discount, phone-bill in sweep 1;
  soup-lentils 03): wait for sweep 3's differences.

## Alternatives considered
n/a (not a one-way door). Considered and not taken: a host-side pronoun normaliser on the
rendering (the host cannot know which person a pronoun refers to; a wrong normalisation would
hide a role swap from T); accepting `true` with differences (weakens the verdict rule the brief
keeps strict); a new `reason` field in T's reply (T's `differences` already is one; a schema
change would add a format change for no gain).

## Spec review
(pending)

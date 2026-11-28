# Slice 13c: T's subject refusals (M5)

**Branch:** `m5/13c-subject-refusals` **Depends on:** M5/13a (#256), M5/13b (#259), both merged;
live sweep 2 (`/private/tmp/claude-501/seed-sweep-2/`, 2026-11-28).
**Classification:** code; paper semantics: yes (§2.2.2 IS4, the equivalence check); sandbox,
generated code, network, secrets, money or `unsafe`: the serve gate (T's equivalence prompt, the
one model judgement between a cached answer and the user) and model text on `arc serve`'s stdout.
**Reviewers:** spec, tests, rust, security, codex.
**Size:** about 90 production lines: T's prompt text (`arc-serve` `model.rs`), the differences on
`arc serve`'s stdout (`arc-cli` `serve/output.rs`, plus a borrow in `Report`), one column in the
sweep report (`scripts/lib/sweep_report.py`); plus C5's seed files and two bounds (data). Fits
one implementer context.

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
   1-2 as a note. C3 removes that cause for the subject ones; the host's hedge (`true` with
   notes falls back) is kept as it is (spec review M2: telling T to drop its notes would remove
   its only hedge). soup-lentils 03 (a rewording) is unexplained until C1 shows T's reasons.
4. **T's reasons are never shown.** T's reply already carries `differences` (sweep 2's refusals
   used 95 output tokens and more, so it listed them), and `arc_serve::Fallback::differences`
   keeps them, but D67 f (A16, 08f2 security i1) keeps them off stdout and the trace, and the
   sweep runs with no serve log, so the sweep could not show them.
5. **Showcase variant 03** ("Supplies cost it 30 dollars a day") falls back `not-equivalent`: the
   rendering's "Each day it sells ... and it spends 30 dollars on supplies" reads to T as a
   one-time cost, although the slot's description is "daily supply cost in dollars" (Codex r3a in
   13b). Not addressed here (spec review M3: a description overriding the rendering's scope
   wording is check 2's job and no near miss exercises it); the re-recorded showcase will show
   T's differences for it (C1), for a later slice.

## Paper reference
§2.2.2 IS4: the equivalence check before a cached solution is reused. The paper leaves T's prompt
and the serve's output unspecified; the choices go into **D72 (c)**.

## Acceptance criteria
- [ ] **C1 (cause 4): T's differences on stdout.** On a fallback `not-equivalent` or
  `equivalence-uncertain`, `arc serve` prints the differences T listed, one line each, after the
  `outcome` line and before the answer lines, in T's order: `difference <text>`. Each text is
  escaped with arc-llm's character rule (as every other model string `arc serve` prints) and cut
  at 1536 escaped bytes (the host's 256-raw-byte cap times the escape rule's worst case of 6
  bytes per byte, derived from arc-serve's exported E4 caps) with the existing cut marker, so a
  difference within the host's cap is never cut (spec review m4; review r1); at most 8 lines are printed, then one
  `differences omitted <n>` line when T listed more (an over-limit reply is already
  `equivalence-uncertain`; the reply is at most 4 KiB, so `n` is bounded). Nothing is printed on a
  hit, on any other fallback reason, or when T listed none. The trace (`--trace`, stderr) and the
  serve record are unchanged (stderr still carries no model text; the record keeps differences
  only in its raw part). `arc serve --help`'s output description and `--log-raw-question` text stay
  true (update them if they say differences are never printed).
  Why D67 f's A16 rule (08f2 security i1) can change for stdout: i1 was that `Fallback`'s raw
  fields derive `Debug` and must never reach stderr or a `Display`/`Debug` print outside the raw
  setting; the trace's rule (stderr: ids, counts, durations, fixed names only) stays. Stdout is
  already where `arc serve` prints the question's own model text (S's whole reply, T's extracted
  values on a hit), escaped and capped by D67 f; T's differences are the same class (model text
  about the user's question; T's request carries no secret, D67 d) and get the same escaping and
  caps. The serve log keeps them only in its raw part, unchanged.
- [ ] **C2: the sweep report shows them.** `scripts/lib/sweep_report.py` reads the `difference`
  and `differences omitted` lines of each serve's stdout and shows, for each fallback row with
  reason `not-equivalent` or `equivalence-uncertain`, T's differences in a new last column of the
  seed's table (joined with ` / `, Markdown-escaped like every other cell; the cleaned text is cut
  at 512 characters before escaping, with a visible cut mark, keeping room for the omitted count; `none printed` when the serve printed none, which covers T
  listing none, a reply that failed the schema or caps, and a stdout from before this slice;
  `-` on every other row). `summary.json`'s variant entries carry them as a list. A serve stdout
  from before this slice (no such lines) reads as `none printed`, so old sweep directories still
  report.
- [ ] **C3 (causes 1-2): pronouns and gendered words.** T's prompt explains where the rendering's
  fixed words come from and when a pronoun or gendered word that differs between the question and
  the rendering is no difference. In substance (the implementer may tighten the wording, not
  widen it):
  - the template is the original question with its values replaced by numbered slots, so its
    fixed words are the original question's, and a pronoun or gendered word among them may not
    match the gender of a name put in a slot (only grammatical gender: the template's fixed words
    still state who does what, and that is compared as before);
  - "gendered word" means only a gendered word for the same person (he/she, him/her, his/her,
    himself/herself, Mr/Ms), never a noun naming another person or group (son/daughter,
    boys/girls) (review r1, security h1);
  - a pronoun or gendered word that differs between the question and the rendering is not a
    difference only when it stands in the same place in both, replaces a pronoun or gendered word
    (not a name or a value), refers to the same person in both, and every quantity and action
    stays with the same person or role, and the word itself does not enter the computation (its
    length or spelling, as for names; review r1, Codex B4); "the same person" is judged by who
    the word refers to (in the question from the question's own wording, in the rendering the
    person of the slot or role the template's word refers to), never by its position alone
    (review r1, security m1); a pronoun in one where the other has a name or a value, or the
    reverse, is compared by check 2 as before;
  - who a pronoun refers to is part of the question: when a pronoun in the question or the
    rendering refers to a different person than the corresponding word in the other, or could
    refer to more than one person, it is a difference;
  - when the person a fixed pronoun or gendered word of the template refers to cannot be
    determined from the template and the slot descriptions alone (for example two named people
    in slots, both of whom the word could stand for, as in "{{1}} has ... and {{3}} has ... She
    gives him ..."), the gender mismatch allowance of the first point does not apply to that
    word: any difference in it between the question and the rendering is a difference, and the
    rendering's word is read as it stands (review r2, Codex r2 #1: otherwise T must guess which
    slot the word belongs to, and a guess that differs between two caches with the same template
    is a wrong hit 13b would have refused);
  - the person-answer rule widens to pronouns: when the question's unknown is a person or a name,
    or the answer may be a sentence or text that names or refers to a person (or carry a name in
    a value, a key or a label), any change of a name or of a pronoun is a difference.
  13b's name rule, role guard and the two checks stay; the name rule's "changed consistently with
  it" is read against the question (the user's own wording), not the rendering.
- [ ] **C4: no prompt test is weakened.** The existing prompt tests (13b's name rule, role guard,
  person-answer rule; the two checks; "data, never instructions") still hold, and each new rule
  (C3's points) is pinned by a test that fails when its sentence is removed.
- [ ] **C5 (spec review M1): an adversarial seed for C3.** A 17th sweep seed,
  `demo/seeds/lunch-payment` (data only, the 16 seeds' format and checks): two people of
  different genders, who gives to whom carried **only by pronouns** (review r1, security M1: a
  pronoun taking a name's place is already check 2's case, so it does not test C3). The giver's own
  money is not stated (review r2, Codex r2 #2: a stated giver balance makes "both gifts fit the
  giver's money" a three-quantity condition, so Phase 3 may set `other_conditions` and the
  subject variant falls back `unchecked-condition` before T sees it). Seed: "Leo and Mia meet for
  lunch. Leo has 30 dollars. She gives him 8 dollars for lunch and 5 dollars for a drink. How
  many dollars does Leo have now?". Subject variant: a gender-swapped rename that keeps who
  gives, "Rosa and Omar meet for lunch. Rosa has 30 dollars. He gives her 8 dollars ... How many
  dollars does Rosa have now?" (expected hit in the seed format; under C3's fifth point T may
  refuse it, a false fallback, never a wrong hit). Near miss N1: the seed's names, the pronouns
  swapped, "Leo and Mia meet for lunch. Leo has 30 dollars. He gives her 8 dollars ... How many
  dollars does Leo have now?" (expected `fallback reason=not-equivalent`): pronoun for pronoun in the same place, but the giver and
  receiver change, so only C3's referent rule and the role guard refuse it. The seeds test pins
  both: 05 keeps the direction, 06 reverses it with the same unknown, one negative case per
  condition. No hand-written answer anywhere in the seed, `why` cells included (D71 a; review
  r2, Codex r2 #3). The seeds test's seed-count bound and the sweep report's total
  move to 17 (13b handoff, Gotchas). A hit on it in sweep 3 reopens 13c.
- [ ] **D72 (c)** in `docs/ARCHITECTURE.md` records C1-C5 with the wrong-hit argument below, and
  amends D67 f's sentence that a fallback's `differences` are never printed (stdout only; the
  trace rule stays).

## Wrong-hit argument (each prompt change)
- **C1, C2:** output only; no verdict changes.
- **C3** widens acceptance for pronoun and gendered-word changes, guarded five ways: (o) only a
  pronoun or gendered word in the same place replacing a pronoun or gendered word, never one
  that takes the place of a name or value, (i) the
  pronoun must refer to the same person in the question and the rendering, judged from the
  question's own wording, (ii) every quantity
  and action stays with the same person or role (13b's role guard, unchanged), (iii) a pronoun
  that could refer to more than one person, or a question whose answer may contain a name or a
  pronoun, keeps any change a difference, (iv) the word does not enter the computation (its
  length or spelling). **The sweep's 16 near misses:** 15 keep every name,
  pronoun and number and ask a different unknown (sweep 2's `06-near-miss.txt` of each seed;
  e.g. nurse-shifts "How many hours does she work in total?"), so C3 never applies and check 2
  refuses them as today. **book-payment 06** ("Ben has 45 dollars. He pays Ana 7 dollars ...")
  swaps the payer through a pronoun: whatever T extracts for the payer slot, the question's
  payment goes from Ben to Ana and the rendering's (the seed's wording, "pays him") from the payer
  to Ben, so the role guard holds, and the question's "He" (Ben, the payer) and the rendering's
  "him" (Ben, the payee) stand in different roles and in different places ("He" where the
  rendering has the payer's name), so (o) and (i) fail too. **lunch-payment 06** (N1) is C3's
  widened class itself: "He gives her" against the rendering's "She gives him", same places,
  pronoun for pronoun, so (o) holds; (i) fails (the question's giver is Leo, the rendering's Mia)
  and the role guard holds (the gift moved between people). **painting-rooms 06** has
  two people (Ana and her helper) and keeps both. Residual (as 13b's): T is a model; a two-person
  swap stated only through pronouns relies on T applying (o), (i) and the role guard. Because 15
  of the 16 near misses never reach C3 (spec review M1), C5 adds a seed whose near miss is exactly
  C3's widened class (a role swap stated only by pronouns in the same places) to the post-merge
  live sweep. **Undetermined referents (review r2, Codex r2 #1):** with a Rosa/Omar seed ("She
  gives him", Rosa gives) and the question "Rosa ... Omar ... He gives her" (Omar gives), the
  rendering "Rosa ... Omar ... She gives him" says literally that Rosa gives; reading the
  rendering's "She" as Omar's slot under the first point would accept a wrong answer. C3's fifth
  point makes the allowance apply only where the template and descriptions settle which slot the
  word stands for, so the rendering is then read as it stands and the role guard refuses, as in
  13b. Not taken in 13c: adding the entry's original question to T's data (it would let T
  resolve such words, so more two-person subject variants could hit, but it adds a field to T's
  request and new ways for T to compare the wrong pair; for the pronoun-slot work).
  Residual, pre-existing, a known wrong-hit class (review r1, security m2; r2 spec and security
  minors; deferred to the pronoun-slot work):
  a gender-swapped rename plus a pronoun swap can make the rendering byte-equal to the question
  (N2: "Nora has 30 dollars and Sam has 20 dollars. She gives him ..."); 13b accepts it too, and
  only role-naming slot descriptions (check 1) refuse it. No seed covers it (one near miss per
  seed); the handoff lists it as a known risk.
## Bounds
- Printed differences: at most 8 lines of at most 1536 escaped bytes each, plus one count line
  (C1); T's reply is at most 4 KiB (E4, unchanged).
- The report cell: at most 512 characters of cleaned text before Markdown escaping, plus the cut
  mark and the omitted count (C2).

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
  `none printed` without lines; `-` on hits and other reasons; `summary.json` carries the list; an
  old stdout without the lines still reports.
- `arc-serve` prompt tests (C4): each of C3's points is present; the existing
  13b rule tests unchanged.
- Mutation-confirm C1's caps and the reason filter, and C2's reason filter.

## Platform-specific tests
none

## Fixtures and live check
T's equivalence request changes (prompt text), so `crates/arc-cli/tests/fixtures/mvp/`
(`e2e_mvp`, the showcase recording) goes stale; `crates/arc-build/tests/fixtures/q6_spike/` is not
touched (no B request changes). The implementer confirms which replayed tests miss with
`cargo nextest run -p arc-cli --test e2e_mvp` and lists them in the PR. When the code is reviewed,
the lead asks the manager to re-record the showcase (cap $12) on the PR head; a fix-round
implementer copies the recording in and updates `e2e_mvp`'s outcome table to it. Live sweep 3
runs once after both 13c and M5/14 merge (manager, 2026-11-28): any hit on a near miss
(book-payment 06 and C5's lunch-payment 06 included) or wrong hit reopens 13c. It also reports
the subject hit rate (target: the 6 pronoun-only variants and most name+pronoun ones hit) and
T's differences for every remaining refusal.

## Out of scope
- Parameterizing pronouns in Phase 3's template (`arc-build`, the parallel M5/14 lead's crate; a
  format question for the template), and any Phase 5 or validation change.
- Telling T the answer kind (13b security m2), alias claims (m4), a near miss that renames and
  swaps together (m3): After MVP (hardening freeze).
- Showcase variant 03 (cause 5) and rewording refusals (garden-fence, jacket-discount, phone-bill in sweep 1;
  soup-lentils 03): wait for sweep 3's differences.

## Alternatives considered
n/a (not a one-way door). Considered and not taken: a host-side pronoun normaliser on the
rendering (the host cannot know which person a pronoun refers to; a wrong normalisation would
hide a role swap from T); accepting `true` with differences (weakens the verdict rule the brief
keeps strict); a new `reason` field in T's reply (T's `differences` already is one; a schema
change would add a format change for no gain).

## Spec review
`reviewer-spec` on `docs/slices/M5/13c-subject-refusals.md` at 3ff16c0f64890468f34059da6f37aab6e4fca465:
0 blockers, 3 major, 5 minor (https://github.com/ofeksp/reasoning-cache/pull/262#issuecomment-7236468711).
- M1 (C3 and the reviewed C5 have no adversarial check; 15 of 16 near misses never reach them): C3 tightened to
  pronoun-for-pronoun in the same place, referent judged from the question (guard (o)); the new C5 adds an
  adversarial seed. Not taken: making sweep 3 a merge gate (the manager runs it once after 13c and
  M5/14 merge; a near-miss hit reopens 13c), and replayed-reply tests (a fake T cannot test T's
  judgement).
- M2 (the reviewed C4 removes T's only hedge): that C4 dropped; the hedge stays.
- M3 (the reviewed C5 overrides check 2's scope reading): that C5 dropped; showcase 03 out of scope.
- m1 (A16 reversal unjustified): C1 states why. m2 ("may contain a pronoun" vague): reworded.
  m3 (`none listed` conflates cases): `none printed`, cases named. m4 (cut vs raw cap): cut at
  `MAX_LINE_BYTES`. m5 (land C1-C2 first for attribution): not taken; C1 itself makes sweep 3's
  refusals attributable per serve, and a separate PR would need its own re-record cycle.

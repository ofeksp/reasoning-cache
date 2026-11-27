# Slice 08: invocation IS1–IS4 and gated `serve()` with S fallback (M5)

**Branch:** `m5/08-invocation-serve` (this spec only, PR #181); each sub-slice `m5/08<x>-<name>`, its own PR
**Depends on:** M5/05 (embedder wiring, D63), M5/06 (Q6, D65), M5/07 (tracing, D66) merged first
**Classification:** code; paper semantics: yes (§2.2.2, Figure 1); money: yes (T on every hit, S on
every miss); sandbox, generated code, network, secrets, money: yes (serves model-written code on
untrusted questions, spends, writes a local log)
**Reviewers:** spec, tests, rust, security, codex on every code sub-slice (08a: tests, rust, codex)
**Size:** about 2,450 production lines in nine sub-slices of 200–450 (table below; 08e split in two, 2026-11-26; 08f split in two, 2026-11-26)
**Decision:** D67 (one row, parts a–g, each added by the sub-slice that implements it)

**One-way door:** yes: the on-disk manifest (v3), a trust boundary (model and question text
decide whether a cache answer is served), B's Phase 3 reply schema, and a user-accepted roadmap
item amended (item 2's re-render check, escalated below).

## Goal
Serve a question from a built, signed cache as §2.2.2 does (IS1 entry search, IS2 extraction by T,
IS3 dispatch in a fresh Context, IS4 named results plus narration) inside a gated `serve()`
(Figure 1) that falls back to S on a miss or on any failed or uncertain step, so that the next
slice's `e2e_mvp` can show: seed variants (reworded, new numbers, both) **hit with the right
answer**; the unrelated question and the near misses go to S ("0 of the near misses served").

## Paper reference
§2.2.2 IS1–IS4 and Figure 1 (`serve`: cache first, any miss or `CacheInvocationError` → `llm`).
§2.2.1 registration (both keys, parameter descriptions). The paper gives no threshold, margin,
answer check, extraction checks, cost rule, provenance or log: all of that is this project's
policy (D67), recorded as such. The paper says invocation needs only T and the CPU; the T
equivalence check (D) keeps that (no S, B or J on a hit).

## Decisions (escalated; answered by the user, 2026-11-25)
The user answered E1–E4 on 2026-11-25 through the manager's question card, each time choosing
the recommended option, quoted here as given:
- E1: "B writes types (Recommended)": typed Phase 3; the user re-records Q6 after 08b merges
  (D65 command, cap $4.00); the manager runs live-lite on the new `main`.
- E2: "Numbers + T check (Recommended)": number pairing + exact-render fast accept + one T
  equivalence call; `e2e_mvp` must measure near misses that keep the numbers.
- E3: "Only between entries (Recommended)".
- E4: "Accept + label (Recommended)": witnessed/extrapolated labels; the build-time variant check
  (option d) goes to M6 (handoff item for `docs/PLAN.md`).
- Manager, same day: the lead's own calls stand, except that the per-serve cap is
  **configurable**, default $0.50 (CLAUDE.md: what the paper leaves open is configurable; E6).

The options as they were put:

- **E1 (user: spend).** Where the machine-checkable type and range come from.
  **(recommended) A1:** B's Phase 3 writes them (per-parameter kind, shape and bounds, a closed
  list of cross-parameter conditions with an "other conditions" flag, and the answer's kind and
  bounds; B1), as the user's M5 hook asked ("every Phase 3 parameter carries an explicit type …
  next to its valid range"). B's Phase 3 and Phase 4 request bytes change, so the real Q6
  recording (`crates/arc-build/tests/fixtures/q6_spike/`) no longer replays: 08b deletes it and
  **the user** re-records it after the merge with D65's command (only the user runs it; hard cap
  $4.00, expected about $0.06, as on 2026-11-25). **A2:** the host derives the kind from the seed value and
  `format_example` (integral number without `.` → integer, other number → number, string → text),
  no bounds; no spend, weaker (no sign or bounds; a coincidentally integral seed misclassifies).
  Codex proposed A2 plus host-recognised range phrases ("non-negative integer"); see Alternatives.
- **E2 (user: amends roadmap item 2).** The roadmap asks that "the template re-rendered with the
  extracted values matches the question". An exact or normalised re-render can never match a
  *reworded* variant, which the MVP requires to hit. **(recommended)** Replace it by three layers,
  all required (D): value accounting on the CPU, the exact re-render as a fast accept, and
  otherwise one T equivalence call ("same question as the re-rendered template?"). **Other
  options:** (b) re-render only (reworded variants miss: the MVP's "reworded" and "both" items
  would have to be dropped); (c) a host-written grammar per problem class (Codex's draft: precise,
  but hand-written per class and does not scale past the seed); (d) J (Opus) as the equivalence
  judge (about S's cost per hit, defeats ARC; kept as an M6 ablation option).
  **Residual of the recommendation (spec review M3):** a near miss that keeps the seed's numbers
  and changes only the relation or the unknown ("how many *more* in the morning?") passes the
  CPU layer; only T's single equivalence verdict refuses it. Scripted T replies (G4) cannot show
  that Haiku refuses it: that evidence is the next slice's `e2e_mvp` on recorded real T replies.
  An extra quantity in digits or in number words is refused on the CPU alone (D4).
- **E3 (user: the margin, roadmap item 2 and PLAN "margin from the dev set").** The MVP cache has
  one entry, so there is no runner-up. **(recommended)** (a) the margin applies only between
  distinct entries; with one entry it is "not applicable" and logged; it becomes real with the
  M6 master cache. (b) Treat the threshold as the runner-up: a one-entry hit needs
  `score ≥ min_score + min_margin` (renames the threshold; the dev set calibrates both anyway).
  (c) Score the question against a fixed set of negative texts shipped with the calibration file
  and require the margin over the best of them (a real runner-up, but a second artefact to
  calibrate and keep).
- **E4 (user: "an unchecked cache answer is never served").** The checks above verify the
  question, the values and the answer's *shape and kind*; nothing at serve recomputes the answer
  *value*, and Stage 2 only ever ran the seed question, so a root that is wrong away from the
  seed values is served on a new-numbers variant (test 13 pins it). **(recommended)** (a) accept
  it for the MVP as "checked" = the item-2 checks, label every hit `witnessed` or `extrapolated`
  (D6), and widen the tested region with G's variants in M6. (b) Extrapolated hits fall back to
  S (the MVP's "different numbers" variants would miss). (c) An S or J spot check of
  extrapolated hits (costs about S per checked hit). (d) Off-seed evidence at build: Stage 2 adds
  a round on a variant question with other values (from G or B), solved by S, which the root
  must match; a hit away from every tested tuple still has no check, but the root was shown to
  generalise at least once (about $0.10–0.40 more per build; M6 work with G). Already in the
  recommendation: an entry whose B said it has conditions the host cannot check
  (`other_conditions`) serves only witnessed tuples (D3), and the answer must fit B's answer
  contract (E3), which catches a root that truncates where the class needs whole numbers only
  when the truncation leaves the contract.
- **Lead decisions (recorded, not escalated):** new crate `arc-serve`; runner-up = best *other*
  entry; cache load errors are errors (exit 1), not paid fallbacks; S's model id declared at
  build or `unknown`. Each has its alternative under Alternatives. (The per-serve cap was a
  constant in the first text; the manager made it configurable, E6.)

**Terms.** An *entry* is one registered entry record with its two keys (template and seed
query, §2.2.1); several entries may share a root function. *Other entry* means another record,
whatever its root.

## Sub-slices (merge order)

| # | What | Prod lines | Files (production) | Notes |
|---|---|---|---|---|
| 08b | Typed Phase 3 (E1: contracts, conditions, answer contract), the shared contract check, `From<&Parameter>`; the entry record is unchanged | ~350 | `crates/arc-build/src/{artifacts,phases,prompts,validate,root,lib}.rs`, `crates/arc-build/src/schema*` (Phase 3 schema), fixtures: `crates/arc-cli/tests/fixtures/build/*` regenerated free, `crates/arc-build/tests/fixtures/q6_spike/*` (E1) | after #180 (tracing) |
| 08c | Entry record gains contract, answer, tested tuples; manifest v3 with them and provenance (models, embedder profile, primitives); load refusals | ~450 | `crates/arc-build/src/{root,store,driver,lib}.rs`, `crates/arc-cli/src/{build,embedder}.rs` (pass the profile and model ids), `docs/ARCHITECTURE.md` | one version bump, so the record and the format change together (spec review M1) |
| 08d | `arc-serve` pure core: calibration file, IS1 selection, contract and range checks, value accounting, render and fast accept, coverage label, outcome types | ~400 | new `crates/arc-serve/{Cargo.toml,src/*}`, root `Cargo.toml` (member), `crates/arc-build/src/{validate,lib}.rs` (export the D37 numeral matcher) | no model calls |
| 08e1 | The serve's model calls and dispatch, each on its own: serve extraction (round 0, no re-ask), dispatch of a loaded entry, the equivalence call, the S call, the per-serve budget | ~350 | `crates/arc-serve/{Cargo.toml,src/*}`, `crates/arc-build/src/{implement,cost,root,lib}.rs` (public dispatch of a loaded entry, round-0 extraction without re-ask, metered single call), `Cargo.lock` | split from 08e (below) |
| 08e2 | `serve()` wiring: the session, the serve flow in E2's order, E7's result | ~300 | `crates/arc-serve/{Cargo.toml,src/*}`, `crates/arc-build/src/test_support.rs`, `guests/<new fixture>` if no existing guest fits a test | after 08e1 |
| 08f1 | The serve log's store: the log directory, the append-only writer (rotation, record cap, modes, owner, links, locking), the secret-scan gate, the keyed digest, the store-path check | ~200 | `crates/arc-serve/src/{log*.rs,lib.rs}` (module and exports only), `crates/arc-serve/Cargo.toml` and `Cargo.lock` if a workspace dependency is added, `crates/arc-build/src/store/key.rs` (one derive-only `StoreKey` method for the keyed digest, approved by the manager 2026-11-26; no key bytes exposed) | after 08e2 (#217); split from 08f (below) |
| 08f2 | The serve log's record: what `serve()` returns and logs (F1's fields, errors included), the raw-text setting, the T-refusal cost | ~250 | `crates/arc-serve/src/{log*.rs,flow,session,lib,check,model,money,error}.rs` (hooks and the result reshape), `crates/arc-build/src/cost.rs` (the settled-cost report; manager, 2026-11-26: `phases.rs` only if `cost.rs` cannot carry it and only after PR #218, 09a, merges) | after 08f1 |
| 08a | clap replaces lexopt | ~200 | root `Cargo.toml`, `Cargo.lock`, `crates/arc-cli/{Cargo.toml,src/args.rs,src/lib.rs}`, `deny.toml` if needed | before 08g |
| 08g | `arc serve`, `arc build --source-model`, e2e on replay, committed serve fixtures, the store-path and log calls (G5), the input-scan fix | ~380 | `crates/arc-cli/{Cargo.toml,src/{serve,args,lib,build}.rs}`, `crates/arc-cli/tests/{e2e_serve_cli.rs,fixtures/serve/*}`, `crates/arc-cli/tests/regenerate_embeddings.rs`, `crates/arc-build/src/driver.rs` (input-scan fix, pending the manager) | after 08f2 (r1b) |

This spec lands alone in PR #181 (docs only). Each sub-slice is then its own PR with its own
approval request and handoff; D67's row grows by the part each one implements. The file list was
approved by the manager (2026-11-25). 08b and 08c wait for #180 (tracing, D66) to merge; 08d
needs the contract types of 08b and an `arc-build/src` export, so it waits too.

## Acceptance criteria

### 08b: typed parameters (D67 a)
- [ ] **B1** Phase 3's reply gives every parameter, besides today's fields, a **contract**: a
  `kind` for its scalar leaves (`integer`, `number`, `money`, `percent`, `text`, `boolean`, or
  `mixed` for a list, table or record whose leaves differ, e.g. a name column beside counts:
  each leaf a finite number or a text leaf, no bounds; amended in 08b review), a
  `shape` (`scalar`, `list`, `table` (rows of scalars) or `record`, so §2.2.1's tables and lists
  stay single parameters and D61's value shapes all stay describable), and inclusive `min` and
  `max` (a number or null) for numeric leaves. At the top level the reply adds the **answer
  contract** (the kind and bounds every valid instance's final answer has, e.g. a whole number
  of apples) and the **conditions** between parameters from a closed list
  (`integral_product(i, j)`, `integral_quotient(i, j)`, `at_most(i, j)`, slots by number) plus
  `other_conditions: bool` when `valid_range` states any restriction, on one parameter or
  between several, that the contract and the list cannot express (e.g. "a multiple of 5";
  amended in 08b review). A condition on a `percent` slot uses its value / 100 (33 for "33%"
  is 0.33 in `integral_product`). The whole-number test of a condition is **exact, with no
  floating-point tolerance**: each operand is read as the decimal JSON writes for it (the
  shortest form that reads back to the same number, so `0.33` is 33/100) and the product or
  quotient is decided in exact integer arithmetic; an operand with more than 18 significant
  digits, or a result the exact arithmetic cannot hold, breaks the condition (errs towards S).
  (Amended twice in 08b review: a relative 1e-9, then a 4-ULP tolerance, each admitted x.5 for
  large or tiny values; both rested on the assumption that a float tolerance can decide
  whole-numberness, which this drops.) A `mixed` seed must hold both a number and a text leaf
  (a plain list of counts is not `mixed`). `valid_range`
  stays free text for T and for people. A name outside the listed ones is refused by the host,
  whatever the schema can express (D61's reply checker refuses `enum`, `reply.rs:214`).
- [ ] **B2** Phase 3 validation (re-asked like D37's other problems) refuses: bounds on a
  non-numeric kind; `min > max` (compared exactly, integers beyond 2^53 included); a seed value
  that does not fit its contract
  (every leaf: kind, bounds); an integer outside ±2^53; a list, table or record outside 1..=64
  elements per level; a text leaf over 256 bytes or containing `{{`; a condition naming a slot
  out of range or a non-numeric slot, or one the seed values break; an answer contract whose
  bounds are inconsistent or that Phase 1's expected output (read by D37's numeral rules; a
  non-finite reading breaks it, and an integer answer must read as an integer numeral, not a
  fraction) breaks; record field names that are blank, over 256 bytes, hold `{{` or control
  characters; more than 16 conditions. A non-finite number cannot reach these rules: the JSON
  parser refuses it, as a reply error (not re-asked). A slot number spelled `1.0` is slot 1.
  `percent` is the number before `%` (25 for "25%"), `money` is in currency units (2.5 for
  "$2.50"), and the prompt says so.
- [ ] **B3** One shared `From<&Parameter> for ParameterSpec` (applying `canonical_range`) replaces
  Stage 2's mapping and the Q6 test's own; T's request bytes are unchanged (pinned by the existing
  byte-identity test).
- [ ] **B4** One **contract check** (leaf kinds, bounds, sizes, ±2^53, the listed conditions) is
  shared by B2's seed check, every Stage 2 extraction (a T value that breaks it fails the round
  before dispatch, so no saved tuple can break its contract) and serve's D3. An accepted
  `integer` leaf is dispatched as a JSON integer (`3.0`, `1e2` and `-0` become `3`, `100`, `0`).
  The rules that need only the contracts (bounds, kinds, conditions' slots) are checkable on
  their own, without the seed or Phase 1's output, so 08c's loader can re-check a saved entry.
- [ ] **B5** Fixtures: the scripted `arc-cli` build fixtures and their `embeddings/` records are
  regenerated (free, the documented commands). The real Q6 recording is stale with A1: 08b
  deletes it (`q6_spike_replay` then skips) and the handoff asks **the user** to re-record it
  with D65's command right after the merge (hard cap $4.00, expected about $0.06; only the user
  runs it, D65), and the manager to run `scripts/live-lite` (D64) on the new `main`, which sends
  the new Phase 3 schema to Haiku. Until the re-record, `gate test` has no test on real Opus B
  replies (accepted gap; spec review).

### 08c: entry record, manifest v3 and provenance (D67 b)
- [ ] **C0** A validated root's entry record carries, besides today's fields: the parameter
  contracts in slot order, the conditions, `other_conditions`, the answer contract, the **answer
  output** (the root's planned output when it has exactly one; with several, none, and every
  serve of that entry falls back with `answer-missing`: a golden-value match could pick an
  output that only coincides with the answer, spec review), and the **tested tuples**: the
  distinct value tuples, in slot order, that passed Stage 1 and each passing Stage 2 round (at
  most `1 + N`).
- [ ] **C1** `save` writes version 3: a top-level `provenance` with `models` (`source`, `builder`,
  `judge`, `target`: the configured model id and fallback chain (D17) of each role of the build's clients; `source` is the id
  declared by the caller, or `unknown`; never the current S default), `embedder` (`profile` as 64
  lower hex and `dim`) and `primitives` (whether dispatched functions had model primitives at
  build); each entry adds its contracts, conditions, `other_conditions`, answer contract, answer
  output (or null) and `tested`. A model id must match `[A-Za-z0-9._:-]{1,64}` (a declared S id
  that does not is refused) and the **whole serialised manifest** passes `arc-llm`'s secret scan
  before it is written (a hit refuses the save and writes nothing; spec review, widened in 08c
  review: a T value in a tested tuple could carry a key). No
  timestamps, so equal caches still serialise byte-identically (D45 b, D52).
- [ ] **C2** `load`, after the MAC and before re-embedding or compiling: refuses version 2 (and any
  other) with `UnsupportedVersion` (the CLI adds "rebuild the cache"); refuses a manifest whose
  embedder profile or dimension differs from the caller's embedder, or whose caller identity
  does not match the caller's embedder (`EmbedderMismatch`, both ids printed, both hex; a profile
  that is not 64 lower hex is refused without being echoed); refuses (as `EntryInvalid`) a
  contract, condition or answer contract that B2 would refuse, tested tuples that no build
  writes (none, more than `1 + max N`, duplicates by value, non-canonical integer leaves, the
  wrong arity, failing B4's check, or a first (Stage 1) tuple breaking B2's seed-only rules such
  as the `mixed` rule), an answer output that is not the root's single planned output; and (as
  `Provenance`, which names the role, never the id) a model id outside C1's pattern. Every
  manifest field must be present (an explicit `null` where allowed), as D45 b requires. Amended
  in 08c review.
- [ ] **C3** `BuildEnv` and `LoadEnv` carry the embedder's identity (`EmbeddingProfile` for the
  real and recorded embedders; a dimension-only test identity only under `test-support`), and
  `arc build` passes the one D63 already prints.

### 08d: the serve core, no model calls (D67 c)
- [ ] **D1** IS1 settings come from a **calibration file** (strict JSON:
  `{"format": "arc-serve-calibration", "version": 1, "profile": "<64 hex>", "min_score": x,
  "min_margin": y}`; `min_score` finite in [-1, 1], `min_margin` finite in [0, 2)); there is no
  default and no constant; a file for another embedder profile is refused. The later calibration
  slice writes it (D8); tests write their own.
- [ ] **D2** IS1 scores **every** key (no threshold filter), groups keys by entry (an entry's score
  is the better of its two keys), and decides: no entries → `no-entry`; best score below
  `min_score` (D49's `meets_threshold`) → `below-threshold`; another entry exists and the lead
  over the best other entry is ≤ 0 (a tie between distinct entries always misses) or does not
  meet `min_margin` by D49's `meets_threshold` (the same tolerance as `min_score`) →
  `ambiguous-match`; else a match (wording corrected to D67 c after the 08f spec review, Codex
  M7; the code already did this). With one entry the margin is not
  applicable and is reported as such. Two keys of one entry never compete.
- [ ] **D3** T's values pass B4's contract check (integer = a JSON number with no fractional
  part within ±2^53; number, money, percent = a finite number; text = a non-blank string ≤ 256
  bytes without `{{`; boolean; shapes and sizes per B1; bounds inclusive per leaf) and the
  entry's listed conditions; failures are `value-type`, `value-range` and `condition`. An entry
  with `other_conditions` serves only `witnessed` tuples (D6); an extrapolated tuple falls back
  with `unchecked-condition`, since a condition the host cannot check could be broken (Codex:
  a root that rounds 40 × 0.33 passes every later check). T is never re-asked.
- [ ] **D4** Value accounting by **occurrence**: the numerals of the question (digits by D37's
  value-equal numeral match, so `0.50`, `$2.50`, `25%`, `1,000`; and standalone words of a fixed
  table: `half` 0.5, `twice`/`double` 2, `one`…`twenty`, `dozen` 12) and the numerals of the
  rendering (D5: the template's literal numerals plus every numeric leaf of every slot
  occurrence) must be **equal as multisets of values**. A question numeral with no partner is
  `unexplained-number` (the question carries a quantity the cached reasoning ignores, even one
  equal to a value already used, e.g. "gives away 24"); a rendering numeral with no partner is
  `value-not-in-question` (T supplied a value the question does not hold). Text leaves must occur
  in the question as standalone case-insensitive tokens, also `value-not-in-question`; booleans
  are exempt. An idiom such as "one day" can cause a false miss; that errs towards S and is
  logged (spec review M3). **Amended in 08d review:** a question numeral is matched by its exact
  value (an integer value partners only a numeral that is exactly that integer; large or
  exponent forms compare as D37 does); any numeric character of the question (any Unicode
  digit, `½`-style fractions, digits glued to letters such as `2kg`) outside a recognised
  numeral, and any number word outside the table (`thirty`…`ninety`, `hundred`, `thousand`,
  `million`, …), is `unexplained-number`; a **text leaf** may hold no numeric character, no
  number word of either list, and none of `,` `;` or a line break, else `value-type` (so T
  cannot move part of the question, or a list boundary, into a text value). Lookalike letters
  (`twо` with a Cyrillic о) are a recorded residual: T's equivalence call is the guard. Work
  is linear in the question: text leaves are matched in one pass over it.
  **Literal tokens (wording corrected to D67 c after the 08f spec review, Codex M6; the code
  already did this):** a numeric token or number word that the rule above calls unexplained
  (`hundred`, the digits of `2nd`) is partnered by an identical literal token of the template,
  occurrence by occurrence; only an **unpaired** occurrence is `unexplained-number`, so an
  added quantity is still caught by the multiset count.
- [ ] **D5** Render: the template with each slot replaced by its value (numbers in shortest JSON
  form, text raw, booleans `true`/`false`; a list, table or record as its compact JSON, so
  element and row boundaries stay visible to the equivalence call), stopped before it passes
  `max_query_bytes` (`render-too-large` → S; checked while it grows, before each piece is
  copied; a slot may repeat, so the rendering is not bounded by the template's size). A table
  must be rectangular with the seed's (first tested tuple's) column count, else `value-type`.
  The **fast accept** holds only when **every slot is a scalar** and the rendering equals the
  question after trimming and collapsing whitespace runs to one space; nothing else is
  normalised. An entry with a list, table or record slot always takes the equivalence call
  (amended in 08d review: joined collections rendered identically for different extractions).
  **Amended again in 08d round 2 (the assumption both fixes shared, now dropped: that a text
  value which passes lexical checks is just a value, so an identical rendering proves the
  extraction; a text slot can absorb any clause of the question, and then the rendering equals
  the question by construction):** the fast accept also needs every **text** value to be a
  single word (letters, with inner `-` or `'`, after folding full-width forms; at most 32
  characters) or equal by value to that slot's value in one of the entry's tested tuples.
  Otherwise the serve takes the equivalence call, which (E4) sees each value beside its
  parameter description, so it can refuse a value that carries more than its description says.
  Number words are matched after folding full-width letters, and the out-of-table list grows
  (`couple`, `score`, `several`, `-fold` words, Roman numerals of two or more letters); what no
  list catches is a recorded residual guarded by E4. Record field names are exempt from the text-leaf rule: a record
  slot never fast-accepts, so E4 always sees them.
  **Amended in 08d round 3 (the single-word path is dropped; same assumption, a lexical test
  of a text value, failed a third time: hyphen chains such as `Tom-who-ate-them`, scripts
  written without spaces, compatibility and lookalike letters, and two slots joined by `-` all
  fast-accepted):** the fast accept needs the entry's **text values, taken together, to equal
  the text values at the same slots of one tested tuple** (by value; one tuple for all text
  slots, so two text slots cannot trade words across tuples). A text value no tested tuple holds
  at that slot, however short, takes the equivalence call (cost: one T call for a new name).
  Entries without text slots are unchanged. The number-word lists stay as amended in round 2;
  their misses no longer reach a fast accept, since an unread token in the question can only
  equal the rendering through the template's literal text or a witnessed (build-tested) value,
  so they are a recorded residual guarded by E4: CJK numerals (`二十`), compatibility forms
  other than full-width (`𝐭𝐰𝐨`, `ⓣⓦⓞ`), lookalike letters, lower-case Roman numerals, and
  rarer quantity words (`triplet`, `quadruple`, `third`, `once`). Upper-case words that read as
  Roman numerals (`CD`, `ID`, `DVD`, `MIX`, `CIVIL`) count as `unexplained-number`: a false
  miss towards S, recorded. A slot glued to letters in the template (`{{1}}kg`) never serves
  (`value-not-in-question`, a false miss towards S); Phase 3 refusing such a template is a
  follow-up outside 08d.
- [ ] **D6** Coverage: `witnessed` when the value tuple equals one of the entry's tested tuples
  (numbers by value), else `extrapolated`. It is reported and logged, never a miss by itself.
- [ ] **D7** A served answer is a type only the check path can construct (private fields, a
  `compile_fail` doctest as `ValidatedRoot`'s), so no code path can serve an unchecked answer.

### 08e: `serve()` (D67 d)
**Split (lead, 2026-11-26, Slice cycle step 1, context budget):** the criteria below are about
650 production lines plus thirteen test groups that need built guest components, over the
~400 lines a first build fits in ~300k context. 08e is two PRs, each with its own review,
approval and handoff; D67 (d) is written by 08e1 and completed by 08e2.
- **08e1, the parts on their own** (no session, no flow): IS2's serve extraction (E2: round 0,
  no re-ask, request bytes equal to Stage 2's round 0; a recorded invalid, truncated, refused
  or schema-failing reply told apart from a transport error, replay miss or guard refusal);
  dispatch of a loaded entry (E2's IS3: the exact signed component by digest, fresh Context,
  the loaded library's registry, D29/D31 limits, primitives per E6; `run-failed` told apart
  from `cache-fault`); the output check reached through 08d's `Checked::answer` (E3); the
  equivalence call (E4 and its Validation rules); the S call (E5 and its Validation rules);
  E6's per-serve cap: the configuration value and its validation, S's worst case for a
  question (`CapTooSmall`), and a cache-path budget holding the rest that T, the equivalence
  call and primitives share (a refusal there is `cache-cap`, a guard refusal an error). Tests:
  (2)'s request-byte equality; (5)'s verdict mapping on scripted replies; (8); (9)'s
  classification; (10)'s cap and share cases on the parts; (11). 08e1's tests use scripted
  `FakeTransport` replies, arc-serve's own test helpers and existing guests (`guest-err`,
  `panic`, `echo`, `gsm8k`, ...); exporting a helper from `arc-build`'s `test_support.rs` under
  its `test-support` feature is allowed here too (spec review major).
  Clarified by the split's spec review (PR #213): E2's "not fallbacks" covers the equivalence
  call (a transport error, replay miss or guard refusal of it is an error, like T's extraction);
  E4's limits (8 differences, 256 bytes each, 4 KiB reply) are host checks after the schema
  (D61 f), not schema keywords; a question whose S worst case cannot be priced (unknown model,
  D43 b) is refused before any call, like `CapTooSmall`; the cache-path budget meters only the
  serve's own calls (at most one extraction, one equivalence call, and the root's primitives
  within D51's import budgets), so a pipeline cap it applies may not refuse below those counts.
  **Residual, accepted (as E6 states):** T, the equivalence call and primitives spend guard
  headroom before S, so a serve can end as a `budget` error after the cache path was paid; the
  per-serve cap bounds that spend.
- **08e2, the wiring:** E1 (the session, including the run-cap-below-serve-cap and
  `ARC_RECORD` refusals at open), E2 (the order, cheapest first, and "not fallbacks"), E7, and
  the serve tests (1)–(13) through `serve()` end to end, which re-cover 08e1's cases in the
  flow, and E3's `answer-missing`/`answer-kind` (08d's `Checked::answer`, unit-tested there)
  in the flow. Each test asserts the outcome, the reason code and the calls per role; the log
  record joins the assertions in 08f. Also in 08e2, from 08e1's review: a cancelled serve's
  `MeterBusy` is reported as its own error, and S's stop reason stays escaped in error text
  (security, informational); `Phase::Equivalence` replaces the equivalence call's
  `Phase::Extraction { round: 0 }` label if `crates/arc-build/src/error.rs` is approved (PLAN
  follow-up).
  And (manager, 2026-11-26, PLAN follow-up): whether `SourceAnswer.cost` can be zero when S's
  reply names a model outside the price table, shown by a test and fixed if real (a served S
  answer must carry its real cost, or the guard's, never zero for a paid call); the PR removes
  that follow-up row from `docs/PLAN.md`.
- [ ] **E1** A serve session is opened from a store directory, the user's store key and a serve
  environment (one client for T and S, the embedder and its identity, host and context limits,
  the calibration); opening loads the cache (C2), and refuses before any call a T model that
  differs from the manifest's `target` (Stage 2 validated extraction with that T) and a
  calibration whose profile is not the embedder's. A different S model is allowed and reported.
  A live session refuses a guard run cap (`ARC_BUDGET_USD`) below the per-serve cap (E6), and refuses
  to record exchanges (`ARC_RECORD` set): recording would keep raw questions outside the log's
  retention (F2); recording serve fixtures is the next slice's, with its own rule. Opening sends
  nothing.
- [ ] **E2** One serve, in this order, cheapest first, each failure → S with its reason code:
  question checks (non-blank, ≤ `max_query_bytes`, else an input error, nothing sent); IS1 (D2);
  IS2: T extracts with the matched entry's parameter specs at **round 0** with no re-ask, so,
  under the build's T role config, the request is byte-identical to Stage 2's round 0 for the
  same query (`extraction-invalid` for an invalid reply, `extraction-error` for a recorded
  truncation, refusal or schema failure); D3; D5's size limit; D4; IS3:
  the entry's root (the exact signed component, by digest) runs in a fresh Context with the
  loaded library's registry and D29/D31 limits (`run-failed` for a guest error or a failed
  Phase 5 check, `cache-fault` for a host fault or trap); the output check (F below,
  `answer-missing`, `answer-kind`); then D5's fast accept, else the equivalence call (`not-equivalent`,
  `equivalence-uncertain`); then a hit. **Not fallbacks:** a transport or API error, a replay
  miss, or a guard refusal of T or S is an error (exit 1), so a missing T fixture can never be
  hidden by a present S fixture, and a broken network does not silently become an S call.
- [ ] **E3** Output check before serving: every planned output stored and a depth-0 narration line
  (Phase 5's checks), the answer output present, its value within the entry's answer contract
  (B1: kind and bounds; numbers finite), its JSON ≤ 1 KiB; else `answer-missing` or
  `answer-kind`. The answer contract comes from B, not from the seed's value, so a seed answer
  that happens to be whole does not refuse a fractional answer the class allows.
- [ ] **E4** Equivalence call (T, structured, untrusted-data section `{question, template,
  values, rendered}`, where `values` lists each slot's parameter description and extracted
  value): the prompt asks (1) whether each value is exactly the quantity or name its description
  names and nothing more (no clause, condition or extra quantity of the question folded into
  it), and (2) whether question and rendering ask for the same unknown with the same quantities
  in the same relations, so the same steps solve both (amended in 08d round 2: when a value
  absorbs part of the question the rendering equals the question, so (2) alone cannot see it).
  Only `{"same_question": true, "differences": []}`
  passes; `false` → `not-equivalent`; `true` with differences, an invalid, truncated or refused
  reply → `equivalence-uncertain`. No re-ask.
- [ ] **E5** S fallback: a production S system prompt (visible step-by-step working, D20, ending
  "The answer is X."), the question as the user turn, `Role::Source`'s config, no schema. Reply
  rules under Validation. The fallback reports its reason, S's text, the answer line if any, S's
  model and the cost, plus IS1's numbers when IS1 ran. An S failure is an error (nothing
  served).
- [ ] **E6** Money: each serve has its own cap, `max_serve_cost` in the serve configuration,
  default $0.50 (manager, 2026-11-25: configurable), positive and finite (`arc serve
  --max-serve-cost USD`; a value above the guard's run cap is refused at open, so it can only
  be raised within `ARC_BUDGET_USD`; at least one micro-dollar before rounding and at most the
  guard's monthly ceiling, $200, else an invalid cap (lead, 08e1 review: a larger cap could
  never be spent in a month); was: a constant, no flag raises it, as D53). Before any call the serve computes S's worst case for this question with
  the guard's price table and keeps it aside; if it exceeds the cap the serve is refused before
  any call (`CapTooSmall`). T's calls, the equivalence call and the dispatched root's model
  primitives (enabled only when the manifest says the cache was built with them; they run on
  the serve's client with `LlmPrimitivesConfig::default()`, i.e. T's role as at build) share the rest;
  a refusal there → `cache-cap` → S, which can still be paid within the per-serve cap. Every call
  also goes through the M2 guard (run cap, monthly ledger); S's share is not reserved in the
  guard ahead of time, so if the guard refuses S (the run cap or the month is spent) the serve is
  an error (`budget`, exit 1, reported as such), never a cache answer.
- [ ] **E7** Returned on a hit: the entry (root description, template), the extracted values, all
  named results (IS4), the answer (output, value), the narration trace, IS1's numbers, coverage
  and cost.

### 08f: serve log (D67 e)
**Split (lead, 2026-11-26, Slice cycle step 1, context budget):** with 08e2's review additions
(the result reshape the record needs, the T-refusal cost) 08f is about 450 production lines plus
two-process and platform tests, over what a first build fits in ~300k context (08e1 and 08e2 each
needed several implementers at ~350). 08f is two PRs, each with its own review, approval and
handoff; D67 (e) is written by 08f1 and completed by 08f2.
- **08f1, the store** (no change to `serve()`; it waits for #217 only to avoid a `lib.rs`
  conflict): F3 whole; F2's secret gate at write time, tested on the writer; F1's log location
  (the state directory as D18 and D45 resolve it, `dirs::state_dir()` else `data_dir()`, then
  `reasoning-cache/serve-log/serve.jsonl`; no environment override; a constructor that takes a
  directory, for tests and for 08g) and its keyed digest (below); F4's store-path function
  (below); a log failure is a typed error the writer returns, never a panic or a process exit.
  **The writer's input** (so 08f2 does not re-cut it): one record is a JSON object of non-raw
  fields with the reserved keys `time` (UTC seconds), `outcome` and `reason`, plus a separate
  raw part (a JSON object, empty when raw logging is off), written as the record's `raw` key.
  **Bounded input (lead, 08f1 round 2: the round-1 and round-2 findings on split secrets and
  scratch memory shared the assumption that the writer must scan and measure input of any size):**
  a string longer than the record cap (64 KiB) and an array or object with more than 4,096
  members are dropped whole before any scan or measurement and listed in `cut`, so the writer
  never scans part of a string, and its scratch memory is bounded by these limits and the depth
  limit, whatever the caller passes. The secret scan then sees every retained string whole, alone
  and joined with its neighbours.
  The writer adds the marks `secret_dropped` (F2) and `cut` (F3, listing the fields it dropped
  or shortened); F1's per-scores `truncated` flag is the record's own and separate. **Keyed
  digest:** HMAC-SHA256 of the question bytes under a key derived from the user's store key with
  a fixed, versioned label, computed inside `arc-build`'s `StoreKey` (one method in
  `store/key.rs`, tested there), so neither the store key nor the derived key leaves `arc-build`,
  the digest differs per store key, and it cannot be confirmed offline. **Not in 08f1:** which
  fields a record has (F1) and who writes it.
- **08f2, the record:** F1's fields from every serve through `serve()` (hit, fallback and an
  error after the question checks began), F2's setting (raw text off unless the caller enables
  it), F4's "a log failure changes neither the answer nor the error" (a caller can observe a log
  failure and still receives the original answer or serve error; 08g prints the failure), and 08e2's addition to F1 (the per-role cost is what the guard settled; a call whose cost
  the guard settled at its estimate is reported at the estimate, so the report is never under
  the charge, and the per-serve cap's accounting stays at least as conservative as today, with a
  test of each). The serve result gains what the record needs and the reviewers of #217 found
  missing: an error result keeps IS1's numbers when IS1 ran, the per-key scores are kept to the
  log, and a hit carries per-role cost, the model ids and the check results. The per-key scores are written
  rounded to 4 decimal places (lead, 08f1 review, rust m1: 4,096 full-precision `f32` scores
  serialise to about 79 KB, over F3's 64 KiB record, while rounded they fit with room for the
  rest of the record, so F1's "every score up to 4,096 keys" holds). `Fallback::detail`
  (a `cache-fault` cause, D67 d) can carry question values through the guest, so it is raw text
  (logged only with the setting); the non-raw record names the fault's class. 08f2 also gives
  08g a public way to build the record of an error outside `serve()` (outcome `error`, its
  reason code, the question's byte length, the digest when the store key was read). A question
  refused for its size (blank or over `max_query_bytes`) is logged with its byte length and
  reason only: no digest and no raw text, so a library caller's oversized string is not hashed,
  copied or scanned (Codex spec review M3). A session that logs refuses at open a store that the
  store-path function refuses for its log directory, so the library cannot log into a store
  either (Codex M1). Each serve
  test (1)–(13) gains a record assertion (outcome, reason, per-role cost) through one shared
  helper; the field tests and the secret gate through a whole serve are 08f2's own. **Split
  point if it overruns:** the settled-cost report (`arc-build` `cost.rs`/`phases.rs` and its
  report in the result) moves to its own PR, decided when 08f2's implementer is briefed.
  **08f2 brief (lead, 2026-11-27):** the settled-cost report stays in 08f2 and is built last
  (`cost.rs`/`phases.rs` are free since 09a merged); if the first implementer hands off at the
  context threshold before it, the lead moves it to its own PR then. *Where a log failure
  goes:* the log's result is returned beside the serve's result, never inside `Served` or
  `ServeError` (both keep their `Clone`/`PartialEq` derives; `LogError` has neither): a serve
  that logs gives the caller the serve's own `Result<Served, ServeError>`, unchanged by the
  log, together with the log's outcome (written, with its marks, or the `LogError`), so F4's
  "a log failure changes neither the answer nor the error" holds by construction and 08g can
  print the failure. Names are the implementer's. 08f2 does not touch
  `crates/arc-serve/src/render.rs` (09c, PR #225).
- **Store-path check (F4), owner split (lead, 2026-11-26):** `arc-cli` is being changed by
  other slices (09a `build.rs`, a parallel M5/10a `show.rs`, `args.rs`, `lib.rs`), so 08f1 adds
  the check as a public function in `arc-serve` and **08g** calls it (G5). The function, given a
  store path and the log directory: a path with a `..` component is refused (as D53 d); the
  store's existing parts are resolved (symlinks included, as D53 d) and the missing tail joined;
  refused when the result is the log directory, inside it, or contains it (with the default log
  location the last is already refused by D58 c, which refuses the key directory
  `reasoning-cache/` and its ancestors as a store; kept as a unit case, not a CLI behaviour); the
  textual comparison of names folds Unicode case on every platform (APFS and Linux casefold
  directories; 08f1 review), so a refusal can be stricter than the filesystem, never looser (a
  false refusal of two distinct non-UTF-8 names is accepted: D53 d refuses non-UTF-8 store
  paths anyway). 08f1 tests the function (equal, inside, containing,
  through a symlinked ancestor, a missing tail, `..`, a case variant on macOS, an unrelated
  sibling accepted).
- [ ] **F1** Every serve (hit, fallback, error after the question was read) appends one JSON line
  to `<state dir>/reasoning-cache/serve-log/serve.jsonl` (the D18/D45 base, no environment
  override; tests pass a directory): UTC time in seconds, outcome, reason code, question byte
  length, a **keyed** question digest (HMAC-SHA256 under a key derived from the store key, so it
  cannot be confirmed offline like D63's record names), the embedder profile, the calibration
  values, every key's score as a compact array in registration order (so every match score is
  kept while the cache has at most 4,096 keys; above that, the top 64 and a `truncated` flag,
  unreachable before M6's master cache), the top two
  distinct entries and their margin, the matched entry's root and template (cache text), per value
  its kind and whether it passed D3 and D4 (not the value), the unexplained-number and number-word
  counts, fast accept used, equivalence verdict, coverage, answer-kind result, T/S model ids,
  per-role cost, and per-step milliseconds. Fields that need what was not obtained (the digest
  before the store key was read, IS1 numbers before IS1 ran) are absent, never substituted.
  **Added in 08e2 review:** the per-role cost is what the guard settled. Today a refused T call
  (extraction or equivalence) is reported at T's full estimate, because the build budget charges
  the estimate on any error. The log, and `Served.cost`, must carry the guard's settled charge,
  while the cap accounting stays conservative (deferred from #217, Codex B2; needs
  `arc-build` `phases.rs`/`cost.rs`).
- [ ] **F2** Raw text (the question, the values, the equivalence differences, S's answer line,
  a `cache-fault` cause) is written only when the caller enables it (`arc serve
  --log-raw-question`). Every record, raw or not, passes `arc-llm`'s secret scan, and a scan of
  the other credential formats this project uses (Hugging Face `hf_` tokens; Codex spec review
  B3), before it is written: a hit in the raw part drops the raw part; a hit in the non-raw part (cache text, model
  ids) writes only `time`, `outcome`, `reason` and the mark; either way the record says so (a
  pasted key in a question is never persisted; spec review; the non-raw case amended in the 08f
  split).
- [ ] **F3** Retention: after every append the live file is at most 1 MiB (an append that would
  pass the cap first rotates the live file to `serve.1.jsonl`, replacing the old one), so the log
  holds at most 2 MiB; a record is measured as its whole line, newline included, and one over
  64 KiB is cut by dropping or shortening fields (the raw part first, then the longest other
  strings and arrays, the per-key scores last), never by cutting bytes, and the record lists what
  was cut; so every line in either file is one complete JSON object. A cap given to the test
  constructor below one maximal record (64 KiB) is refused. The `serve-log` directory is created
  `0700` (a missing `reasoning-cache` parent `0700` too, as D45) and must be owned by the
  effective user with no group or world bits; the parent passes D45's directory check (owner,
  not group or world writable). Files are `0600`, regular, owned by the user, no group or world
  bits, with exactly one link (a hard link to another file is refused before any append or
  rotation, so an alias of, say, the store key is never written; Codex B5), opened relative to
  the opened directory without following links, so a directory swapped after its check is not
  written through. Anything else is refused as a log failure that names
  the path (so the user can remove it), never repaired or followed. **No repair, ever (lead,
  08f1 round 2: the C2 chmod fix was found incomplete twice):** a missing parent or log
  directory is created relative to an ancestor directory already opened and checked, never
  reopened by name, and no mode is ever changed after creation; one created with fewer
  permissions than F3 needs (a restrictive umask) is a log failure naming the path and the
  cause. Concurrent writers (two
  processes, tested with real processes and a small test cap) never interleave, split or lose a
  record, nor lose a rotation; whatever coordinates them survives a rotation (it is not a file
  that rotation renames), and any extra file it uses has the files' checks and holds no data.
  Waiting for another writer is bounded (at most 2 s), then the append is a log failure, so a
  stuck writer never holds back a served answer (Codex M2). A last line without its newline (an
  append that failed or was interrupted) is never extended: the next append under the lock first
  restores the file to its last complete line, so every complete record stays readable (Codex
  M4).
- [ ] **F4** A log failure is reported on stderr and changes neither the answer nor the exit code;
  the log is outside every store, so serving never writes a cache: a store path equal to,
  inside, or containing the serve-log directory is refused by `arc build` and `arc serve`
  (symlinks of the existing parts resolved, as D53 d; the function in 08f1, the calls in 08g, G5).

### 08a: clap (D53 amended)
- [ ] **A1** `arc`'s parser is clap (minimal features); lexopt is gone from the workspace.
- [ ] **A2** D53's properties hold: values are OS strings (non-UTF-8 where text is needed is a usage
  error); a separated value that starts with `--` or is `-h` is refused (attached `--store=--x`
  works); repeated flags are refused; clap's own error text is never printed, only our escaped
  message; exit codes unchanged. Every existing `args.rs` test passes unchanged.

### 08g: the CLI (D67 f)
**08g spec (lead, 2026-11-27; branch `m5/08g-serve-cli`).** What G1–G5 leave open, settled
here within the lead's authority; the criteria below stay binding.
- **Size and assignments.** About 400 production lines (380 before spec review): `serve.rs` (~230: arguments, inputs,
  calibration trust, the order, output), `args.rs` (~60), `build.rs` (~25: `--source-model`, the
  G5 call), `lib.rs` (~10), the input-scan fix (~15, below). Two implementer assignments in round
  1, because most of the serve depends on 08f2 (PR #226): **r1a** (independent of 08f2) G3, the
  input-scan fix, `arc build`'s G5 call, and `arc serve`'s argument parsing, input files and
  calibration trust up to the store-path check; **r1b** (after 08f2 merges) the rest of G1, G2,
  G4, G5's serve side. Review starts on r1b's `ready` head. Each fits one ~300k context.
- **Depends on 08f2** for: the serve that logs and returns the log's outcome beside the serve's
  own `Result<Served, ServeError>` (08f2 brief), the error-record constructor for errors before
  or at `open`, the result's per-role cost and model ids (G2's cost line), and the session's
  open-time refusal of a store overlapping the log directory.
- **G1 order (serve).** Parse (`--max-serve-cost USD` a decimal number, refused as a usage
  error, exit 2, when it does not parse or `MaxServeCost::from_usd` refuses it, default $0.50;
  `--embedding-dim` as `build`'s); environment (D53's non-UTF-8 rule); read the question and the
  calibration bytes (D53 a); D53 d's and G5's store-path checks; embedder (D63: `gemma` the
  default live, `recorded` the default with `--replay`, `recorded` without `--replay` a usage
  error, as for `build`); parse the calibration with D1's rules against the loaded embedder's
  profile (spec review M3: the profile is known only once the embedder is set up), so a
  mismatch is refused before the client; client (live gate; replay = `LlmClient::replay`, free,
  a miss an error); store key; D58 c's store-vs-key check (as `build`); `open`; serve. The client and `open`
  read one environment lookup (the environment `arc` received), so the `ARC_RECORD` and run cap
  that `open` checks are the ones the client was built from; `LlmClient::is_recording()` and
  `run_cap()` are not added to `arc-llm` (the same-lookup rule is enough for the CLI; a library
  caller passes its own lookup, as `open` documents).
- **G1 calibration trust (live only).** The calibration file's owner and mode are read on the
  handle it was read from (no second open by name), so the bytes checked are the bytes used:
  owner = the effective user, no group or world write bit, else refused before the client,
  naming the file and the cause (exit 1). **The name is bound too (Codex spec B5):** on a live
  serve the calibration path's last component must not be a symlink (it is opened without
  following one), and its parent directory must be owned by the effective user or root and not
  group or world writable unless it has the sticky bit, so another account cannot swap the
  entry for another of the user's files with other thresholds; ancestors above the parent are
  trusted as D45 trusts the store key's. A replay serve skips these checks (free). **Codex B4
  (macOS named ACLs) is not covered:** reading an ACL needs FFI or a new crate (PLAN Follow-up
  "macOS extended ACLs"); the calibration file joins that row (the manager edits PLAN.md; key directory, ledger, serve log,
  calibration file) and D67 (f) records the residual. The guard still caps what an altered
  threshold can spend.
- **G2 output.** stdout, one labelled line per item; every model, guest, cache and path string
  escaped (`display_safe`, or an escaping writer with its character rules), never `Debug`:
  first `outcome hit` or `outcome fallback reason=<code>`; then `entry` (root, template),
  `scores` (IS1's best, runner-up and margin, or `margin n/a`), `values`, `answer` (output name
  and value), `coverage witnessed|extrapolated`, `result <name> <value>` (at most 64, each cut at
  1 KiB escaped, then a line counting the rest), `narration` lines (at most 64 lines / 16 KiB,
  then a count line), `cost` (total and per role, as 08f2's result reports it), and on a
  fallback S's lines below. A "source differs" note goes to stderr when the session reports it.
  **Codex M8 (S text without an answer line):** a fallback prints `answer <X>` when S's reply had
  an answer line, otherwise `answer none`, and in both cases S's visible text as `text` lines
  (Codex spec B3: text after the answer line, such as a correction, must stay visible): each source line
  escaped and split into chunks of at most 1 KiB escaped, cut only between escaped characters
  (never inside a UTF-8 character or an escape sequence; nothing dropped inside the window), the
  **last** 64 printed lines / 16 KiB kept, after a first line counting the omitted ones, so the
  concluding text is always printed (`fallback_without_answer_line_prints_concluding_text`).
  (`fallback_preserves_correction_after_answer_line`).
- **G2 errors and exit codes.** A serve, open, load or S error: stderr `arc serve: <escaped
  message with its causes>`, exit 1; `ServeError::Busy` has its own message. The first SIGINT or
  SIGTERM drops the serve future and prints `interrupted (<signal>)` on stderr, exit 130 (D53's
  handlers); an interrupted serve may leave no log record (accepted: the record is written at
  the serve's end, and F3 keeps the log free of partial lines).
- **G3.** `arc build --source-model ID` sets the build's declared S model (`BuildEnv`'s
  `source_model`); the provenance records it as given, `unknown` without the flag. An ID outside
  D67 b's pattern, or one that may hold a credential (the `arc-llm` markers or an `hf_` token,
  F2's formats; Codex spec B7: `hf_` + 34 alphanumerics fits the pattern), is a usage error at
  parse time (exit 2, never echoed), before anything is created, the store key included (Codex
  spec M5: `invalid_source_model_leaves_fresh_state_directory_untouched`); the driver's own
  provenance check stays for library callers. The flag follows D53 a (separated value checked,
  repeat refused). The `hf_` check in `Provenance::new` and the manifest scan for library
  callers is a proposed Follow-up (arc-build `store.rs`, outside this slice).
- **G5.** Both commands call `arc_serve::check_store_path(store, log_dir)`, `log_dir` the
  directory of `ServeLog::user()`, right after D53 d's own store-path check (before the embedder,
  the client, the key or any write); a refusal is exit 1 on stderr with both paths escaped,
  nothing created, sent or logged. `arc build` creates no log, so that call is its only one
  (when the log directory already exists the function already compares by identity).
  **The second call (amended by the lead after spec review M2):** G5's second call, "once the
  serve log's directory exists, before the first append", is dropped for `arc serve`, because
  the cases it guards are already decided by identity before the first append: a served store
  exists, so a store equal to or inside the log directory means the log directory exists at the
  first call, which then compares by device and inode; a store containing the log directory
  contains `<state dir>/reasoning-cache/`, the key directory, which D58 c's check (after the
  store key, before `open`) refuses by identity. 08f1's writer creates the directory inside
  `append`, so a later call would need a new arc-serve hook for no extra case. The test
  `serve_log_directory_cannot_be_used_as_store` covers the three overlaps (equal, inside,
  containing) through a symlinked and a case-variant path, with the log directory present and
  absent. **No record for a store-path refusal:** a refusal by D53 d, G5, D58 c, or 08f2's
  open-time overlap refusal writes no log record (the destination is, or holds, the refused
  store), stderr only. **Which errors are logged:** every other error after the question was
  read and these checks passed (the embedder, the calibration's profile, the client, the store
  key, a refused open, a serve error), through 08f2's error record, with the digest only once
  the store key was read; usage, environment and input-file errors are not logged. **A log
  destination that cannot be resolved is a log failure, not a refusal (Codex spec M2):** when
  the function refuses because a part of the *log* path exists but cannot be resolved (a
  dangling symlink at the log directory, say), `arc serve` serves without a log, prints the log
  failure on stderr and keeps its exit code (F3, F4); only a proven overlap, a `..`, or an
  unresolvable *store* path refuses (`dangling_log_directory_keeps_replayed_answer_and_exit_zero`).
  `arc build` writes no log, so it proceeds. Tests use
  a private `HOME` (and `XDG_STATE_HOME`, `XDG_DATA_HOME`), never the user's; F1 allows no
  environment override, so a test's log is `<private state dir>/reasoning-cache/serve-log`.
- **Input-scan fix (PLAN Follow-up "Must fix before the M5/10c live run", assigned to 08g by the
  manager, 2026-11-27).** The build's input check (D67 b, `arc-build` `driver.rs`
  `check_inputs`) passes the raw query, transcript and golden label to a live client's
  response-body scan, which counts any non-JSON text with a backslash as a possible key, so
  `\frac{1}{2}` is refused before any call. Behaviour (amended after spec review M1 and Codex
  spec B6, M3): a caller text is refused when the markers or the live key appear in it
  literally, in its JSON-escape decoded form (`sk-ant-…` written in prose with its `s` as the JSON escape for U+0073, decoded as D50
  b's lenient unescape does), or anywhere the response-body scan finds them (every string it
  decodes and the text it rebuilds from a response-shaped body, a cut-off one included: today's
  form, kept), and when that scan stops at its work or depth bound; the one verdict dropped is
  "not valid JSON and holds a backslash", so a text is **not** refused merely because it is
  prose that holds a backslash. The one exception (08g Codex r1a 3, r5): a text that starts
  like a cut-off JSON object (`{` then `"` after whitespace, raw or once decoded) and does not
  parse keeps the backslash verdict, since the scan cannot rebuild a cut-off member across an
  escaped quote; a text that parses as JSON is not refused for a backslash unless one of its
  decoded strings is itself such a cut-off object (08g r6 Codex 1). A text already over its size cap is refused for its size and
  not encoded or scanned (Codex spec M3). So a LaTeX query,
  transcript and golden label pass a live-scanned client (`fake_with_test_key`), while the test
  key in plain prose, escaped in prose, or inside a JSON-shaped transcript is still refused in
  each of the three, before any call. D68 b's withholding scan of model output is unchanged.
  Files: `crates/arc-build/src/driver.rs` and its tests, and one small `arc-llm` function next
  to `may_contain_secret` (`client.rs`, `scan.rs`: the same scan without the backslash verdict,
  which lives inside `scan::may_contain`) that scans caller prose this way (approved by the
  manager, 2026-11-27). D67 b's row records the amendment.
- **Tests (in addition to the list under "Tests to add first").** arc-build:
  `latex_inputs_pass_live_input_scan`, `test_key_in_prose_input_still_refused` (plain, escaped
  `sk-ant-…` in prose (its `s` as the U+0073 JSON escape), inside a JSON-shaped transcript, and split across a response-shaped
  body's text blocks, the fixture of `a_diagnostic_holding_a_key_split_across_text_blocks_is_withheld`
  passed as a transcript; each of the three texts), `oversized_transcript_is_not_scanned`.
  arc-cli: `log_raw_question_only_with_flag` (the record's raw part present only with
  `--log-raw-question`), `interrupted_serve_exits_130` (an injected first signal, as `build`'s
  tests do), `busy_serve_error_has_its_own_message` (the message mapping; reaching `Busy`
  through the CLI is not required), `max_serve_cost_usage_errors`. arc-cli:
  `build_source_model_is_recorded` (and `unknown` without it), `serve_usage_errors` (missing
  `--calibration`/`--question`/`--store`, `--embedder recorded` without `--replay`: exit 2),
  `live_group_writable_calibration_refused_before_client` and a foreign-owner case where the
  platform allows it, `live_calibration_symlink_or_writable_parent_refused` (Codex B5), `calibration_profile_mismatch_refused_before_client`,
  `fallback_without_answer_line_prints_concluding_text`, an output-caps test (65 results, a
  narration over 64 lines, a result over 1 KiB, control characters in model, guest and cache
  text escaped), `serve_error_after_question_logs_one_error_record` (an unreadable store key,
  a refused open), `log_failure_keeps_answer_and_exit_zero`, and both commands'
  `serve_log_directory_cannot_be_used_as_store`.
- **Fixtures (G4).** `e2e_serve_cli` builds the cache at test time with `arc build --replay` on
  the committed build fixtures under a private `HOME` (the store is signed with that run's key,
  so no store is committed), then runs `arc serve --replay crates/arc-cli/tests/fixtures/serve`
  with scripted T and S replies (written by a test-side writer as the build fixtures were, no
  paid call), recorded real vectors for each serve question (regenerated free with the local
  Gemma weights, `regenerate_embeddings.rs` extended to the serve questions) and a committed
  calibration file. Scripted T replies show the flow, not Haiku's judgement (E2's residual).
  **Each near miss proves its gate (Codex spec M6):** every G4 question but the unrelated one
  selects the seed entry at IS1 (its score above the committed threshold is asserted), and each
  outcome asserts its reason and its calls per role: the extra-quantity near miss
  `unexplained-number` with one T call (extraction) and no equivalence call, the
  changed-unknown near miss `not-equivalent` after the equivalence call, the unrelated question
  `below-threshold` with no T call; hits assert the answer value and coverage.
- [x] **G1** `arc serve --question FILE --store DIR --calibration FILE [--replay DIR]
  [--embedder gemma|recorded] [--embedding-dim N] [--max-serve-cost USD] [--log-raw-question]`:
  files read as D53 a
  (question capped at `max_query_bytes`, calibration at 64 KiB); on a live serve the
  calibration file must be owned by the user and not group or world writable (its values decide
  which questions reach paid calls); embedder set up as D63; live = `live_from_env` behind
  `ARC_LIVE=1`, key and `ARC_BUDGET_USD`; replay = the replay client (free, a miss is an error).
  Order: parse, environment, inputs, embedder, client (live gate), store key, open, serve; every
  refusal before the client sends nothing. **Added in 08e2 review (owner: 08g's lead):** the
  session's `ARC_RECORD` and run-cap refusals (E1) read the environment lookup, not the client,
  so 08g builds the client and calls `open` from the same environment. Better still, it adds
  `LlmClient::is_recording()` and `run_cap()` in `arc-llm` and has `open` check the client
  itself (deferred from #217, Codex B1, security m1). (08g spec: the same-lookup route is taken;
  the `arc-llm` accessors are not added.)
- [x] **G2** Output: first stdout line `outcome hit` or `outcome fallback reason=<code>`, then
  labelled lines (entry, scores, values, answer, coverage, the named results (at most 64, each
  cut at 1 KiB), narration capped at 64 lines / 16 KiB, cost); every untrusted string escaped (`display_safe`). Exit 0 when an answer was served (hit or
  fallback), 1 for a setup, load or S error, 2 usage, 130 interrupted (D53 signals).
- [x] **G3** `arc build --source-model ID` records S's model in the manifest (C1); without it,
  `unknown`.
- [x] **G4** `e2e_serve_cli` on committed replay fixtures (scripted T and S replies, recorded real
  vectors) shows a hit with the right answer for a reworded, a new-numbers and a combined
  variant, and a fallback for an unrelated question and both near-miss kinds.
- [x] **G5** (from the 08f split) `arc build` and `arc serve` call 08f1's store-path function on
  the resolved store path after the inputs are read and before the embedder, the client or any
  write (D53 d's order), and again once the serve log's directory exists, before the first
  append (the second call compares the real directory by identity, not only its missing name;
  08f1 review, security m1: APFS folds more than ASCII case; the first call, before anything is
  created, keeps a store at the default log path from being created by the log itself, 08f1
  fix-round Codex #6), and refuse as a usage-level setup error (exit 1, nothing sent or
  written, and no log record: the log destination is the refused store, so the refusal goes to
  stderr only; Codex spec review M1); `arc serve` prints a log failure on stderr, escaped, and keeps its exit code (F4); an
  error after the question was read but before or at `open` (a store key that cannot be read, a
  refused open) is logged through 08f2's error record, with the digest when the key was read.

## Bounds
- Embedding the question: bounded by `max_query_bytes` and D59's `max_tokens`; tested by E2's input
  check test.
- IS1 scoring of every key (no top-k): one embedding of the question plus a cosine per key and a
  sort, `O(k log k)` (amended in 08d review: the registry's search sorts; at the manifest cap's
  ~86k keys this is negligible next to the embedding), bounded by the manifest cap (D45 h, at most
  about 86k keys); the log keeps every score up to 4,096 keys (F1 test).
- Value accounting and render: linear in question and template bytes up to an `O(n log n)` multiset
  compare of their numerals (both capped; 08d round 2); no regex
  backtracking.
- The guest run: D29 fuel, guest time, memory and D51 import budgets, unchanged.
- Money: the per-serve cap (E6) and the M2 guard; S's worst case kept aside first, inside the per-serve cap, not reserved in the guard (E6) (test: a cache path
  that exhausts its share still reaches S).
- The log: 2 MiB total, 64 KiB per record (F3 test).
- The rendering: `max_query_bytes`, checked while it grows (D5 test with a repeated list slot).
- The calibration file: 64 KiB before parsing (G1 test).
- S's reply: 64 KiB of visible text; T's replies: `max_reply_bytes`.

## Validation rules for model output
- **Phase 3 (B), new fields:** B1's closed names (checked by the host, not by schema `enum`) and
  B2's rules; re-asked within `max_format_retries`, then the attempt fails as today.
- **T extraction at build (Stage 2):** B4's contract check after D61's checks; a failure fails the
  round (no re-ask beyond today's).
- **T extraction at serve:** D61 e/f (schema, positional count, record names) with **no re-ask**;
  a recorded invalid, truncated or refused reply → S; a transport error or replay miss → error. Then D3 and D4 on the values, never re-asked.
- **T equivalence:** strict schema `{"same_question": boolean, "differences": [string]}`, at most 8
  differences of at most 256 bytes each, the reply ≤ 4 KiB, `end_turn` required; anything else →
  `equivalence-uncertain`.
- **S:** `end_turn` (`max_tokens` → truncated error, a refusal → refused error); visible text blocks
  only (never thinking), joined, non-blank, ≤ 64 KiB; the answer line is the last line matching
  `The answer is X` (optional trailing `.`), X ≤ 256 bytes; none found → the text is still served
  with no answer line.
- **Guest output:** E3.
- **Calibration file and manifest v3:** D1 and C2 (they are not model output, but are parsed
  strictly with the same caps).

## Tests to add first
All free: scripted `FakeTransport` replies (T, S, B, J), a test embedder that maps exact texts to
chosen unit vectors (exact IS1 scores) in `arc-serve`, recorded real vectors in the CLI e2e.
Each serve test asserts the outcome, the reason code, the calls per role and the log record.
- 08b: `phases::tests` B1/B2 refusals one by one, through the real structured-reply path
  (`phase3_accepts_integer_kind_and_rejects_unknown_kind`); a table parameter keeps a contract
  (`phase3_table_parameter_survives_typed_contract`); a seed value outside its own bounds and a
  condition the seed breaks are re-asked; an answer contract Phase 1's output breaks; Stage 2
  fails a round whose T value breaks the contract; `From<&Parameter>` used by Stage 2 (T's
  request bytes unchanged).
- 08c: `root::tests` answer output (single output; several → none, even when one matches the
  golden label: `incidental_golden_match_does_not_select_item_count`) and tested tuples
  deduplicated and capped; `store::tests` v3 round trip byte-identical; v2 refused; profile and dimension mismatch
  refused before any compile; each C2 entry refusal; `source: unknown` without a declaration; a
  declared S id outside the pattern and a synthetic key in provenance refused before writing
  (`configured_test_key_absent_from_manifest`).
- 08d: IS1 as a pure function (one entry: margin not applicable; runner-up within margin; distinct
  tie; two keys of one entry never a runner-up; boundary per D49); D3 cases (`-3` for min 0,
  `"twenty"` for an integer, 2.5 for an integer, 2^53 + 1, a broken `integral_product`, an
  extrapolated tuple on an `other_conditions` entry); D4 cases (`$2.50`, `25%`, `1,000`, `half`,
  a hallucinated value, an extra quantity, an extra quantity equal to a used value:
  `extra_quantity_equal_to_existing_slot_falls_back`); D5 (seed question accepted, reworded not;
  booleans; `repeated_list_slot_stops_at_render_byte_cap`); D6; D7's `compile_fail`; the
  calibration file's refusals and its size cap.
- 08e: (1) reworded hit: answer right, 2 T calls, 0 S; (2) the seed question: fast accept, 1 T
  call, its request bytes equal Stage 2 round 0's; (3) unrelated: 0 T, 1 S, `below-threshold`;
  (4) extra-quantity near misses, in digits and in a number word, with T scripted to say
  "same": `unexplained-number`, no equivalence call (the CPU layer stands alone); (5) different-unknown near miss: `not-equivalent`;
  `true` with differences: `equivalence-uncertain`; (6) bad values: `value-range`, `value-type`,
  `value-not-in-question`, no re-ask; (7) 40 × 0.33: `condition` before dispatch, even with a
  root that rounds (`fractional_apple_count_falls_back_even_if_guest_rounds`); an answer outside
  the answer contract: `answer-kind`; a whole seed answer does not refuse a fractional answer
  the contract allows (`integral_seed_price_allows_fractional_variant`); (8) guest error `run-failed`,
  trap `cache-fault`; (9) recorded T failures → S; a missing T fixture with a present S fixture
  → error, exit 1 (`missing_t_fixture_with_present_s_fixture_exits_one`); (10) primitives
  exhaust the cache share → `cache-cap`, S still paid; S's worst case above the cap → refused,
  no call; the guard's run headroom one micro-dollar below S's estimate with T already settled
  → `budget` error, nothing served, while headroom equal to the estimate admits S (the guard
  refuses only `spent + estimate > cap`; amended in 08e2 review)
  (`fallback_with_run_headroom_equal_to_source_estimate`); (11) S
  truncated, refused, empty, oversized → error; (12) T model mismatch refused at open, no call; a
  live session with `ARC_RECORD` set or a run cap below the serve cap refused at open; (13) a root that returns the
  seed answer for every input is **served** on a new-numbers variant when its answer has the
  recorded kind: no check at serve recomputes the answer, and Stage 2 only ever ran the seed
  question. The test pins this behaviour and D67 records it as a residual (out of scope below).
- 08f (08f1: rotation, modes, links, concurrency, the secret gate, the digest, the store-path
  function; 08f2: the rest): rotation at the cap; modes; a symlinked log refused; raw text only with the setting; a
  synthetic key in a question never reaches the log, raw or not; the digest differs per store
  key and is absent when the key was not read; all 66 scores of a 33-entry cache kept; concurrent
  appends from two processes stay whole lines; a store inside the log directory refused
  (the function in 08f1; `serve_log_directory_cannot_be_used_as_store` through the CLI is
  08g's, G5). The secret gate: 08f1 on the writer, 08f2 through a whole serve.
  From the 08f spec review (08f1): a hard-linked log file refused with its target unchanged
  (`hardlinked_log_is_refused_and_target_bytes_are_unchanged`); a lock held past the wait bound
  is a log failure; a partial last line is not joined (`partial_append_then_reopen_preserves_complete_json_lines`);
  a synthetic `hf_` token in raw text dropped. 08f2: an oversized question logged without a
  digest (`oversized_question_is_rejected_without_hashing_or_scanning_its_body`); the log error
  beside an answer.
- 08a: every existing `args.rs` test unchanged on clap; a clap error never printed raw.
- 08g: `e2e_serve_cli` (G4) and the usage errors (missing `--calibration`, exit 2); a live serve
  with a group-writable calibration refused before the client.
  G5: `serve_log_directory_cannot_be_used_as_store` (both commands; the refused store, existing
  log files included, unchanged byte for byte); a log failure (an
  unwritable log directory) leaves the answer and exit 0; a refused open leaves one error record.

## Platform-specific tests
- 08f1 log file checks (`O_NOFOLLOW`, owner, mode, locking): Linux and macOS; evidence: the
  approval-time CI run (x86 Linux) or `scripts/gate-linux <sha> test` (Actions is over its
  monthly cap on 2026-11-26, so `gate-linux` is the evidence while CI is off).

## Out of scope
- The dev-set calibration (values of D1) and `e2e_mvp` with real T and S replies (next slice; the
  paid recording is the user's go).
- Per-entry thresholds, master-cache merge, G variants widening the tested region (M6).
- Serving another user's cache (D45 B), a resident service, learning from misses (M7).
- An independent value check of the answer at serve (only J or S could give one); residual in (13),
  escalated as E4.
- Cache retirement (`arc cache rm`, M6).

## Alternatives considered
Drafts from brief `docs/slices/M5/08-invocation-serve-brief.md` at
`347a340aa1f1bab87abd540c8a191435ab4ad37d`: Claude (Plan agent) and Codex
(`scripts/codex-review draft`, gpt-6.2-astra). **Base: the Claude draft** (it answered every
question with a design that keeps reworded hits and gives each near-miss kind a model-free or
T-only check). **Folded in from Codex:** the calibration file bound to the embedder profile
instead of two bare flags; a distinct tie always misses; tested *tuples* with a
witnessed/extrapolated label instead of per-slot intervals; S's model id declared or `unknown`,
never the current S default; T at round 0 with no re-ask at serve; dispatch of the exact signed
digest; the "guest returns the seed answer" test. **Rejected:**
- Codex's host grammar per problem class (E2 option c): exact, but hand-written per class; it
  would make the MVP pass by construction and does not grow to M6's five seeds.
- Host-recognised range phrases from free text (Codex A2 variant): a phrase list B's wording must
  happen to match; E1 keeps A2 only as the no-spend fallback.
- `serve` inside `arc-build` (Codex): fewer new public items, but the crate is about construction,
  and a new crate avoids conflicts with the parallel tracing slice and is what M7's service needs.
- Cache load errors falling back to a paid S call (Codex): a broken or foreign store is an
  operator problem; paying Opus on every question would hide it. Errors exit 1, nothing sent.
- Embedding cosine of rendered vs question as the check: insensitive to the operator change that
  defines a near miss, and another threshold to calibrate.
- Equivalence folded into T's extraction request: changes T's bytes and couples the two tasks.
- Re-asking T after a type, range or accounting failure: coaxes a wrong value into range.
- Tested region as a miss (ReTrace idea 2's strict form): every new-numbers variant would miss.
- A margin default against the threshold for one-entry caches (`top ≥ min_score + margin`):
  renames the threshold; the margin becomes real with the M6 master cache.
- A v2 migration: kinds, answer and tested tuples cannot be invented afterwards.
- An unsalted question hash in the log (confirmable offline) or no digest at all (no way to group
  repeats during calibration).
- A separate exit code for a fallback: S's answer is a successful serve.
- A constant per-serve cap with no flag (first text, after D53's "no flag changes a cap"): the
  manager made it configurable (E6), bounded by the guard's run cap.
- The answer output chosen by matching the golden label (Claude draft): a coincidental match
  picks the wrong output (Codex spec review); with several outputs the entry falls back.
- The answer kind taken from the seed's Stage 1 value (Claude draft): a whole seed answer would
  refuse every fractional answer the class allows (Codex spec review); B states it (B1).
- Reserving S's share in the M2 guard before T: the guard has no hold-for-later reservation;
  a guard refusal of S is an error instead (E6).

## Spec review
Both on the spec at `33f766e98af9b7e07366e748c7e8a56d08e7909e`; every finding was triaged and
the text above amended in one pass (no second round, per the cycle).
- **`reviewer-spec`** (https://github.com/ofeksp/reasoning-cache/pull/181#issuecomment-7164737744):
  0 blockers, 4 majors, 8 minors. M1 (08b not mergeable alone: record fields before the format)
  → the record moved to 08c with the v3 bump. M2 (one-entry margin silently amended) → E3. M3
  (same-numbers relation change rests on one Haiku verdict) → E2's residual stated; number words
  now counted in D4. M4 (answer value never verified) → E4. Minors: booleans (D4, D5), ±2^53 in
  D3, named results capped in G2, "entry" defined, the answer kind now from B (E3), primitives'
  model named (E6), fallback chains in provenance (C1), the Q6 gap stated (B5); size notes taken
  (08c ~450 because the version bump is one change).
- **Codex `spec`** (https://github.com/ofeksp/reasoning-cache/pull/181#issuecomment-7164892459): 8 blockers, 10 majors, 2 minors, all *walked*; all confirmed against the
  code or the text except where noted. B1 Q6 re-record is the user's (D65), cap stated → E1, B5.
  B2 the reply checker refuses `enum` (confirmed, `reply.rs:214`) → B1 names checked by the host.
  B3 test 13 serves a wrong answer → kept as the user's call, E4, with a new option (d). B4 a
  rounding root passes the answer kind → closed conditions checked before dispatch and
  `other_conditions` entries serve witnessed tuples only (D3). B5 an extra quantity reusing a
  numeral → occurrence (multiset) accounting (D4). B6 coincidental golden match → single-output
  answer only (C0). B7 secrets in provenance and the raw log → id pattern and secret scan (C1,
  F2). B8 `ARC_RECORD` on a live serve → refused (E1). M1 tables and records → `shape` (B1). M2
  one contract check everywhere, ±2^53 → B4, D3. M3 answer kind from the seed → answer contract
  from B (B1, E3). M4 guard headroom for S → `budget` error (E6). M5 repeated slots blow up the
  render → render cap (D5). M6 calibration trust and size → 64 KiB, owner and mode on live (G1).
  M7 byte identity only under equal T config → stated (E2). M8 replay miss hidden by S → errors
  are not fallbacks (E2). M9 every score kept → compact array (F1). M10 log dir as a store →
  refused (F4). Minors: absent fields before the key (F1), booleans (D4, D5).
- **08e split** (`reviewer-spec` on `dc7e5d9c4cb44be200599956b76201161102c755`,
  https://github.com/ofeksp/reasoning-cache/pull/213#issuecomment-7195942791): 0 blockers, 1
  major, 5 minors. Major (08e1's tests had no test infrastructure in its file list) → helpers
  and existing guests named, `test_support` export allowed in 08e1. Minors → the split
  paragraph's clarifications (equivalence errors, host-checked E4 limits, unpriced S, pipeline
  caps, the guard-headroom residual, run-cap refusal in 08e2, E3 tests in the flow) and Bounds'
  money line. Codex not run: the amendment changes no criterion.
- **08e2** (round 1 at `36767d7`, round 2 at `60a8176`, PR #217): no second spec review for the
  small 08e2 additions (manager). Review amendments: test (10)'s headroom text (above), and the
  F1 and G1 additions owning the two deferrals.
- **08f split** (PR #223; `reviewer-spec` and Codex `spec` on `f1d2b5f94d5a3fb8f17c20408609bc4d24cf398f`,
  no second round): `reviewer-spec`
  (https://github.com/ofeksp/reasoning-cache/pull/223#issuecomment-7203378174): 0 blockers,
  3 majors, 10 minors, all taken: 08g's duties became G5 and its tests (M1), 08f2 gives 08g an
  error-record constructor (M2), F2 and F3 rewritten to match the split (M3); the writer's input
  shape and marks, cut order, test cap, lock survival, directory checks, the digest kept inside
  `StoreKey`, `..` and case on macOS, the `Fallback::detail` cause as raw text, test ownership,
  08g's `Cargo.toml` (minors). Codex `spec` (whole spec, report in the PR): 5 blockers, 8 majors,
  1 minor. Taken for 08f: B3 (`hf_` tokens scanned), B5 (hard links refused), M1 (no record into
  a refused store; sessions refuse an overlapping store), M2 (bounded lock wait), M3 (oversized
  questions logged without digest), M4 (partial last line), minor (observable F4 contract). M5
  (test 10's boundary) was already fixed by #217. Outside 08f, forwarded to the manager
  unconfirmed: B1 (a template whose wording differs from the seed's operator can authorise a
  witnessed hit), B2 (whitespace folding in D5's fast accept), M6 (D4 vs D67 c literal-quantity
  pairing), M7 (D49 tolerance on the margin) for the 08d code; B4 (calibration ACLs on macOS)
  and M8 (S text without an answer line in G2) for 08g.
- **08g** (PR #227; `reviewer-spec` and Codex `spec` on `aa3fdb891367069325853893930b9be898534dfd`,
  no second round): `reviewer-spec`
  (https://github.com/ofeksp/reasoning-cache/pull/227#issuecomment-7208378925): 0 blockers, 3
  majors, 7 minors. M1 (escaped keys after the scan fix) → the scan keeps the body and
  unescaped forms, dropping only the backslash verdict; M2 (G5 vs the open-time refusal; second
  call redundant) → no record for any store-path refusal, second call dropped with the
  identity argument; M3 (profile unknown before the embedder) → calibration bytes read early,
  parsed after the embedder. Minors taken: G1's accessor note, which errors are logged, chunk
  boundaries, G3's "before any file", `--max-serve-cost` parse rule, tests for 130, `Busy` and
  `--log-raw-question`; the PLAN ACL row goes to the manager (PLAN is the manager's). Codex
  `spec` (https://github.com/ofeksp/reasoning-cache/pull/227#issuecomment-7208442580): 7
  blockers, 6 majors. Taken: B3 (S text always printed), B5 (calibration name bound), B6 (body
  scan kept), B7 and M5 (`--source-model` checked at parse, `hf_` included), M2 (unresolvable log
  path is a log failure), M3 (oversized texts not scanned), M6 (near misses prove their gates);
  M1 moot (second call dropped). Outside 08g: B1 (template vs seed operator) and B2 (whitespace
  in fast accept) are 08d code owned by 09c (PR #225); M4 (oversized-question order in
  `check_question`) is 08f2's; B4 (a library caller's client recording while its lookup says
  not) is a PLAN Follow-up (manager, 2026-11-27): the CLI is safe by its one lookup, the
  library fix needs `arc-llm` client accessors and `arc-serve` `session.rs`. Manager, same day:
  the input-scan fix's files approved (`driver.rs` `check_inputs` only, `arc-llm` `client.rs`,
  `scan.rs`), in r1a with its own tests, including a key-shaped secret inside LaTeX prose.

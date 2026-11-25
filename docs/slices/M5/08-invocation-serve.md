# Slice 08: invocation IS1–IS4 and gated `serve()` with S fallback (M5)

**Branch:** `m5/08-invocation-serve` (spec, then 08b); later sub-slices `m5/08<x>-<name>`
**Depends on:** M5/05 (embedder wiring, D63), M5/06 (Q6, D65), M5/07 (tracing, D66) merged first
**Classification:** code; paper semantics: yes (§2.2.2, Figure 1); money: yes (T on every hit, S on
every miss); sandbox, generated code, network, secrets, money: yes (serves model-written code on
untrusted questions, spends, writes a local log)
**Reviewers:** spec, tests, rust, security, codex on every code sub-slice (08a: tests, rust, codex)
**Size:** about 2,050 production lines in seven sub-slices of 200–400 (table below)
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

## Escalated decisions (manager; user where marked)
The spec is written with the **recommended** option; the implementer starts only after the
manager confirms each.

- **E1 (user: spend).** Where the machine-checkable type and range come from.
  **(recommended) A1:** B's Phase 3 writes them (`kind`, `min`, `max`), as the user's M5 hook asked
  ("every Phase 3 parameter carries an explicit type … next to its valid range"). B's Phase 3 and
  Phase 4 request bytes change, so the real Q6 fixtures (`crates/arc-build/tests/fixtures/q6_spike/`)
  no longer replay: they must be re-recorded (about $0.06, the user's go; the manager runs the
  command in `docs/handoffs/M5-06-q6-spike.md` after 08b merges, or 08b deletes them and
  `q6_spike_replay` skips until then). **A2:** the host derives the kind from the seed value and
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
- **Lead decisions (recorded, not escalated):** new crate `arc-serve`; runner-up = best *other*
  entry; margin vacuous with one entry; tested region labels, never misses; cache load errors are
  errors (exit 1), not paid fallbacks; per-serve cap a constant $0.50; S's model id declared at
  build or `unknown`. Each has its alternative under Alternatives.

## Sub-slices (merge order)

| # | What | Prod lines | Files (production) | Notes |
|---|---|---|---|---|
| 08b | Typed Phase 3 (E1), shared `From<&Parameter>`, entry record gains contract, answer, tested tuples | ~350 | `crates/arc-build/src/{artifacts,phases,prompts,validate,root,lib}.rs`, `crates/arc-build/src/schema*` (Phase 3 schema), fixtures: `crates/arc-cli/tests/fixtures/build/*` regenerated free, `crates/arc-build/tests/fixtures/q6_spike/*` (E1) | PR #181 (with this spec) |
| 08c | Manifest v3: provenance (models, embedder profile, primitives), contract, answer, tested; load refusals | ~300 | `crates/arc-build/src/{store,driver,root,lib}.rs`, `crates/arc-cli/src/{build,embedder}.rs` (pass the profile and model ids), `docs/ARCHITECTURE.md` | |
| 08d | `arc-serve` pure core: calibration file, IS1 selection, contract and range checks, value accounting, render and fast accept, coverage label, outcome types | ~400 | new `crates/arc-serve/{Cargo.toml,src/*}`, root `Cargo.toml` (member), `crates/arc-build/src/{validate,lib}.rs` (export the D37 numeral matcher) | no model calls |
| 08e | `serve()` wiring: session, budgets, IS2, IS3/IS4 dispatch, equivalence call, S fallback | ~400 | `crates/arc-serve/src/*`, `crates/arc-build/src/{implement,cost,lib}.rs` (public dispatch of a loaded entry, metered single call) | |
| 08f | Serve log | ~200 | `crates/arc-serve/src/log*.rs` | |
| 08a | clap replaces lexopt | ~200 | root `Cargo.toml`, `Cargo.lock`, `crates/arc-cli/{Cargo.toml,src/args.rs,src/lib.rs}`, `deny.toml` if needed | before 08g |
| 08g | `arc serve`, `arc build --source-model`, e2e on replay, committed serve fixtures | ~250 | `crates/arc-cli/src/{serve,args,lib,build}.rs`, `crates/arc-cli/tests/{e2e_serve_cli.rs,fixtures/serve/*}`, `crates/arc-cli/tests/regenerate_embeddings.rs` | |

Each sub-slice is its own PR (08b in #181 with this spec) with its own approval request and
handoff; D67's row grows by the part each one implements. Nothing here starts before the manager's
go on E1, E2 and the file list (tracing, D66, merges first).

## Acceptance criteria

### 08b: typed parameters and the entry record (D67 a)
- [ ] **B1** Phase 3's reply gives every parameter, besides today's fields, a `kind`
  (`integer | number | money | percent | text | boolean | integer_list | number_list | text_list`)
  and inclusive `min` and `max` (a number or null); `valid_range` stays free text (for T and for
  people) and the prompt says cross-parameter conditions go there. The reply schema keeps D61's
  subset (string enum, `["number","null"]`, every property required).
- [ ] **B2** Phase 3 validation (re-asked like D37's other problems) refuses: bounds on a
  non-numeric kind; a non-finite bound; `min > max`; a seed value that does not have its kind or
  is outside its bounds (each list element checked); an integer outside ±2^53; a list outside
  1..=64 elements; a text value over 256 bytes or containing `{{`. `percent` is the number before
  `%` (25 for "25%"), `money` is in currency units (2.5 for "$2.50"), and the prompt says so.
- [ ] **B3** One shared `From<&Parameter> for ParameterSpec` (applying `canonical_range`) replaces
  Stage 2's mapping and the Q6 test's own; T's request bytes are unchanged (pinned by the existing
  byte-identity test).
- [ ] **B4** A validated root's entry record carries, besides today's fields: the per-parameter
  contract (kind, min, max) in slot order; the **answer**: the output that is the answer and its
  kind (integer if the Stage 1 value is an integral number, number for another number, text for
  a string), chosen as the root's only planned output, else the one output whose Stage 1 value
  equals the golden label by D37's value equality, else none (every serve of that entry falls
  back, `answer-missing`); and the **tested tuples**: the distinct value tuples, in slot order,
  that passed in Stage 1 and each passing Stage 2 round (at most `1 + N`).
- [ ] **B5** Fixtures: the scripted `arc-cli` build fixtures and their `embeddings/` records are
  regenerated (free, the documented commands); the Q6 fixtures per E1.

### 08c: manifest v3 and provenance (D67 b)
- [ ] **C1** `save` writes version 3: a top-level `provenance` with `models` (`source`, `builder`,
  `judge`, `target`: the configured primary model ids of the build's clients; `source` is the id
  declared by the caller, or `unknown`; never the current S default), `embedder` (`profile` as 64
  lower hex and `dim`) and `primitives` (whether dispatched functions had model primitives at
  build); each entry adds `contract`, `answer` (output and kind, or null) and `tested`. No
  timestamps, so equal caches still serialise byte-identically (D45 b, D52).
- [ ] **C2** `load`, after the MAC and before re-embedding or compiling: refuses version 2 (and any
  other) with `UnsupportedVersion` (the CLI adds "rebuild the cache"); refuses a manifest whose
  embedder profile or dimension differs from the caller's embedder (`EmbedderMismatch`, both ids
  printed, both hex); refuses (as `EntryInvalid`) a contract that B2 would refuse, a tested tuple
  of the wrong arity or outside its own contract, an answer output that is not one of the root's
  planned outputs, and a model id that is blank, over 128 bytes or not printable ASCII.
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
  over the best other entry is below `min_margin`, or equal to it at 0 → `ambiguous-match` (a tie
  between distinct entries always misses); else a match. With one entry the margin is not
  applicable and is reported as such. Two keys of one entry never compete.
- [ ] **D3** Contract check of T's values: integer = a JSON number with no fractional part;
  number, money, percent = a finite number; text = a non-blank string ≤ 256 bytes without `{{`;
  boolean; lists element-wise with 1..=64 elements; bounds inclusive, per element. A failure is
  `value-type` or `value-range`. T is never re-asked for it.
- [ ] **D4** Value accounting: every extracted scalar must occur in the question (numbers by D37's
  value-equal numeral match, so `0.50`, `$2.50`, `25%`, `1,000`; plus a fixed number-word table
  for this direction only: `half` 0.5, `twice`/`double` 2, `one`…`twenty`, `dozen` 12; text as a
  standalone case-insensitive token), else `value-not-in-question`; and every **digit** numeral in
  the question must equal an extracted value or a numeral of the template's literal text, else
  `unexplained-number` (the question carries a quantity the cached reasoning ignores). Number
  words in the question are counted and reported, never refused.
- [ ] **D5** Render: the template with each slot replaced by its value (numbers in shortest JSON
  form, text raw, lists joined with `, `). The **fast accept** holds when the rendering equals the
  question after trimming and collapsing whitespace runs to one space; nothing else is normalised.
- [ ] **D6** Coverage: `witnessed` when the value tuple equals one of the entry's tested tuples
  (numbers by value), else `extrapolated`. It is reported and logged, never a miss by itself.
- [ ] **D7** A served answer is a type only the check path can construct (private fields, a
  `compile_fail` doctest as `ValidatedRoot`'s), so no code path can serve an unchecked answer.

### 08e: `serve()` (D67 d)
- [ ] **E1** A serve session is opened from a store directory, the user's store key and a serve
  environment (one client for T and S, the embedder and its identity, host and context limits,
  the calibration); opening loads the cache (C2), and refuses before any call a T model that
  differs from the manifest's `target` (Stage 2 validated extraction with that T) and a
  calibration whose profile is not the embedder's. A different S model is allowed and reported.
  Opening sends nothing.
- [ ] **E2** One serve, in this order, cheapest first, each failure → S with its reason code:
  question checks (non-blank, ≤ `max_query_bytes`, else an input error, nothing sent); IS1 (D2);
  IS2: T extracts with the matched entry's parameter specs at **round 0** with no re-ask, so the
  request is byte-identical to Stage 2's round 0 for the same query (`extraction-invalid` for an
  invalid reply, `extraction-error` for truncation, refusal or a schema failure); D3; D4; IS3:
  the entry's root (the exact signed component, by digest) runs in a fresh Context with the
  loaded library's registry and D29/D31 limits (`run-failed` for a guest error or a failed
  Phase 5 check, `cache-fault` for a host fault or trap); the output check (F below,
  `answer-missing`, `answer-kind`); then D5's fast accept, else the equivalence call (`not-equivalent`,
  `equivalence-uncertain`); then a hit.
- [ ] **E3** Output check before serving: every planned output stored and a depth-0 narration line
  (Phase 5's checks), the answer output present, its value of the recorded answer kind (numbers
  finite), its JSON ≤ 1 KiB. The answer kind is the backstop for cross-parameter conditions left
  in free text: 40 apples × 0.33 gives 13.2, not an integer → S.
- [ ] **E4** Equivalence call (T, structured, untrusted-data section `{question, rendered}`): the
  prompt asks whether both ask for the same unknown with the same quantities in the same
  relations, so the same steps solve both. Only `{"same_question": true, "differences": []}`
  passes; `false` → `not-equivalent`; `true` with differences, an invalid, truncated or refused
  reply → `equivalence-uncertain`. No re-ask.
- [ ] **E5** S fallback: a production S system prompt (visible step-by-step working, D20, ending
  "The answer is X."), the question as the user turn, `Role::Source`'s config, no schema. Reply
  rules under Validation. The fallback reports its reason, S's text, the answer line if any, S's
  model and the cost, plus IS1's numbers when IS1 ran. An S failure is an error (nothing
  served).
- [ ] **E6** Money: each serve has its own cap `MAX_SERVE_COST` = $0.50 (a constant; no flag
  raises it, as D53). Before any call the serve computes S's worst case for this question with
  the guard's price table and keeps it aside; if it exceeds the cap the serve is refused before
  any call (`CapTooSmall`). T's calls, the equivalence call and the dispatched root's model
  primitives (enabled only when the manifest says the cache was built with them) share the rest;
  a refusal there → `cache-cap` → S, which can still be paid. Every call also goes through the M2
  guard (run cap, monthly ledger).
- [ ] **E7** Returned on a hit: the entry (root description, template), the extracted values, all
  named results (IS4), the answer (output, value), the narration trace, IS1's numbers, coverage
  and cost.

### 08f: serve log (D67 e)
- [ ] **F1** Every serve (hit, fallback, error after the question was read) appends one JSON line
  to `<state dir>/reasoning-cache/serve-log/serve.jsonl` (the D18/D45 base, no environment
  override; tests pass a directory): UTC time in seconds, outcome, reason code, question byte
  length, a **keyed** question digest (HMAC-SHA256 under a key derived from the store key, so it
  cannot be confirmed offline like D63's record names), the embedder profile, the calibration
  values, every key's entry index, key kind and score (at most 64, then a count), the top two
  distinct entries and their margin, the matched entry's root and template (cache text), per value
  its kind and whether it passed D3 and D4 (not the value), the unexplained-number and number-word
  counts, fast accept used, equivalence verdict, coverage, answer-kind result, T/S model ids,
  per-role cost, and per-step milliseconds.
- [ ] **F2** Raw text (the question, the values, the equivalence differences, S's answer line) is
  written only when the caller enables it (`arc serve --log-raw-question`).
- [ ] **F3** Retention: the live file is capped at 1 MiB; reaching the cap rotates it to
  `serve.1.jsonl` (replacing the old one), so the log holds at most 2 MiB; one record is at most
  16 KiB (cut and marked). The directory is `0700`, files `0600`, opened without following links,
  checked for owner and mode as D45; concurrent writers do not interleave or lose rotations.
- [ ] **F4** A log failure is reported on stderr and changes neither the answer nor the exit code;
  the log is outside every store, so serving never writes a cache.

### 08a: clap (D53 amended)
- [ ] **A1** `arc`'s parser is clap (minimal features); lexopt is gone from the workspace.
- [ ] **A2** D53's properties hold: values are OS strings (non-UTF-8 where text is needed is a usage
  error); a separated value that starts with `--` or is `-h` is refused (attached `--store=--x`
  works); repeated flags are refused; clap's own error text is never printed, only our escaped
  message; exit codes unchanged. Every existing `args.rs` test passes unchanged.

### 08g: the CLI (D67 f)
- [ ] **G1** `arc serve --question FILE --store DIR --calibration FILE [--replay DIR]
  [--embedder gemma|recorded] [--embedding-dim N] [--log-raw-question]`: files read as D53 a
  (question capped at `max_query_bytes`); embedder set up as D63; live = `live_from_env` behind
  `ARC_LIVE=1`, key and `ARC_BUDGET_USD`; replay = the replay client (free, a miss is an error).
  Order: parse, environment, inputs, embedder, client (live gate), store key, open, serve; every
  refusal before the client sends nothing.
- [ ] **G2** Output: first stdout line `outcome hit` or `outcome fallback reason=<code>`, then
  labelled lines (entry, scores, values, answer, coverage, narration capped at 64 lines / 16 KiB,
  cost); every untrusted string escaped (`display_safe`). Exit 0 when an answer was served (hit or
  fallback), 1 for a setup, load or S error, 2 usage, 130 interrupted (D53 signals).
- [ ] **G3** `arc build --source-model ID` records S's model in the manifest (C1); without it,
  `unknown`.
- [ ] **G4** `e2e_serve_cli` on committed replay fixtures (scripted T and S replies, recorded real
  vectors) shows a hit with the right answer for a reworded and a new-numbers variant, and a
  fallback for an unrelated question and both near-miss kinds.

## Bounds
- Embedding the question: bounded by `max_query_bytes` and D59's `max_tokens`; tested by E2's input
  check test.
- IS1 scoring of every key (no top-k): linear in keys, bounded by the manifest cap (D45 h, at most
  about 86k keys); logged keys capped at 64 (F1 test).
- Value accounting and render: linear in question and template bytes (both capped); no regex
  backtracking.
- The guest run: D29 fuel, guest time, memory and D51 import budgets, unchanged.
- Money: the per-serve cap (E6) and the M2 guard; S's share reserved first (test: a cache path
  that exhausts its share still reaches S).
- The log: 2 MiB total, 16 KiB per record (F3 test).
- S's reply: 64 KiB of visible text; T's replies: `max_reply_bytes`.

## Validation rules for model output
- **Phase 3 (B), new fields:** B2's rules; re-asked within `max_format_retries`, then the attempt
  fails as today.
- **T extraction at serve:** D61 e/f (schema, positional count, record names) with **no re-ask**;
  any failure → S. Then D3 and D4 on the values, never re-asked.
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
- 08b: `phases::tests` B2 refusals one by one; a seed value outside its own bounds is re-asked;
  `root::tests` answer selection (single output, golden match, none), tested tuples deduplicated
  and capped; `From<&Parameter>` used by Stage 2 (T's request bytes unchanged).
- 08c: `store::tests` v3 round trip byte-identical; v2 refused; profile and dimension mismatch
  refused before any compile; each C2 entry refusal; `source: unknown` without a declaration.
- 08d: IS1 as a pure function (one entry: margin not applicable; runner-up within margin; distinct
  tie; two keys of one entry never a runner-up; boundary per D49); D3 cases (`-3` for min 0,
  `"twenty"` for an integer, 2.5 for an integer); D4 cases (`$2.50`, `25%`, `1,000`, `half`, a
  hallucinated value, an extra quantity); D5 (seed question accepted, reworded not); D6; D7's
  `compile_fail`.
- 08e: (1) reworded hit: answer right, 2 T calls, 0 S; (2) the seed question: fast accept, 1 T
  call, its request bytes equal Stage 2 round 0's; (3) unrelated: 0 T, 1 S, `below-threshold`;
  (4) extra-quantity near miss with T scripted to say "same": `unexplained-number`, no
  equivalence call (the CPU layer stands alone); (5) different-unknown near miss: `not-equivalent`;
  `true` with differences: `equivalence-uncertain`; (6) bad values: `value-range`, `value-type`,
  `value-not-in-question`, no re-ask; (7) 40 × 0.33: `answer-kind`; (8) guest error `run-failed`,
  trap `cache-fault`; (9) T failures → S; (10) primitives exhaust the cache share → `cache-cap`, S
  still paid; S's worst case above the cap → refused, no call; (11) S truncated, refused, empty,
  oversized → error; (12) T model mismatch refused at open, no call; (13) a root that returns the
  seed answer for every input is **served** on a new-numbers variant when its answer has the
  recorded kind: no check at serve recomputes the answer, and Stage 2 only ever ran the seed
  question. The test pins this behaviour and D67 records it as a residual (out of scope below).
- 08f: rotation at the cap; modes; a symlinked log refused; raw text only with the setting; the
  digest differs per store key; concurrent appends from two processes stay whole lines.
- 08a: every existing `args.rs` test unchanged on clap; a clap error never printed raw.
- 08g: `e2e_serve_cli` (G4) and the usage errors (missing `--calibration`, exit 2).

## Platform-specific tests
- 08f log file checks (`O_NOFOLLOW`, owner, mode, locking): Linux and macOS; evidence: the
  approval-time CI run (x86 Linux) or `scripts/gate-linux <sha> test`.

## Out of scope
- The dev-set calibration (values of D1) and `e2e_mvp` with real T and S replies (next slice; the
  paid recording is the user's go).
- Per-entry thresholds, master-cache merge, G variants widening the tested region (M6).
- Serving another user's cache (D45 B), a resident service, learning from misses (M7).
- An independent value check of the answer at serve (only J or S could give one); residual in (13).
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
- A `--max-serve-cost` flag (Codex): D53's rule is that no flag changes a cap.

## Spec review
(filled in after `reviewer-spec` and `scripts/codex-review spec` on the committed spec)

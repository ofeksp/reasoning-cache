# Slice 10: showcase (M5)

**Branch:** `m5/10-showcase` (10a); 10b1 `m5/10b1-showcase-script`, 10b2 `m5/10b2-serve-trace`,
10c `m5/10c-live-run`, each with its own PR (this spec's 10b/10c text: `m5/10-spec`)
**Depends on:** 10a: none (08c's manifest v3 is on `main`). 10b1: none. 10b2: 08g (`arc serve`,
#227) merged. 10c: 10b1 and 10b2 merged, Q1 decided, and the user's go with the C3 figure.
**Classification:** code; paper semantics or money: 10a no, 10b no (observes serve), 10c money
(a paid run, recorded); prints model-written text from a signed store: yes (output escaping).
**Reviewers:** 10a: tests, rust, codex, security. 10b1: tests, codex, security (the report
escapes model-written text; no Rust, so no rust reviewer). 10b2: tests, rust, codex, security.
10c: spec, tests, codex, security.
**Size:** 10a about 300 production lines (a store read path of about 80 lines, a narration
call-site listing of about 50, the `show` module about 150, a small `args.rs` addition), so a first build fits the ~300k context budget;
10b1 about 250 lines of shell and Python (no Rust build in its test), 10b2 about 350 production
lines (B1 ~120, B5 ~90, B6 ~140), each one implementer context; 10c about 150 plus fixtures.

**One-way door:** 10a no (a read-only view; no format change). 10b no (the run record is a
local file read only by its own generator; the calibration file is D67 c's, unchanged). 10c no (fixtures only),
unless the per-function tests question below is answered with a manifest change, which is then
its own one-way-door slice.

## Goal
The user's words (2026-11-26): a live-lite-style run where they "see everything": the
generated code, all the steps executing, what happens when a similar but not identical question
is served from the cache (different parameters, different wording), the actual narration, and a
test case whose cache has multiple functions. Decision row: **D69** (one row, parts a–c, each
added by the sub-slice that implements it).

## Paper reference
Observes, without changing: §2.2.1 registration (the function registry and the entry points
`q(•1…•n)`, `q(o)` with their parameter descriptions), §2.2.1 Phase 5 (narration), §2.2.2
IS1–IS4 (10b's trace). The paper describes no inspection tool or demo; all of it is ours.

## Sub-slices
| | What | Size | Files | When |
|---|---|---|---|---|
| 10a | `arc show --store DIR` | ~300 | `crates/arc-cli/src/{show,args,lib}.rs`, `crates/arc-cli/tests/*show*`, a call-site listing in `crates/arc-build/src/narration.rs`, a read path in `crates/arc-build/src/store.rs` (manager's OK needed, see A2), D69 (a) in `docs/ARCHITECTURE.md` | now |
| 10b1 | seed and variants, `scripts/showcase`, run record, report generator | ~250 (shell + Python) | `demo/showcase/*`, `scripts/showcase`, `scripts/lib/showcase_report.py`, `scripts/tests/showcase.test.sh` | now (no Rust file; independent of 08g) |
| 10b2 | `arc serve --trace LEVEL`, `arc build --print-tests`, `arc calibrate` | ~350 | `crates/arc-cli/src/{serve,build,args,lib,calibrate,trace}.rs`, `crates/arc-cli/tests/*`, serve spans in `crates/arc-serve/src/flow.rs`, test cases on `BuildOutcome` in `crates/arc-build`, D69 (b) | after 08g #227 |
| 10c | the recorded live run; `e2e_mvp` on its fixtures; the worst-case test | ~150 + fixtures | `crates/arc-cli/tests/e2e_mvp.rs`, `crates/arc-cli/tests/fixtures/mvp/*`, D69 (c) | after 10b1, 10b2, Q1 and the user's go |

## 10a: `arc show`

### Acceptance criteria
- [ ] **A1** `arc show --store DIR` (and `arc show --help`) prints the cache in `DIR`: for each
  function, in registration order: its description, its signature (inputs and outputs, in
  order), its component digest as the manifest records it (labelled so: `show` does not read
  the component), its full source, and its narration call sites (the line number
  and text of each source line holding a call site D38 c counts: reachable from `run`, not
  `narrate("")`, `narrate` bound as D38 c requires). The listing comes from the narration
  check's own parser (a new read-only function in `narration.rs` returning the counted sites
  with their 1-based lines; `check`'s pass/fail rule unchanged), never from a textual match, so
  the listed sites are exactly the ones the check counted.
  For each entry point, in registration order: its template and query keys, its root
  function, each parameter (slot, description, format example, valid range, and the contract:
  kind, shape, min, max), the conditions, `other_conditions`, the answer contract,
  `answer_output`, and the tested value tuples (labelled "tests" for the entry). Then the
  provenance: each role's model and fallbacks, the embedder profile and dimension, and whether
  primitives were used. Exit 0.
- [ ] **A2** The store is read through the trust rules of D45 unchanged: the directory checks
  (owner, mode, no symlink), the manifest cap, the MAC verified with the user's store key
  **before** anything is parsed, format and version (v3 only; another version is refused with
  "rebuild the cache"), the strict schema and the provenance checks. A manifest that
  `CacheStore::load` would refuse for its contents (duplicates, component names, digests, a
  source the gate or narration check refuses, an entry that fails the entry checks) is refused
  by `show` too, with the same `StoreError` text, escaped (where `load` refuses the same bytes
  earlier for a check `show` skips, such as the embedder identity, `show` gives the shared
  check's error). The checks use the configuration
  `arc build` and `arc serve` use (`BuilderConfig::default()` and the default `SourceGate`, as
  the CLI builds them; the CLI has no config override, so every CLI-built store was built
  under it). The read path shares `load`'s check functions rather than copying them, and a test
  shows that a manifest `load` refuses for its contents is refused by the read path with the
  same error, and one it accepts is shown. `show` never compiles, instantiates
  or embeds anything and needs no embedder, toolchain, container or client; it does not read
  the component files. It does not require the caller's embedder identity: it prints the one
  recorded. The key is `StoreKey::user()`, which creates the user's key if none exists (as every
  store user does, D45 c); a store then fails the MAC. `ARC_*`/`ANTHROPIC_*` environment checks
  apply as for `arc build` (`Env::check`).
  **Mechanism (manager, 2026-11-26: approved):** a read-only `CacheStore` method in
  `store.rs`, additive, that shares `load`'s checks up to (not including) the component reads
  and compile and returns a read-only view. **Skipped, and why that is safe for printing:**
  reading the component files, their size cap and SHA-256 digest check, compiling them, the
  embedder-identity match and re-embedding. Those checks protect *running* a component and
  *matching* against the keys; `show` does neither. Everything it prints comes from the
  manifest body, whose integrity the MAC already proves (D45 c) and whose contents pass the same
  schema, provenance, source and entry checks as at load. A component missing or tampered with
  on disk is therefore not reported by `show` (it labels the digest as the recorded one, A1);
  `load` still refuses it before any serve.
- [ ] **A3** Every string that came from the store (descriptions, sources, keys, parameter
  texts, `valid_range`, format examples, tested values, model ids, the profile) is printed with
  D46 g's character rule (`arc_llm::escape`, as `display_safe` applies it): control and format
  characters and the backslash escaped. Multi-line text (a source) keeps its line breaks: it is split
  on `\n` only (so line numbers match A1's sites; a `\r` stays and is escaped), each
  line is escaped separately and printed on its own output line, with a fixed indent, so no
  model-written byte can start an output line that looks like a label. Fields are **not** cut at
  `display_safe`'s 256 bytes (the user wants to see everything); the bound is A6's. A JSON value
  (a tested tuple, a bound) is printed as compact JSON and escaped the same way.
- [ ] **A4** Errors: a missing or unreadable store, a bad MAC, an unsupported version, a
  malformed manifest each exit 1 with one `arc show: …` line on stderr naming the problem
  (paths and any echoed text escaped), and print nothing on stdout: every check (including the
  narration site listing) runs before the first output line, so no failure can occur midway
  through the output. Usage errors exit 2 like the
  other subcommands (`--store` missing, given twice, an unknown flag). A closed stdout is
  ignored as for `arc build`.
- [ ] **A5** The `show` subcommand is added to the clap command and the top-level usage with a
  change in `args.rs` and `lib.rs` small enough to merge with 08g's `arc serve` addition (one
  new `Command` variant, one subcommand builder, no reshuffling of the existing ones).
- [ ] **A6** The output format is documented in `arc show --help` and in D69 (a): the label of
  each line, the indent rule, the order. It is stable enough for 10b's demo script and report
  generator to read.

### Bounds
- Output size: no field is cut; the total is linear in the manifest cap (D45 h, 16 MiB by
  default): the escape expansion (at most 6 bytes per input byte) plus the fixed line prefixes
  (line numbers, indent) and the second printing of narration site lines; D69 (a) states the
  exact bound (under about 52 times the cap; corrected in round-1 review, Codex), and each
  source by the narration check's `max_narration_source_bytes` (a longer one is refused as at
  load). Output is written as it is produced (streamed or per function), not built as one string
  for the whole store; tested by a source at `max_narration_source_bytes` printing in full and
  one byte over being refused (A2).
- Reading: one manifest read capped as `load` caps it; no component is read.

### Validation rules for model output
The store's contents are model-written but already accepted by the build and signed; `show`
re-applies `load`'s content checks (A2) and adds none. Its only rule is A3's escaping.

### Tests to add first
All on stores written by the test itself (`CacheStore::save` with a temp key, or `arc build
--replay` on the committed fixtures into a temp dir); no network, no model weights.
- `show` on a store with at least two functions and one entry point prints every A1 item, in
  order, with the exact lines (a golden-output test on a fixed store).
- A3: a description, source line, parameter text and tested text value holding a newline, a
  C1 control, a bidi override, a zero-width character and a backslash each come out escaped,
  and a source line that reads like a label (`entry template: …`) stays indented under its
  function.
- A1 narration: a source with `narrate` in a comment, in a string literal and as a real call
  lists only the real call (or the D38 c sites).
- A2: a store with a flipped manifest byte (MAC), a v2 header, a store owned by another mode
  (group-writable) and a symlinked store dir each exit 1 with nothing on stdout; a store whose
  component file is missing still shows (no component read) if the preferred mechanism lands.
- A4/A5: usage errors exit 2; `arc show --help` exits 0.
- Mutation-confirmed per the template: the escaping, the order and the MAC-before-parse path.

### Platform-specific tests
None (directory and mode checks are `load`'s, already tested on both platforms).

### Out of scope (10a)
- Per-function tests: the manifest (v3) does not store Phase 5's `test_inputs` or J's cases,
  only each entry's tested tuples. Manager's decision (2026-11-26, option 3 of three; manifest
  v4 stays out): 10a shows the entry-level tested tuples only and `arc show --help` says so;
  `arc build` emitting each accepted function's test cases is 10b (B5).
- Running anything (that is `arc serve`, 08g/10b).

## 10b: seed, demo script, report, `arc serve --trace`

10b is split for the timeline (manager, 2026-11-27: do now what does not need 08g's code):
**10b1** (now; no Rust file: `demo/showcase/*`, `scripts/showcase`, the report generator and
their script tests) and **10b2** (after 08g #227 merges: `arc serve --trace`, `arc build
--print-tests`, `arc calibrate`). Each has its own branch and PR. 10b1 is written against the
interfaces below; where one is 08g's or 10b2's it is cited, with what to re-check.

### The seed and the variants (B2)
Files under `demo/showcase/`: `query.txt`, `transcript.txt`, `golden.txt`, `variants.tsv`,
`dev.tsv`, one `variants/NN-<name>.txt` per variant (the exact question bytes `arc serve`
reads, no trailing newline, so the "same" variant is byte-equal to `query.txt`).

**Seed** (`query.txt`):

> A lemonade stand is open for 6 days. Each day it sells 45 cups of lemonade at 1.5 dollars per
> cup and 20 cookies at 2 dollars per cookie, and it spends 30 dollars on supplies. How much
> profit, in dollars, does the stand make over the whole period?

**Golden** (`golden.txt`): `465`. **Transcript** (`transcript.txt`, S's visible solution in
D20's form, written by the lead and committed; see Alternatives):

```
Lemonade sales per day: 45 cups × 1.5 dollars = 67.5 dollars.
Cookie sales per day: 20 cookies × 2 dollars = 40 dollars.
Revenue per day: 67.5 + 40 = 107.5 dollars.
Profit per day: 107.5 − 30 = 77.5 dollars.
Profit over 6 days: 77.5 × 6 = 465 dollars.
The answer is 465.
```

Why this seed:
- **≥ 3 functions.** Five arithmetic steps of three kinds (two products, a sum, a difference,
  a scaling by days) with intermediate quantities a reader would name (daily lemonade sales,
  daily cookie sales, daily profit, total profit). At D8's medium granularity a plan of 3–5
  functions is the expected shape; Phase 4 decides, so the criterion is checked on the real
  build (10c C2). If the recorded build has fewer than 3 functions, 10c reports it and a new
  seed needs another paid run (the user's go again).
- **D68 d numerals.** Every number is in shortest form (`1.5`, not `1.50`; no thousands
  separator), so the template rendered with the seed values gives the query back byte for
  byte. Six distinct numbers (6, 45, 1.5, 20, 2, 30), none repeated, so no number has to be
  both a slot and literal text.
- **Scalar values only, no text slot.** No name, no list, no percent sign and no currency
  symbol glued to a number: every expected parameter is a numeric scalar (`integer` or
  `money`), so the fast accept is reachable (D67 c: every slot scalar, no unwitnessed text)
  and no glued-slot rule (D68 c) applies.
- **No cross-parameter restriction.** Only products, sums and one difference, all valid for
  any non-negative inputs; nothing like "given away ≤ baked" or "divides evenly", which
  Phase 3's closed condition list cannot express and would set `other_conditions`, sending
  every new-numbers variant to S as `unchecked-condition` (D67 c). A negative profit is a
  valid answer, so the answer contract needs no lower bound (Phase 3 may still set one; the
  variants all have positive answers).
- **No number words** (`twice`, `half`, `dozen`), so D4's accounting sees exactly the six
  numerals.

**Variants** (`variants.tsv`, columns `id`, `file`, `kind`, `expected`, `answer`, `why`; the
`expected` codes are what `scripts/showcase` compares with `arc serve`'s first line, G2):

| id | kind | question (changes from the seed) | expected | answer | why |
|---|---|---|---|---|---|
| 01 | same | the seed, byte for byte | `hit` fast accept | 465 | IS1 best is the seed's own query key; T recovers the seed values, a witnessed tuple; the rendering equals the question, so no equivalence call (D67 c fast accept) |
| 02 | new numbers | "…open for 4 days … sells 60 cups … at 2.5 dollars per cup and 15 cookies at 3 dollars per cookie, and it spends 25 dollars on supplies…" (same wording) | `hit` fast accept | 680 | extrapolated tuple, every slot scalar, rendering equals the question: fast accept without a call; coverage `extrapolated`. Becomes `fallback reason=unchecked-condition` if Phase 3 set `other_conditions` (then 10c records and explains it) |
| 03 | reworded | "Over 6 days, a lemonade stand sells 45 cups of lemonade per day for 1.5 dollars each and 20 cookies per day for 2 dollars each. Supplies cost it 30 dollars a day. What is its total profit in dollars?" | `hit` via equivalence | 465 | same values (witnessed), rendering differs from the question, so T's equivalence call (E4) decides; expected `same` |
| 04 | both | "For 3 days, a lemonade stand sells 50 cups per day at 1.25 dollars a cup and 12 cookies per day at 1.5 dollars a cookie. It pays 20 dollars a day for supplies. What total profit in dollars does it make?" | `hit` via equivalence | 181.5 | new values (extrapolated) and new wording; the equivalence call decides; the answer is not whole, so a `money` answer contract is exercised |
| 05 | near miss, extra quantity | the seed with "…spends 30 dollars on supplies and 10 dollars on a permit." | `fallback reason=unexplained-number` | 405 (S) | IS1 still selects the entry; T fills the six slots, and the question's `10` is explained by no slot or literal (D4), so the cache refuses before any equivalence call. If T folds 30 + 10 into one value, the reason is `value-not-in-question` instead (also S, also before the equivalence call) |
| 06 | near miss, changed unknown | the seed with the last sentence "How much revenue, in dollars, does the stand make over the whole period, before paying for supplies?" | `fallback reason=not-equivalent` | 645 (S) | numbers and values identical, so D3/D4 pass and the rendering differs; the equivalence call must see that revenue is not profit. A `hit` with 465 here is a false hit the report shows as such |
| 07 | unrelated | "A train travels 180 kilometres in 2 hours. What is its average speed in kilometres per hour?" | `fallback reason=below-threshold` | 90 (S) | IS1 best below the calibrated `min_score`: no T call at all |

Two near misses instead of one (7 serves, not 6): PLAN's MVP pass asks for 1–2, and these two
show the two different gates (D4's deterministic accounting, and T's equivalence judgement).
No variant expects a refusal (exit 1); one is a failed run, reported as such. Variant answers
are checked by hand: 02: (60 × 2.5 + 15 × 3 − 25) × 4 = 680; 04: (50 × 1.25 + 12 × 1.5 − 20) × 3
= 181.5; 05: (67.5 + 40 − 30 − 10) × 6 = 405; 06: (67.5 + 40) × 6 = 645.

**Calibration dev set** (`dev.tsv`, columns `label`, `question`; label `pass` = must clear IS1,
`miss` = must not): the seven variants (01–06 `pass`, the near misses included because IS1
should select the entry and the later gates refuse them; 07 `miss`) plus two `pass`
paraphrases with new numbers and two `miss` questions ("A rectangle is 12 metres long and 7
metres wide. What is its area in square metres?", "Tom reads 25 pages a day. How many days
does he need to finish a 300-page book?"): 11 questions, PLAN's "~10" (M5 spec decisions,
IS1 threshold).

### 10b1 acceptance criteria (now)
- [ ] **B2** `demo/showcase/` holds the files above, byte-exact; `variants.tsv` and `dev.tsv`
  are tab-separated UTF-8 with a header row; every question file is at most 32 KiB (the
  builder's `max_query_bytes`), has no trailing newline and no CR. A script test checks the
  seed against D68 d's rules that can be checked without a build: every numeral of
  `query.txt` (`[0-9]+(\.[0-9]+)?`) is in shortest form (no leading zero except `0.x`, no
  trailing fractional zero, no separator), no numeral repeats, and variant 01 is byte-equal
  to `query.txt`.
- [ ] **B3** `scripts/showcase [--replay DIR | --live] [--out RUN_DIR] [--arc PATH]`
  runs, in order: `arc build` (query, transcript, golden from `demo/showcase/`, a new store
  under `RUN_DIR/store`, `--trace info`), `arc show --store RUN_DIR/store`, the calibration
  step (below), then `arc serve` once per row of `variants.tsv` (`--question`, `--store`,
  `--calibration`, and `--trace info` once 10b2 adds it), and finally the report (B4).
  - **Replay is the default.** `--replay DIR` defaults to `crates/arc-cli/tests/fixtures/mvp`
    (10c); a missing directory is an error naming it, exit 2. Every `arc` call gets
    `--replay DIR` and, for the embedder, `recorded` (the default with `--replay`, D63). The
    calibration step in replay mode copies `DIR/calibration.json` (10c commits it).
  - **Live only through the 10c command.** `--live` is refused (exit 2, nothing run) unless
    `ARC_SHOWCASE_LIVE=1`, `ARC_LIVE=1` and `ANTHROPIC_API_KEY` are set, and `--out` names a
    directory that does not exist yet. The script never reads `.env` and never prints the
    environment. In live mode it sets the caps itself, per step: the build gets
    `ARC_BUDGET_USD=$ARC_SHOWCASE_BUILD_CAP` (default `8`), each serve
    `ARC_BUDGET_USD=0.5` and `--max-serve-cost 0.5` (08g G1), so the run's worst case is the
    C3 figure whatever `ARC_BUDGET_USD` the caller exported; a cap given above the C3 figure's
    build cap is refused. Live recording (`ARC_RECORD=1`, `ARC_FIXTURES_DIR`,
    `--record-embeddings`) targets `RUN_DIR/fixtures`, which 10c copies into the committed
    fixture directory. **Pending Q1** (below): whether the serves can record.
  - **Home.** Replay mode runs every `arc` call with `HOME=RUN_DIR/home` (and
    `XDG_STATE_HOME`, `XDG_DATA_HOME` under it), so the store key and serve log are private
    to the run and the user's state is untouched. Live mode keeps the caller's `HOME`: the
    budget ledger (D18) and its monthly cap live there and must count the run.
  - **Steps don't stop the run** except: a build that exits non-zero ends the run after
    writing its record (nothing to show or serve), and a refused calibration (no separating
    threshold, 10b2) ends it before any serve, so no paid serve runs on a bad threshold.
  - **Summary.** After the serves it prints one line per variant: `variant 01 same: expected
    hit, got hit (fast accept) answer 465`, and `mismatch` where the first stdout line or the
    answer differs from `variants.tsv`. Exit 0 when every step ran (mismatches included:
    they are findings, not script failures), 1 when a step could not run or the build failed,
    2 usage.
- [ ] **B3r** **Run record (D69 b's format).** `RUN_DIR/run.json` and one directory per step,
  `RUN_DIR/steps/NN-<name>/` (`NN` from 01 in run order; `<name>` `build`, `show`,
  `calibrate`, `serve-<variant id>`) holding `argv` (one argument per line; the arguments are
  repository paths and fixed flags, never secrets), `stdout`, `stderr`, `status` (the exit
  code, or `signal N`) and `ms`. `run.json`: `{"format": "arc-showcase-run", "version": 1,
  "mode": "replay"|"live", "head": "<git sha>", "dirty": bool, "replay": "<dir>"|null,
  "steps": ["01-build", ...]}`. Streams are stored as `arc` wrote them (already escaped by
  `arc`: G2, D69 a, D66); the record adds nothing model-written of its own.
- [ ] **B4** `scripts/showcase report RUN_DIR [OUT.html]` (also the last step of a run;
  default `RUN_DIR/report.html`) writes one self-contained HTML file: no script, no external
  resource (no `src`/`href` to anything but in-page anchors), inline CSS only, a
  `Content-Security-Policy` meta of `default-src 'none'; style-src 'unsafe-inline'`. Sections:
  the run header (mode, head, dirty), the seed (query, transcript, golden), the build (its
  stdout, the summary and the trace from stderr), the cache (`arc show`'s output, with each
  function's source as a code block and the narration sites marked), the calibration, then
  one section per variant: question, expected outcome, `arc serve`'s stdout, its trace, and
  a mismatch banner when the summary flagged one. Every byte taken from the run record (and
  from `demo/showcase/`) is decoded as UTF-8 with invalid sequences replaced by U+FFFD and
  HTML-escaped (`&`, `<`, `>`, `"`, `'`), on top of `arc`'s own escaping; nothing from the
  record is ever placed in an attribute, a tag name, CSS or a URL. Each stream is cut at 4 MiB
  with a visible "cut: N more bytes" line, so the page is bounded by about 4 MiB × the number
  of streams (40 for 7 variants) plus fixed markup.
- [ ] **B4i** The report generator is a Python 3 standard-library script
  (`scripts/lib/showcase_report.py`, run as `python3 -I`), with no third-party package and no
  network; `scripts/showcase` checks `python3` exists before the first step (exit 2 if not).
- [ ] **B3t** `scripts/tests/showcase.test.sh` (runs in `gate test`, no Rust build: it puts a
  stub `arc` on `--arc PATH` that records its argv and environment and prints canned output):
  step order and arguments; replay default and the missing-directory error; `--live` refused
  without each of the three variables and with an existing `--out` (nothing run, the stub
  never called); live mode passes the per-step caps and recording variables and keeps `HOME`,
  replay mode sets the private `HOME`; a failed build stops the run after its record; the
  summary's `mismatch` lines; the run record's files; and the report: a stub output holding
  `<script>`, `"><img src=x onerror=…>`, `&amp;`, a NUL, invalid UTF-8 and a 5 MiB stream comes
  out escaped, cut and with no `<script`, `<img` or `src=` outside the fixed markup (checked
  by parsing the page with `html.parser` and listing every tag and attribute: only the
  generator's own fixed set appears).

### 10b2 acceptance criteria (after 08g #227 merges)
Built on 08g's `arc serve` (08 spec, "08g spec" block, G1 and G2): flags, the order, and the
stdout lines `outcome …`, `entry`, `scores`, `values`, `answer`, `coverage`, `result`,
`narration`, `cost`, `text`. **Re-check when 08g merges:** the flag names (`--question`,
`--store`, `--calibration`, `--replay`, `--embedder`, `--max-serve-cost`), the first-line
format and `answer` line that B3's summary parses, the `cost` line, and that `serve.rs` still
prints no trace (08g A16); update B3 and its test if any changed.
- [ ] **B1** `arc serve --trace LEVEL` (and `ARC_TRACE`, the flag wins; D66's subscriber and
  level parsing, shared with `arc build`'s `trace.rs`, not copied) prints to stderr, at
  `info`, one span per serve step with its outcome and `ms`: `serve` (whole), `match` (IS1:
  `keys`, `entries`, `best`, `runner_up`, `margin` or absent, the decision code), `extract`
  (IS2: outcome code), `check` (D3/D4/D6: outcome code, `coverage`, `fast_accept`),
  `dispatch` (IS3: outcome code, `fault` class), `equivalence` (E4: `same`/`different`/
  `uncertain`, or absent when the fast accept skipped it), `source` (E5: outcome code); the
  model calls' existing `complete` spans (D66) nest inside. A step that did not run has no
  span. Fields follow D66's rule (ids, counts, scores, durations, fixed names; never the
  question, values, answer, narration or replies); the content the user wants to see stays in
  G2's stdout lines. Spans live in `arc-serve`'s flow (`flow.rs`); no field is added to `Trace`
  or the log record.
- [ ] **B5** `arc build --print-tests` prints, after the build's existing output and only on a
  saved cache, each accepted function's Phase 5 test cases: per function in registration
  order, `function K: <id>`, then per case `  test I input: <compact JSON>` and `  test I
  output: <compact JSON>` (the outputs J accepted), each value escaped with D46 g's rule
  (`escape_untrusted`, as `arc show` does) and cut at 1 KiB escaped, at most 32 cases per
  function then a count line. Channel: labelled stdout lines behind the flag (not a D66
  amendment: tracing fields stay content-free). `arc-build` exposes the cases on
  `BuildOutcome` (read-only; no manifest change, so v3 stays and `arc show` still shows only
  the entry-level tuples).
- [ ] **B6** `arc calibrate --store DIR --dev FILE --out FILE [--replay DIR] [--embedder
  gemma|recorded] [--embedding-dim N] [--record-embeddings DIR]`: reads the store with
  `CacheStore::inspect` (D69 a; no component read), refuses a store with more than one entry
  point (per-entry thresholds are M6), embeds the entry's keys and each dev question with the
  configured embedder exactly as `arc serve` does, and scores each question as IS1 does
  (`score_keys`): a test shows the score equals the `best` `arc serve --trace` reports for the
  same question on the same recorded vectors. Rule: `min_score` = the midpoint of the lowest
  `pass` score and the highest `miss` score; `min_margin` = 0 (one entry: IS1's margin is not
  applicable, E3 a). Refused (exit 1, no file) when the lowest `pass` score is not above the
  highest `miss` score, naming the two labels' counts and both scores, never a question. It
  prints every question's label and score (the question escaped) and writes the strict D67 c
  calibration JSON (`format`, `version` 1, the embedder `profile`, `min_score`,
  `min_margin`), which `Calibration::parse` accepts. Free: no client is built, nothing is
  sent; with `--record-embeddings DIR` every vector it embeds is recorded (D63's format), which
  covers the serve questions, since every variant is in `dev.tsv`.
- [ ] **B3'** `scripts/showcase` adds `--trace info` to serves, `--print-tests` to the build,
  and in live mode runs `arc calibrate --embedder gemma --record-embeddings RUN_DIR/fixtures/
  embeddings` between `show` and the first serve, writing `RUN_DIR/calibration.json`.

### Bounds
- Run record: per step, the streams `arc` bounds itself (G2's caps for serve; `arc show`'s
  linear bound, D69 a; the build's summary and trace); the script adds nothing unbounded.
- Report: 4 MiB per stream (B4).
- `arc calibrate`: the dev file at most 64 KiB and 64 questions, each at most
  `max_query_bytes`.

### Validation rules for model output
10b reads model-written text only as `arc` prints it (already escaped); the report adds the
HTML escaping of B4 and places nothing in attributes or URLs. `arc build --print-tests` and
`arc calibrate` print model-written strings with D46 g's rule (B5, B6).

### Tests to add first
- 10b1: `scripts/tests/showcase.test.sh` (B3t) and the seed checks (B2).
- 10b2: arc-serve: a replayed serve under a capturing subscriber shows the spans of each path
  (fast accept: `match`, `extract`, `check`, `dispatch`, no `equivalence`; equivalence hit;
  `below-threshold`: `match` and `source` only; `unexplained-number`: no `dispatch`) and no
  span field holds the question, a value or the answer (a marker string in each, searched in
  the captured output). arc-cli: `serve_trace_flag_and_env` (flag wins, invalid level exit
  2), `build_print_tests_lines` (escaping, the 1 KiB cut, the 32-case cap, absent without
  the flag and on a failed build), `calibrate_*` (rule, refusal with no file, more than one
  entry refused, the strict JSON parses with `Calibration::parse`, score parity with serve).
  Mutation-confirmed per the template.

### Platform-specific tests
None.

### Out of scope (10b)
- Calibrating more than one entry (M6, per-entry thresholds) and margins between entries.
- Any change to what serve sends, accepts or logs (D67 is observed, not changed).
- Publishing the report (the manager does).

## 10c: the recorded live run

**Depends on:** 10b1 and 10b2 merged, Q1 decided (below), and the user's go with the C3 figure.

### Acceptance criteria
- [ ] **C1** One command for the user, in `docs/handoffs/M5-06-q6-spike.md`'s style, written
  into the 10c handoff: clean checkout at `origin/main` (checked before and again after the
  build), `cargo build --release -p arc-cli --features gemma --locked` before the key is set,
  the container image present (`scripts/container-image`), the Gemma weights present
  (`scripts/fetch-model.sh`), `ANTHROPIC_API_KEY` taken from `.env` only as a shell
  assignment (never an argument), `ARC_LIVE=1 ARC_SHOWCASE_LIVE=1`, and `scripts/showcase
  --live --out <new dir>`. Run with no agent sessions active (the key sits in the process
  environment, as for live-lite). **Neither the lead nor any subagent runs it** (D64 covers
  `scripts/live-lite` only).
- [ ] **C2** The recording (LLM fixtures, embeddings, `calibration.json`, the run record) is
  committed under `crates/arc-cli/tests/fixtures/mvp/`, and `e2e_mvp` (in `gate full`'s
  replayed e2e) replays it with `scripts/showcase --replay` semantics: the build succeeds with
  a summary of **≥ 3 functions**; `arc show`'s output equals the recorded one byte for byte
  (the store is rebuilt and signed with the test's own key; the `cache store` path line is
  the only line allowed to differ); `arc calibrate` on the recorded vectors writes a file equal to the committed one;
  each variant's first line and answer equal the recording. The expected table above is the
  prediction; where the recording differs (say variant 02 as `unchecked-condition`, or 06 a
  false hit), the PR explains each difference and the assertion follows the recording.
- [ ] **C3** The worst case below is printed by a test (`mvp_worst_case_is_the_cap_sum`):
  it recomputes the per-call maxima from `config/prices.toml` and `RoleConfig::default_for`,
  the uncapped call-cap sum, and asserts the hard bound equals the build cap plus seven serve
  caps, with the build cap and serve cap read from what `scripts/showcase --live` passes (its
  test, B3t, pins them).
- [ ] **C4** The report page from the live run's record (B4), which the manager publishes.

### Worst-case and expected cost (C3)
Prices (`config/prices.toml`, read 2026-11-20): Opus 5.5 $4 in / $20 out per MTok, dearest
prompt rate $8 (1-hour cache write); Haiku 5.5 dearest prompt rate $1 (cache write 1 h, upper
tier), dearest output $2.50. Roles (`RoleConfig::default_for`): S, B, J on Opus 5.5 at effort
`high`, `max_tokens` 16,000; T on Haiku 5.5 at `low`, 2,048; no fallbacks. The guard's
per-call maximum (D14, D24, D61 d) = 1.1 × (prompt × dearest prompt rate + `max_tokens` ×
dearest output rate), prompt = request bytes + 4,096 for a structured call. Calibration and
`arc show` cost nothing (local embedder, no client).

**Per call** (request bytes as in the Q6 recording and estimated for serves):

| call | max_tokens part | prompt part | per-call maximum |
|---|---|---|---|
| Opus structured, 6 KiB request (B Phases 1–4, J) | 16,000 × $20/M = $0.320 | (6,144 + 4,096) × $8/M = $0.082 | **$0.442** |
| Opus structured, 64 KiB request (a large Phase 5 call) | $0.320 | (65,536 + 4,096) × $8/M = $0.557 | **$0.965** |
| S, 1 KiB request (serve fallback, no schema) | $0.320 | 1,024 × $8/M = $0.008 | **$0.361** |
| T structured, 3 KiB request (extraction, equivalence) | 2,048 × $2.50/M = $0.00512 | (3,072 + 4,096) × $1/M = $0.00717 | **$0.0135** |

**Build, uncapped** (the call caps of `BuilderConfig::default()` / `PipelineCaps`, which
`arc build` uses unchanged: B ≤ 160 calls, J ≤ 160, T ≤ 32, all request bytes ≤ 64 MiB;
primitives off; one attempt): outputs 160 × $0.32 + 160 × $0.32 + 32 × $0.00512 = $102.56;
prompts at most 64 MiB × $8/M = $536.87 plus the structured allowance 320 × 4,096 × $8/M +
32 × 4,096 × $1/M = $10.62; × 1.1 = **$715.06**. The call caps therefore do not bound the
money; the cost caps do:
- the build: the guard refuses any call with spent + its maximum > `ARC_BUDGET_USD`, and D43's
  build budget does the same at `max_build_cost` ($10 default); the script sets
  `ARC_BUDGET_USD=8` for the build, so the build spends **≤ $8.00**;
- each serve: E6's per-serve cap `--max-serve-cost 0.5` (with the run cap equal, E1), covering
  T's two calls and S, so **≤ $0.50** per serve; the arithmetic worst case is lower:
  2 × $0.0135 + $0.361 = $0.388 (a near miss that reaches S after both T calls).

**Hard worst case: $8.00 + 7 × $0.50 = $11.50** (7 × $0.388 = $2.72 by arithmetic, so $10.72
is the most the serves can reach under these prices). One documented exception, as in the Q6
spike: a reply billed with a non-standard modifier the request never asks for (fast mode, an
unknown service tier) is priced at up to 2× and flagged, and the guard stops the run after that
one call; it is not expected and bounded by one call's maximum.

**Expected:** about **$1.00** (likely $0.50–3.00). Build: Phases 1–4 about $0.08 (Q6 recorded
$0.06 for four B phases on a simpler question); Phase 5 about $0.09 per try (a candidate of 2–3
k output tokens and a J verdict) × 4–5 functions × 1.5–2 tries ≈ $0.55–0.90; root validation
about $0.02. Serves: T calls about $0.0002 each; S for the three fallbacks (05, 06, 07) about
$0.02–0.05 each. **Cap to set:** `ARC_BUDGET_USD=8` for the build (the script sets it), $0.50
per serve; the user's approval is for **$11.50**.

### Open questions for the manager (before 10c)
- **Q1 (blocks recording the serves).** D67 d's E1 refuses `ARC_RECORD` on a paid client (raw
  questions would be kept outside F2's retention), so a live `arc serve` cannot record its T
  and S replies, and `e2e_mvp` could not replay the serves. Options: **(a)** an explicit
  opt-in, e.g. `arc serve --record-fixtures` (or E1 accepting `ARC_RECORD=1` when
  `ARC_SERVE_RECORD=1` is also set), documented as for committed demo questions only; a D67
  d amendment in 10b2 (arc-serve and arc-cli); **(b)** record the build only; `e2e_mvp`
  replays the serves with scripted T and S replies as 08g's G4 does, and the live serves'
  verdicts exist only in the live run's report; **(c)** as (b), but no serve is run live at
  all. Recommendation: (a): the questions are committed demo text, so the retention concern
  does not apply, and the user asked to see the real equivalence calls and S answers replayed.
- **Q2.** The M5 spec decisions say J committees of two (`judge_committee_size = 2`); `arc
  build` uses `BuilderConfig::default()`, committee 1. The showcase follows the CLI (1)
  unless the manager decides otherwise; 2 adds about $0.10 typical and changes no cap.
- **Q3.** The transcript is written by the lead (see Alternatives); S is not called during the
  build. The provenance then records `source` as `unknown` (no `--source-model`), and serve
  reports `source differs` on stderr (E1).

### Out of scope (10c)
- A second seed or the grown set (M6).

## Alternatives considered
n/a (not a one-way door). 10a A2's two mechanisms are recorded above; the choice is the
manager's because the preferred one touches `store.rs`.

10b/10c (not one-way doors; recorded for the manager):
- **The transcript.** Chosen: written by the lead in D20's form and committed (free, reviewed,
  deterministic). Rejected for now: one live S call before the build, which needs a CLI path
  `arc` does not have (`arc build` takes `--transcript FILE`; S runs only as serve's fallback)
  and adds up to $0.36 to the worst case. If the manager prefers S's own transcript, 10b2 adds
  the path and C3 adds one S call.
- **Calibration.** Chosen: an `arc calibrate` subcommand (B6), reusable beyond the demo and the
  PLAN's "calibrated on a dev set with the real embedder". Rejected: an ignored test binary as
  a tool (as `regenerate_embeddings.rs`), which hides a user step inside `cargo nextest`, and a
  hand-picked threshold (PLAN: "No guessed default for the MVP").
- **Report generator.** Chosen: a Python 3 standard-library script (the run record is files; no
  Rust build needed to render it; `html.escape` and `html.parser` give the escaping and its
  test). Rejected: a Rust `arc report` subcommand (more Rust surface for a demo page) and
  shell `sed` escaping (fragile on invalid UTF-8).
- **Test cases (B5).** Chosen: stdout lines behind `--print-tests`. Rejected: a D66 amendment
  allowing content in tracing fields (D66's rule exists so traces can be shared), and a
  manifest v4 (manager, 2026-11-26, option 3).

## Spec review
`reviewer-spec` on `docs/slices/M5/10-showcase.md` at `f8f4e3e4f182fc416ec1c0a700cccb1f5466d60e`:
0 blockers, 2 major, 7 minor
(https://github.com/ofeksp/reasoning-cache/pull/222#issuecomment-7203356161). Changed: narration
sites come from the check's parser via a new `narration.rs` function (M1; Files and Size
updated); the re-check configuration is the CLI's defaults and the read path shares `load`'s
checks with a parity test (M2, minor 2); key creation by `StoreKey::user()` documented and
accepted (minor 1); escape bound 6 (minor 3); all checks before the first output line (minor 4);
split on `\n` only (minor 5); digest labelled as recorded (minor 6); D69/ARCHITECTURE in Files,
`Env::check` applies (minor 7). No second round (Slice cycle step 2).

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
lines (B1 ~110, B5 ~90, B6 ~140, B8 ~60, B9 ~20; B7 ~40 if chosen), split into two
implementer assignments when its own spec is detailed after 08g; 10c about 150 plus fixtures.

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
| 10b2 | `arc serve --trace LEVEL`, `arc build --print-tests` and `--judge-committee`, `arc calibrate`, `arc solve`, B7 if Q1 = (a) | ~480 (split into two assignments, "10b2 detail") | `crates/arc-cli/src/{serve,build,args,lib,calibrate,solve,trace}.rs`, `crates/arc-cli/tests/*`, serve spans in `crates/arc-serve/src/flow.rs`, a read-only key-scoring entry for an inspected store in `crates/arc-serve/src/select.rs` (B6), the recording setting in `crates/arc-serve/src/session.rs` (B7), `scripts/showcase` and its test for B3' (after #236; manager 2026-11-27) (with `tracing` added to `crates/arc-serve/Cargo.toml` from `[workspace.dependencies]`, D66's features), test cases on `BuildOutcome` in `crates/arc-build`, D69 (b) | after 08g #227 |
| 10c | the recorded live run; `e2e_mvp` on its fixtures; the worst-case test | ~250 test lines + fixtures (10c detail) | `crates/arc-cli/tests/e2e_mvp.rs`, `crates/arc-cli/tests/fixtures/mvp/*`, D69 (c) | after 10b1, 10b2, Q1 and the user's go |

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
Files under `demo/showcase/`: `query.txt`, `golden.txt`, `caps.env`, `variants.tsv`,
`dev.tsv`, one `variants/NN-<name>.txt` per variant (the exact question bytes `arc serve`
reads, no trailing newline, so the "same" variant is byte-equal to `query.txt`).

**Seed** (`query.txt`):

> A lemonade stand is open for 5 days. Each day it sells 45 cups of lemonade at 1.5 dollars per
> cup and 20 cookies at 2.5 dollars per cookie, and it spends 30 dollars on supplies. How much
> profit, in dollars, does the stand make over the whole period?

**Golden** (`golden.txt`): `437.5`. **Transcript:** S solves the seed (PLAN's MVP target: "S
solves it, B builds the cache"; D20: S's visible written solution) with `arc solve` (B8) as the
run's first step; its reply is the build's `--transcript`, and the build declares
`--source-model` (08g G3) as S's configured model. The run stops before the paid build when
S's answer line is missing or differs from `golden.txt` (compared as decimals). A solution of
the expected shape, for the script's tests only (`scripts/tests/showcase/transcript.txt`):

```
Lemonade sales per day: 45 cups × 1.5 dollars = 67.5 dollars.
Cookie sales per day: 20 cookies × 2.5 dollars = 50 dollars.
Revenue per day: 67.5 + 50 = 117.5 dollars.
Profit per day: 117.5 − 30 = 87.5 dollars.
Profit over 5 days: 87.5 × 5 = 437.5 dollars.
The answer is 437.5.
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
  byte. Six distinct numbers (5, 45, 1.5, 20, 2.5, 30), none repeated, so no number has to be
  both a slot and literal text.
- **Scalar values only, no text slot.** No name, no list, no percent sign and no currency
  symbol glued to a number: every expected parameter is a numeric scalar (`integer` or
  `money`), so the fast accept is reachable (D67 c: every slot scalar, no unwitnessed text)
  and no glued-slot rule (D68 c) applies.
- **Non-whole prices and answer.** Both prices (`1.5`, `2.5`) and the answer (`437.5`) are
  not whole, so Phase 3 has no seed evidence for typing a price or the answer `integer`;
  otherwise variant 04's `1.25` and `181.5` would fall back as `value-type` or `answer-kind`
  (spec review minor 8). Counts (days, cups, cookies) are whole in every variant, so an
  `integer` count is consistent with all of them.
- **No cross-parameter restriction.** Only products, sums and one difference, all valid for
  any non-negative inputs; nothing like "given away ≤ baked" or "divides evenly", which
  Phase 3's closed condition list cannot express and would set `other_conditions`, sending
  every new-numbers variant to S as `unchecked-condition` (D67 c). A negative profit is a
  valid answer, so the answer contract needs no lower bound (Phase 3 may still set one; the
  variants all have positive answers).
- **No number words** (`twice`, `half`, `dozen`), so D4's accounting sees exactly the six
  numerals.

**Variants** (`variants.tsv`, columns `id`, `file`, `kind`, `expected`, `path`, `answer`, `why`; the
`expected` codes are what `scripts/showcase` compares with `arc serve`'s first line, G2):

| id | kind | question (changes from the seed) | expected | path | answer | why |
|---|---|---|---|---|---|---|
| 01 | same | the seed, byte for byte | `hit` | `fast` | 437.5 | IS1 best is the seed's own query key; T recovers the seed values, a witnessed tuple; the rendering equals the question, so no equivalence call (D67 c fast accept) |
| 02 | new numbers | "…open for 4 days … sells 60 cups … at 2.5 dollars per cup and 15 cookies at 3 dollars per cookie, and it spends 25 dollars on supplies…" (same wording) | `hit` | `fast` | 680 | extrapolated tuple, every slot scalar, rendering equals the question: fast accept without a call; coverage `extrapolated`. Becomes `fallback reason=unchecked-condition` if Phase 3 set `other_conditions` (then 10c records and explains it) |
| 03 | reworded | "Over 5 days, a lemonade stand sells 45 cups of lemonade per day for 1.5 dollars each and 20 cookies per day for 2.5 dollars each. Supplies cost it 30 dollars a day. What is its total profit in dollars?" | `hit` | `equivalence` | 437.5 | same values (witnessed), rendering differs from the question, so T's equivalence call (E4) decides; expected `same` |
| 04 | both | "For 3 days, a lemonade stand sells 50 cups per day at 1.25 dollars a cup and 12 cookies per day at 1.5 dollars a cookie. It pays 20 dollars a day for supplies. What total profit in dollars does it make?" | `hit` | `equivalence` | 181.5 | new values (extrapolated) and new wording; the equivalence call decides; the answer is not whole, so a `money` answer contract is exercised |
| 05 | near miss, extra quantity | the seed with "…spends 30 dollars on supplies and 10 dollars on a permit." (inside the "Each day" sentence, so per day) | `fallback reason=unexplained-number` | `-` | 387.5 (S) | IS1 still selects the entry; T fills the six slots, and the question's `10` is explained by no slot or literal (D4), so the cache refuses before any equivalence call. If T folds 30 + 10 into one value, the reason is `value-not-in-question` instead (also S, also before the equivalence call) |
| 06 | near miss, changed unknown | the seed with the last sentence "How much revenue, in dollars, does the stand make over the whole period, before paying for supplies?" | `fallback reason=not-equivalent` | `equivalence` | 587.5 (S) | numbers and values identical, so D3/D4 pass and the rendering differs; the equivalence call must see that revenue is not profit. A `hit` with 437.5 here is a false hit the report shows as such |
| 07 | unrelated | "A train travels 180 kilometres in 2 hours. What is its average speed in kilometres per hour?" | `fallback reason=below-threshold` | `-` | 90 (S) | IS1 best below the calibrated `min_score`: no T call at all |

Two near misses instead of one (7 serves, not 6): PLAN's MVP pass asks for 1–2, and these two
show the two different gates (D4's deterministic accounting, and T's equivalence judgement).
No variant expects a refusal (exit 1); one is a failed run, reported as such. Variant answers
are checked by hand: 02: (60 × 2.5 + 15 × 3 − 25) × 4 = 680; 04: (50 × 1.25 + 12 × 1.5 − 20) × 3
= 181.5; 05: (67.5 + 50 − 30 − 10) × 5 = 387.5; 06: (67.5 + 50) × 5 = 587.5.

**Calibration dev set** (`dev.tsv`, columns `label`, `question`; label `pass` = must clear IS1,
`miss` = must not). It shares no question with the variants, so the variants' IS1 outcomes
are evidence the threshold was not fitted to (Codex spec review M6); PLAN's "~10" (M5 spec
decisions, IS1 threshold):

| label | question |
|---|---|
| pass | A lemonade stand runs for 7 days and sells 30 cups a day at 2 dollars a cup and 10 cookies a day at 1.5 dollars a cookie, paying 15 dollars a day for supplies. What is the total profit in dollars? |
| pass | How many dollars of profit does a lemonade stand make in 2 days if it sells 80 cups daily at 1.25 dollars per cup and 25 cookies daily at 2 dollars per cookie, with daily supplies of 40 dollars? |
| pass | A lemonade stand is open for 10 days. Each day it sells 35 cups of lemonade at 1.75 dollars per cup and 16 cookies at 2.25 dollars per cookie, and it spends 22 dollars on supplies. How much profit, in dollars, does the stand make over the whole period? |
| pass | Each day for 8 days, a stand sells 40 cups of lemonade for 1.5 dollars apiece and 18 cookies for 2 dollars apiece, and buys 28 dollars of supplies. Find its total profit in dollars. |
| pass | A lemonade stand is open for 5 days. Each day it sells 45 cups of lemonade at 1.5 dollars per cup and 20 cookies at 2.5 dollars per cookie, and it spends 30 dollars on supplies. How many cups of lemonade does it sell over the whole period? |
| pass | A lemonade stand is open for 6 days. Each day it sells 50 cups of lemonade at 2 dollars per cup and 10 cookies at 3 dollars per cookie, and it spends 20 dollars on supplies and 5 dollars on ice. How much profit, in dollars, does the stand make over the whole period? |
| miss | A rectangle is 12 metres long and 7 metres wide. What is its area in square metres? |
| miss | Tom reads 25 pages a day. How many days does he need to finish a 300-page book? |
| miss | A car uses 6 litres of fuel per 100 kilometres. How many litres does it use for 350 kilometres? |
| miss | A garden has 4 rows with 9 tulips in each row. How many tulips are in the garden? |

The two near-miss-like `pass` rows (a changed unknown, an extra quantity) are labelled `pass`
because IS1 should select the entry for them; the later gates are what refuse such questions.

### 10b1 acceptance criteria (now)
- [ ] **B2** `demo/showcase/` holds the files above, byte-exact; `variants.tsv` and `dev.tsv`
  are tab-separated UTF-8 with a header row; every question file is at most 32 KiB (the
  builder's `max_query_bytes`), has no trailing newline and no CR. A script test checks the
  seed against D68 d's rules that can be checked without a build: every numeral of
  `query.txt` (`[0-9]+(\.[0-9]+)?`) is in shortest form (no leading zero except `0.x`, no
  trailing fractional zero, no separator), no numeral repeats, variant 01 is byte-equal
  to `query.txt`, `variants.tsv` has exactly `SERVE_COUNT` rows with unique ids, and no
  `dev.tsv` question equals a variant.
- [ ] **B3** `scripts/showcase [--replay DIR | --live] [--out RUN_DIR] [--arc PATH]`
  runs, in order: `arc solve` (B8; the seed, writing `RUN_DIR/transcript.txt`), `arc build`
  (the query and golden from the run's input snapshot, that transcript, `--source-model`, a
  new store under `RUN_DIR/store`, `--trace info`), `arc show --store RUN_DIR/store`, the
  calibration step (below), then `arc serve` once per row of `variants.tsv` (`--question`,
  `--store`, `--calibration`, and `--trace info` once 10b2 adds it), and finally the report
  (B4). Arguments are per subcommand: `--replay`/`--embedder` go to `solve`, `build`,
  `calibrate` and `serve` only; `arc show` takes `--store` alone in both modes (D69 a).
  Until 10b2 lands, 10b1's replay runs use a test transcript in place of `arc solve` (the
  script's `--transcript FILE` option, replay only).
  - **Input snapshot.** At the start the script copies `demo/showcase/` into
    `RUN_DIR/inputs/` and every step and the report read the snapshot, so a later edit of a
    variant never changes what a recorded run appears to have asked (Codex M10).
  - **Replay is the default.** `--replay DIR` defaults to `crates/arc-cli/tests/fixtures/mvp`
    (10c); a missing directory is an error naming it, exit 2. Each step replays from its
    own namespace of it (`DIR/solve`, `DIR/build`, `DIR/serve-NN`; embeddings
    `DIR/<step>/embeddings`), as live mode recorded them (below), with the `recorded`
    embedder (the default with `--replay`, D63). The
    calibration step in replay mode copies `DIR/calibration.json` (10c commits it).
  - **Live only through the 10c command.** Until 10b2 lands, `--live` is always refused
    (the script checks `arc calibrate --help` exits 0; without a calibration step a live run
    could not serve). Live mode uses the user's own store key and writes the user's serve log
    (raw part off: no `--log-raw-question`), as any `arc serve` does. `--live` is refused (exit 2, nothing run) unless
    `ARC_SHOWCASE_LIVE=1`, `ARC_LIVE=1` and `ANTHROPIC_API_KEY` are set, and `--out` names a
    directory that does not exist yet. The script never reads `.env` and never prints the
    environment. In live mode it sets the caps itself, per step: the build gets
    `ARC_BUDGET_USD=$ARC_SHOWCASE_BUILD_CAP` (default `8`), each serve
    `ARC_BUDGET_USD=0.5` and `--max-serve-cost 0.5` (08g G1), so the run's worst case is the
    C3 figure whatever `ARC_BUDGET_USD` the caller exported; a cap given above the C3 figure's
    build cap is refused. Before anything runs, live mode also refuses (exit 2) when
    `ANTHROPIC_BASE_URL`, any `ARC_MODEL_*`, `ARC_EFFORT_*` or `ARC_MAX_TOKENS_*`, or
    `ARC_RECORD`/`ARC_FIXTURES_DIR` is set in the caller's environment: the key must only go to
    the production endpoint, and the C3 figure assumes the default roles (Codex B1; the Q6
    procedure masks the same). It refuses unless `variants.tsv` has exactly `SERVE_COUNT`
    (`caps.env`, 7) rows with unique ids, so the serves' aggregate cap is the approved one
    (Codex B3). Each step records into its own fresh namespace, `RUN_DIR/fixtures/<step>/`
    (`ARC_RECORD=1`, `ARC_FIXTURES_DIR` there, and `--record-embeddings
    RUN_DIR/fixtures/<step>/embeddings`), never a directory another step wrote: the seed
    serve's round-0 T request equals the build's Stage 2 request (D67 d), and a shared
    directory would let one overwrite the other (Codex B9); calibration embeds afresh with
    Gemma and never reads the build's vectors (Codex B10). **Stop rule:** in live mode the
    first paid step (`solve`, `build`, a serve) that exits non-zero ends the run, so a guard
    stop (flagged settlement, budget refusal) in one process is never followed by another
    paid process (Codex B2); `--serves-only` resumes after the user has looked. The serves record only under B7 (Q1 option a); without B7 the script
    sets no recording variable on a serve (E1 would refuse every live serve that had one).
  - **Home.** Replay mode runs every `arc` call with `HOME=RUN_DIR/home` (and
    `XDG_STATE_HOME`, `XDG_DATA_HOME` under it), so the store key and serve log are private
    to the run and the user's state is untouched; `RUSTUP_HOME` and `CARGO_HOME` are first
    resolved from the original environment (default `$HOME/.rustup`, `$HOME/.cargo`) and
    exported, so the replay build still finds the pinned toolchain and the locked crates.
    Live mode keeps the caller's `HOME`: the
    budget ledger (D18) and its monthly cap live there and must count the run.
  - **Modes and preflight (live).** `RUN_DIR` and every directory under it are created
    `0700` (`umask 077` for the whole script), `calibration.json` `0600`, so 08g's live
    calibration trust checks (G1: owner, no group/world write on the file or its parent, no
    symlink) pass. Before the paid build, a free preflight checks everything a later step
    needs and refuses (exit 1, nothing sent) on the first failure: the `arc` binary runs
    (`arc --help`), the Gemma weights load (`arc calibrate` dry form is 10b2's; until then the
    weight files exist), the container runtime and image are present, every input file is
    readable, `RUN_DIR`'s parent is the user's and not group or world writable.
    **`--serves-only RUN_DIR`** (live or replay) re-runs calibration and the serves on an
    existing run's store, appending steps to its record, so a serve-side failure after a
    paid build never needs a second paid build; it refuses a `RUN_DIR` with no saved store.
  - **Steps don't stop the run** except: a build that exits non-zero ends the run after
    writing its record (nothing to show or serve), and a refused calibration (no separating
    threshold, 10b2) ends it before any serve, so no paid serve runs on a bad threshold.
  - **Summary.** After the serves it prints one line per variant: `variant 01 same: expected
    hit, got hit, answer 437.5`, and `mismatch` where the outcome (08g G2's first line: `hit`,
    or `fallback` with its reason code) or the answer differs from `variants.tsv`. The answer
    is read from G2's `answer` line in both forms (a hit's output name and value, a
    fallback's `answer <X>` or `answer none`) and compared as a decimal number when both
    sides parse as one (`680` equals `680.0`), else byte for byte. The path (fast accept or
    equivalence call) is not on G2's stdout; once 10b2 lands, the summary adds it from the
    trace (an `equivalence` span present or absent, B1), and `variants.tsv`'s `path` column
    (`fast`, `equivalence`, `-`) is compared then; 10b1 compares outcome and answer only. Exit 0 when every step ran (mismatches included:
    they are findings, not script failures), 1 when a step could not run or the build failed,
    2 usage.
- [ ] **B3r** **Run record (D69 b's format).** `RUN_DIR/run.json` and one directory per step,
  `RUN_DIR/steps/NN-<name>/` (`NN` from 01 in run order; `<name>` `build`, `show`,
  `calibrate`, `serve-<variant id>`) holding `argv` (one argument per line; the arguments are
  repository paths and fixed flags, never secrets), `stdout`, `stderr`, `status` (the exit
  code, or `signal N`) and `ms`. `run.json`: `{"format": "arc-showcase-run", "version": 1,
  "mode": "replay"|"live", "head": "<git sha>", "dirty": bool, "replay": "<dir>"|null,
  "steps": ["01-solve", ...]}`, at most 64 KiB and 16 steps (the report refuses more).
  Streams are stored as `arc` wrote them (already escaped by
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
  record is ever placed in an attribute, a tag name, CSS or a URL. Before escaping, the
  absolute `RUN_DIR` prefix becomes `<run>`, the repository root `<repo>` and `$HOME` `~`, so
  the published page carries no local paths (the run record keeps them; it is not
  published). Each stream is cut so that its HTML-escaped form is at most 1 MiB, with a
  visible "cut: N more bytes" line, so the page is at most 20 streams (stdout and stderr of
  10 steps) × 1 MiB plus `demo/showcase/` (a few KiB, escaped) plus fixed markup.
- [ ] **B4r** The report reads only `RUN_DIR/run.json`, `RUN_DIR/inputs/` and the step
  directories `run.json` lists whose names match `^[0-9]{2}-(solve|build|show|calibrate|serve-[0-9]{2})$`,
  each file opened without following a symlink and required to be a
  regular file; `RUN_DIR` must be owned by the user and not group or world writable. Anything
  else is refused (exit 1) before any output is written, so a redirected stream can never copy
  another file into the page (Codex B6).
- [ ] **B4i** The report generator is a Python 3 standard-library script
  (`scripts/lib/showcase_report.py`, run as `python3 -I`), with no third-party package and no
  network; `scripts/showcase` checks `python3` exists before the first step (exit 2 if not).
- [ ] **B3t** `scripts/tests/showcase.test.sh` (runs in `gate test`, no Rust build: it puts a
  stub `arc` on `--arc PATH` that records its argv and prints canned output; it records only
  a fixed list of environment values (`ARC_BUDGET_USD`, `ARC_RECORD`, `ARC_FIXTURES_DIR`,
  `HOME`, `RUSTUP_HOME`, `CARGO_HOME`) and only whether `ANTHROPIC_API_KEY` is set, never its
  value; the test runs under `env -i` with synthetic values, and a sentinel in an unrelated
  variable is checked absent from every test artifact (Codex B5)):
  step order and arguments; replay default and the missing-directory error; `--live` refused
  without each of the three variables and with an existing `--out` (nothing run, the stub
  never called); live mode passes the per-step caps and recording variables and keeps `HOME`,
  replay mode sets the private `HOME` and keeps the toolchain homes; each refused live
  environment variable and an eighth variant refuse before the stub runs; a failing paid step
  stops a live run; `arc show` gets no `--replay`; a failed build stops the run after its record; the
  summary's `mismatch` lines; the run record's files; and the report: a stub output holding
  `<script>`, `"><img src=x onerror=…>`, `&amp;`, a NUL, invalid UTF-8 and a 5 MiB stream comes
  out escaped, cut and with no `<script`, `<img` or `src=` outside the fixed markup (checked
  by parsing the page with `html.parser` and listing every tag and attribute: only the
  generator's own fixed set appears); an all-`&` stream stays within B4's escaped bound; a
  symlinked stream and an unlisted step directory are refused; editing `demo/showcase/` after
  a run does not change its report.
- [ ] **B3q** **Switches for the open questions** (lead, 2026-11-27; Q1–Q3 are still with the
  user, so 10b1 hard-codes no answer). `caps.env` holds, after the four caps, three switches
  that `scripts/showcase` reads and validates like the caps (an unknown value is exit 2,
  nothing run), and B3t covers each value:
  - `SOLVE_STEP=solve|transcript` (Q3). `solve`: `arc solve` is the first step, in both modes
    (replay from `DIR/solve`), and `--transcript FILE` stays a replay-only override (B3).
    `transcript`: no `arc solve` step in either mode; `--transcript FILE` is required, also in
    live mode, and the printed hard bound drops `SOLVE_CAP_USD`. Default `solve`.
  - `JUDGE_COMMITTEE=1|2` (Q2). The build gets `--judge-committee N` when N is 2 and no such
    flag when it is 1 (today's CLI default, so the argv is the current one). Default `2`.
  - `SERVE_RECORD=fixtures|off|skip` (Q1 a/b/c), live mode only (replay never records).
    `fixtures` (a): each serve gets B7's `--record-fixtures` with `ARC_RECORD=1`,
    `ARC_FIXTURES_DIR` and `--record-embeddings` in its own namespace, and the live preflight
    refuses (exit 1, nothing sent) unless `arc serve --help` lists `--record-fixtures`. `off`
    (b): serves run live with no recording variable or flag. `skip` (c): no live serve runs
    (calibration still does; the summary says the serves were skipped), and the printed hard
    bound drops `SERVE_COUNT × SERVE_CAP_USD`. Default `fixtures`.
  **Answered (user, 2026-11-27):** Q1 (a), the opt-in serve recording flag (B7, 10b2); Q2
  `--judge-committee 2` for the showcase build only (CLI default stays 1); Q3 S solves the seed
  live. The defaults above are these answers; the switches stay so a later change needs no
  script edit. The hard worst case of $12.00 is approved by the user; the run still waits for
  10b1 and 10b2 to merge, and the manager tells the user before it starts.
  Live mode prints the hard bound for the switches in force before the first paid step.
  10b1 wires B3' flags (`--trace info` on serves, `--print-tests` and the committee on the
  build, `arc solve`, `arc calibrate` live) into the argv now, tested against the stub; 10b2
  re-checks them against the real CLI (its "Re-check when 08g merges" list) and adds only the
  path comparison. The `answer` line parsed by the summary is 08g's at `fa1eb4a`
  (`answer <output> = <json>` on a hit, `answer <X>` / `answer none` on a fallback).

### 10b2 acceptance criteria (after 08g #227 merges)
Built on 08g's `arc serve` (08 spec, "08g spec" block, G1 and G2): flags, the order, and the
stdout lines `outcome …`, `entry`, `scores`, `values`, `answer`, `coverage`, `result`,
`narration`, `cost`, `text`. **Re-check when 08g merges:** the flag names (`--question`,
`--store`, `--calibration`, `--replay`, `--embedder`, `--max-serve-cost`), the first-line
format and `answer` line that B3's summary parses, the `cost` line, and that `serve.rs` still
prints no trace (08g's `finish`: "the serve's trace is never printed"); update B3 and its test if any changed.
- [ ] **B1** `arc serve --trace LEVEL` (and `ARC_TRACE`, the flag wins; D66's subscriber and
  level parsing, shared with `arc build`'s `trace.rs`, not copied) prints to stderr, at
  `info`, one span per serve step with its outcome and `ms`: `serve` (whole), `match` (IS1:
  `keys`, `entries`, the decision code; the scores stay on G2's `scores` line, since D66
  allows no measured values other than counts and durations in fields), `extract`
  (IS2: outcome code), `check` (D3/D4/D6: outcome code, `coverage`, `fast_accept`),
  `dispatch` (IS3: outcome code, `fault` class), `equivalence` (E4: `same`/`different`/
  `uncertain`, or absent when the fast accept skipped it), `source` (E5: outcome code); the
  model calls' existing `complete` spans (D66) nest inside. A step that did not run has no
  span. Fields follow D66's rule (ids, counts, durations, booleans, fixed names; never the
  question, values, answer, narration or replies); the content the user wants to see stays in
  G2's stdout lines. Spans live in `arc-serve`'s flow (`flow.rs`); no field is added to `Trace`
  or the log record.
- [ ] **B5** `arc build --print-tests` prints, after the build's existing output and only on a
  saved cache, each accepted function's Phase 5 test cases: per function in registration
  order, `function K: <id>`, then per case `  test I input: <compact JSON>` and `  test I
  output: <compact JSON>` (the outputs J accepted), each value escaped with D46 g's rule
  (`escape_untrusted`, as `arc show` does) and cut at 1 KiB escaped, at most 32 cases per
  function then a count line. Each case is first scanned as D68 b scans built text
  (`arc_llm::has_secret_marker` or any configured client's `may_contain_secret`, on the
  whole serialised case before it is cut or escaped); a flagged case prints `  test I:
  withheld (secret marker)` and nothing of its values, since these cases never reach the
  manifest and its save-time scan, but do reach the run record, committed fixtures and the
  published report. Channel: labelled stdout lines behind the flag (not a D66
  amendment: tracing fields stay content-free). `arc-build` exposes the cases on
  `BuildOutcome` (read-only; no manifest change, so v3 stays and `arc show` still shows only
  the entry-level tuples).
- [ ] **B6** `arc calibrate --store DIR --dev FILE --out FILE [--replay DIR] [--embedder
  gemma|recorded] [--embedding-dim N] [--record-embeddings DIR]`: reads the store with
  `CacheStore::inspect` (D69 a; no component read), refuses a store with more than one entry
  point (per-entry thresholds are M6), embeds the entry's keys and each dev question with the
  configured embedder exactly as `arc serve` does, and scores each question as IS1 does
  (`score_keys`): a test shows the score equals the `best` on `arc serve`'s `scores` line (G2) for the
  same question on the same recorded vectors. Rule: `min_score` = the midpoint of the lowest
  `pass` score and the highest `miss` score; `min_margin` = 0 (one entry: IS1's margin is not
  applicable, E3 a). Before writing, the threshold is checked with IS1's own decision rule
  (`meets_threshold`, its tolerance included) against every dev question: every `pass` must
  meet it and no `miss` may; otherwise, and when the lowest `pass` score is not above the
  highest `miss` score, it is refused (exit 1, no file), naming the two labels' counts and
  both scores, never a question (Codex M4). Also refused before embedding: a store with no
  entry point or more than one, and a store whose recorded embedder identity (profile and
  dimension, D67 b) differs from the configured embedder's, since serve would refuse that
  pair (Codex M5). It
  prints every question's label and score (the question escaped) and writes the strict D67 c
  calibration JSON (`format`, `version` 1, the embedder `profile`, `min_score`,
  `min_margin`), which `Calibration::parse` accepts. Free: no client is built, nothing is
  sent. `--out` must not exist (created new, `0600`, so a live serve's calibration trust
  check passes; an existing file is refused, never overwritten). `--dev` is read as D53 a
  reads inputs: UTF-8, at most 64 KiB, a header `label<TAB>question`, then 1–64 rows, each
  label `pass` or `miss` with at least one of each, each question non-blank, at most
  `max_query_bytes`, with no tab or CR; an error names the line number, never the text.
  With `--record-embeddings DIR` every vector it embeds is recorded (D63's format): the entry's keys and the dev questions. The serve questions'
  vectors are recorded by each live serve itself (B7's `--record-embeddings`), since the dev
  set shares no question with the variants.
- [ ] **B7 (only if the manager picks Q1 option a)** `arc serve --record-fixtures` lets a
  live serve record its model calls (`ARC_RECORD=1` with `ARC_FIXTURES_DIR`) and every vector
  it embeds (the question and any description a root's `load`/`do` embeds for a new value,
  Codex M3), amending D67 d E1: without the flag E1's refusal is unchanged; with it, the flag is
  printed on stderr as a warning that raw questions are written to the fixture directory, and
  the serve log's raw part stays governed by `--log-raw-question` alone. Files: `arc-serve`'s
  `open` check and `arc-cli` `serve.rs`/`args.rs`; D67 d's row records the amendment. If Q1 is
  (b) or (c), B7 is dropped and C2 takes its (b)/(c) form.
- [ ] **B8** `arc solve --question FILE --out FILE [--replay DIR] [--max-cost USD]`: one S
  call, the same request and checks as serve's S fallback (D67 d E5: S's role config, the
  production system prompt, the question as the only user turn, `end_turn` required,
  visible text at most 64 KiB, the answer line rule), under a per-call cap (default and maximum
  $0.50: a rule of B8's own, tighter than E6's $200 maximum, parsed as `--max-serve-cost`
  is) and the guard; `--out` created new (`0600`), holding S's visible text;
  stdout one `answer <X>` or `answer none` line, escaped. Live needs `ARC_LIVE=1`, the key and
  `ARC_BUDGET_USD` as `arc build`; replay is free. It is the only new paid path and goes
  through the guard like every other (CLAUDE.md, Budget).
- [ ] **B9** `arc build --judge-committee N` (1 or 2, default 1 so existing fixtures replay)
  sets `judge_committee_size` (D38); the showcase passes 2, the M5 spec decision ("two J
  members per check, both must pass"; Codex M8).
- [ ] **B3'** `scripts/showcase` adds `--trace info` to serves, `--print-tests` and
  `--judge-committee 2` to the build, `arc solve` as the first step, and runs `arc calibrate`
  (live: `--embedder gemma --record-embeddings RUN_DIR/fixtures/calibrate/embeddings`) between
  `show` and the first serve, writing `RUN_DIR/calibration.json`; once 10b2's trace exists, the
  summary compares the `path` column (Codex M11).

### 10b2 detail (lead, 2026-11-27)
Written on 08g's branch at `d7fe3ef` (the user chose to start 10b2 stacked on #227; 10b2's PR
merges after #227). Q1 = (a), Q2 and Q3 confirmed (B3q, user 2026-11-27), so B7, B8 and B9 are
in. Hardening freeze (user, 2026-11-27): pure-hardening review findings become Follow-ups.

**Re-check against 08g (`d7fe3ef`).** Flags as cited (`--question`, `--store`,
`--calibration`, `--replay`, `--embedder`, `--embedding-dim`, `--max-serve-cost`,
`--log-raw-question`); serve has no `--record-embeddings` yet (B7 adds it). G2's first line is
`outcome hit` or `outcome fallback reason=<code>` (the `outcome` word is part of it, as B3q's
`fa1eb4a` note and 10b1's summary already read it); `answer <output> = <json>` on a hit,
`answer <X>` / `answer none` on a fallback; `cost total=$X target=$Y` plus ` source=$Z` when S
ran. `serve.rs`'s `finish` still prints no trace. 10b1's argv (`arc solve --question --out
[--replay DIR | --max-cost USD]`, `arc build … --trace info --print-tests [--judge-committee
2]`, `arc calibrate --store --dev --out --embedder gemma --record-embeddings DIR`, `arc serve …
--trace info [--max-serve-cost USD --record-fixtures --record-embeddings DIR]` with
`ARC_RECORD=1 ARC_FIXTURES_DIR=…`) is the interface 10b2 implements; a difference is a 10b2 bug,
not a script change. D66's trace filter lists six crates; `arc_serve` is added (B1).

**Assignments.** Two implementer assignments, each its own `ready` marker (tokens `r1`, `r2`;
fix rounds `r3`, …): **(1)** B1, B5, B9 (about 220 lines: `arc-serve` flow spans, `trace.rs`,
`build.rs`, `args.rs`, `BuildOutcome`); **(2)** B6, B8, B7 and B3's path comparison (about 260
lines: `calibrate.rs`, `solve.rs`, `serve.rs`, `args.rs`, `arc-serve`'s `open` check). Round-1
review runs on assignment (2)'s head. B7's demo-question set and the path comparison need
10b1's `demo/showcase/` and `scripts/showcase` on `main` (#236): assignment (2) ships B6
and B8 first; B7 and the path comparison follow in a later push once #236 is on `main` and
merged into this branch, keeping 10b1's behaviour and tests intact (manager, 2026-11-27).

**Clarifications** (behaviour; the criteria above stand):
- **B1.** The serve's runtime threads (workers and blocking tasks: IS1's scoring, a dispatch)
  carry the invocation's subscriber as `arc build`'s do (D66: scoped, never process-global).
  Span fields, beside `ms`: `serve` (`outcome` `hit`/`fallback`/`error`); `match` (`keys`,
  `entries`, `outcome` = the selection: `selected` or the `Reason` code); `extract` (IS2's one
  call, `outcome`); `check` (`outcome`, `coverage` `witnessed`/`extrapolated`
  when it passed, `fast_accept`); `dispatch` (`outcome`, `fault` = the fault class or
  `none`); `equivalence` (`verdict`); `source` (`outcome`). Every value is a fixed name, a
  count, a boolean or a duration (D66's rule). `--trace` on serve is parsed as on build (same
  messages; bad flag exit 2, bad `ARC_TRACE` exit 1 naming only the variable).
- **B5.** The secret scan runs in `arc-cli` before printing, with the build's client
  (`may_contain_secret`) and `has_secret_marker`; a test shows a withheld case. The 1 KiB cut
  ends on a character boundary of the escaped text with `CUT_MARKER`, as G2's `escaped_cut`.
  A function's cases are what Phase 5 judged for the accepted candidate: the input
  (the root's Phase 3 values, a helper's `test_inputs`) and the run's outputs J accepted (today
  one case per function; the 32-case cap and count line stay for a future loop). Registration
  order is the saved registry's. Exit status unchanged (also printed on a saved cache whose
  verdict is `stop`, exit 3). A build that saved nothing prints no test line.
- **B6.** IS1's scoring of an inspected store: `score_keys` needs loaded `EntryRecord`s, which
  `inspect` does not give (and `arc-cli` cannot build), so `arc-serve` gains a small read-only
  entry that scores a question against an inspected entry's keys with the same code
  `score_keys` runs (shared, not copied; tested equal to `score_keys` on the same vectors).
  Exit 0 written, 1 refused (one `arc calibrate: …` line, no file left behind), 2 usage.
  `--replay DIR` only selects the recorded embedder's directory (`DIR/embeddings`); no client
  exists in either mode. The keys embedded are the entry's keys as `CacheStore::load` embeds
  them; the parity test compares with `arc serve --replay` on 08g's `tests/fixtures/serve`.
  The printed score is the `f32` value as `arc serve`'s `scores` line prints it.
- **B7.** `--record-fixtures` (at most once) is refused with `--replay` (usage, exit 2). The
  question's bytes must equal one of the committed `demo/showcase/variants/*.txt` files; the
  set is compiled into the binary (no run-time path, file or environment variable widens it),
  and a test checks it equals that directory's files. Any other question is refused (exit 1,
  nothing sent, the message names the rule, never the question). With the flag, `open`
  accepts `ARC_RECORD` on a paid client (an explicit `ServeEnv` setting; without it D67 d E1
  is unchanged), and stderr says once that raw questions are written to the fixture
  directory. `arc serve --record-embeddings DIR` (gemma only, as `build`, D63 f) is accepted
  only with `--record-fixtures` (usage error otherwise) and records every vector the serve
  embeds. `arc solve` records like `arc build` (its question is the seed; no E1 applies to it).
- **B8.** `--question FILE` is read as serve reads it (`input.rs`'s bounded regular-file read,
  at most `max_query_bytes`, non-blank). `--replay DIR` and `--max-cost` are independent: replay
  is free and ignores the cap's money (10b1 passes `--max-cost` live only).
  Exit 0 when S replied within the checks and `--out` was written (`answer none`
  included: the script compares with `golden.txt`), 1 on any refusal or error (nothing
  written), 2 usage; `--max-cost` above $0.50 is a usage error. Reuses serve's S request and
  checks (`ServeBudget`'s S path), not a copy.
- **D66/D69.** D66's trace filter becomes seven crates (`arc_serve` added); D69 (b) records it,
  the serve spans, `--print-tests`, `--judge-committee` (CLI-built stores may now come from a
  committee of 2; D69 a's `BuilderConfig::default()` re-check is unaffected, since the committee
  size is no load check), `arc calibrate`, `arc solve`, and B7's D67 d E1 amendment, noted in
  D67 d too. A test shows a span opened inside a blocking task (IS1's scoring) reaches the
  invocation's subscriber.
- **Recording scope.** Q1 (a) limits recording on `arc serve` only, where E1 applies. `arc solve`
  records like `arc build` (developer commands whose inputs are the user's own files) and
  `arc calibrate` sends nothing (local embedder); neither is a serve, so E1's retention concern
  does not reach them.
- **B3' path.** The summary reads each serve's `--trace info` stderr: an `equivalence` span
  present is `equivalence`, a hit without one `fast`, a fallback with no `equivalence` span
  `-`; `scripts/tests/showcase.test.sh` covers the three with stub traces. D66 promises no trace
  format, so the script matches only the span name in a close line, and an `arc-cli` test pins
  that token in a real `arc serve --replay --trace info` stderr (fast accept and equivalence).

**Tests** (in addition to "Tests to add first"): `serve_record_fixtures_*` (refused with
`--replay`, refused for a non-demo question with nothing sent, accepted for each committed
variant against a fake paid client: `open` passes with `ARC_RECORD=1`, the warning printed;
without the flag `ARC_RECORD=1` still refused), `serve_record_embeddings_needs_flag`,
`solve_*` (replayed reply written `0600`, `answer` line escaped, existing `--out` refused,
`--max-cost 0.51` exit 2, a reply over 64 KiB or without `end_turn` refused with no file),
`build_judge_committee` (1 and 2 accepted, 0, 3 and twice exit 2; 2 reaches
`judge_committee_size`).

### Bounds
- Run record: per step, the streams `arc` bounds itself (G2's caps for serve; `arc show`'s
  linear bound, D69 a; the build's summary and trace); the script adds nothing unbounded.
- Report: 1 MiB of escaped HTML per stream, 20 streams (B4).
- `arc build --print-tests`: at most `max_functions` (32) functions × 32 cases × 2 lines
  of at most 1 KiB escaped plus labels, about 2.2 MiB.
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
  assignment (never an argument), `ANTHROPIC_BASE_URL` and the role overrides unset (the
  script refuses them anyway, B3), `ARC_LIVE=1 ARC_SHOWCASE_LIVE=1`, and `scripts/showcase
  --live --out <new dir>`. Run with no agent sessions active (the key sits in the process
  environment, as for live-lite). **Neither the lead nor any subagent runs it** (D64 covers
  `scripts/live-lite` only).
- [ ] **C2** The recording (LLM fixtures, embeddings, `calibration.json`, the run record) is
  committed under `crates/arc-cli/tests/fixtures/mvp/`, and `e2e_mvp` (in `gate full`'s
  replayed e2e) replays it with `scripts/showcase --replay` semantics: the build succeeds with
  a summary of **≥ 3 functions**; `arc show`'s output equals the recorded one byte for byte
  (the store is rebuilt and signed with the test's own key; the `cache store` path line and
  the `component digest (recorded, not read)` lines may differ, since a host compile of the
  same source is not guaranteed byte-reproducible; every other line is equal); `arc calibrate` on the recorded vectors writes a file equal to the committed one;
  each variant's first line and answer equal the recording (Q1 option a). Under option (b)
  or (c), the serves replay scripted T and S replies as 08g's G4 does, the assertions cover
  the gates' outcomes on those scripts, and the live verdicts exist only in C4's report.
  `e2e_mvp` asserts the MVP pass as PLAN defines it, not whatever was recorded: the hits
  (01-04) are hits with the table's answers, the near misses (05, 06) and the unrelated
  question (07) fall back. A recording that breaks it (variant 06 a false hit with 437.5, a
  wrong answer, 02 refused as `unchecked-condition`) is not committed as passing: 10c
  reports it to the manager with the run's report and options (another seed, a prompt or
  threshold change, accepting a documented exception), each needing the user's go for a new
  paid run (Codex B11).
- [ ] **C3** The caps live in one file, `demo/showcase/caps.env` (`BUILD_CAP_USD=8`,
  `SERVE_CAP_USD=0.5`, `SOLVE_CAP_USD=0.5`, `SERVE_COUNT=7`), read by `scripts/showcase` (B3t checks the values it passes come from
  it) and by a test (`mvp_worst_case`) that prices representative requests with the code's own
  `Pricing::max_cost` (a 6 KiB and a 64 KiB structured Opus request, a 1 KiB S request, a 3 KiB
  T request) and the uncapped call-cap sum from `PipelineCaps::default()`, prints the table
  below, and fails if the per-call maxima differ from the table or if the build cap exceeds
  D43's `max_build_cost` or the serve cap exceeds E6's default; the printed hard bound is
  `SOLVE_CAP_USD + BUILD_CAP_USD + SERVE_COUNT × SERVE_CAP_USD`. `ARC_SHOWCASE_BUILD_CAP` (an override, default from
  `caps.env`) must match `^[0-9]+(\.[0-9]{1,6})?$`, be above 0 and at most `BUILD_CAP_USD`,
  else exit 2.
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
- S's solve (B8): one S call under a $0.50 cap; its arithmetic maximum is the S row, $0.361;
- each serve: E6's per-serve cap `--max-serve-cost 0.5` (with the run cap equal, E1), covering
  T's two calls and S, so **≤ $0.50** per serve; the arithmetic worst case is lower:
  2 × $0.0135 + $0.361 = $0.388 (a near miss that reaches S after both T calls).

**Hard worst case: $0.50 + $8.00 + 7 × $0.50 = $12.00**, from the caps alone (the request
sizes above are examples, not bounds, so the approval figure uses no per-call arithmetic; with
requests of those sizes the serves would reach about 7 × $0.388 = $2.72). **Exception, outside
the figure:** a reply the API bills with a modifier the request never asks for (fast mode, an
unknown service tier) is priced at its usage times the reported modifiers (their product, e.g.
1.1 × 2.0; an unknown value at `fallback_multiplier`, at least 2) and flagged; the guard stops
that process after the one call and the script's stop rule ends the run (B3), so the overshoot
is that one call's excess over its reservation. It needs the API to apply a mode we never
request, as in the Q6 spike.

**Expected:** about **$1.10** (likely $0.50–3.00). Build: Phases 1–4 about $0.08 (Q6 recorded
$0.06 for four B phases on a simpler question); Phase 5 about $0.09 per try (a candidate of 2–3
k output tokens and a J verdict) × 4–5 functions × 1.5–2 tries ≈ $0.55–0.90; root validation
about $0.02. Serves: T calls about $0.0002 each; S for the three fallbacks (05, 06, 07) about
$0.02–0.05 each; S's solve about $0.02; the second judge (B9) about $0.05–0.10. **Caps to
set** (`caps.env`, the script sets them per step): `ARC_BUDGET_USD=8` for the build, $0.50 for
S's solve and for each serve; the user's approval is for **$12.00**.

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
- **Q2 (confirm).** The M5 spec decision is J committees of two; `arc build` uses committee 1.
  The spec now passes 2 for the showcase (B9, default unchanged so existing fixtures replay).
  Changing the CLI default instead re-records every build fixture.
- **Q3 (confirm).** S solves the seed live (B8, PLAN's MVP "S solves it"), adding $0.50 to
  the hard worst case; the lead-written transcript is kept only for the script's tests.

### 10c detail (lead, 2026-11-27)
**The recording.** The manager ran C1 on `main` at `a7054e5` (2026-11-27, the user's $12.00
approval): `scripts/showcase --live`, exit 0, $0.34 for the build (4 functions, each accepted on
its first try, root validation on attempt 1); all 7 serves gave the expected outcome, reason and
path. `run.json` says `dirty: true` (the cause is not recorded; the replay below reproduces
every recorded output from a clean `a7054e5`, so the recording matches the code at that head).
The summary flagged one mismatch: variant 07, S answered `90 km/h` against `90`. Under B3's
rule (decimal compare when both sides parse, else byte for byte) that is a mismatch; 10c keeps
the rule and proposes a Follow-up (a unit-suffix rule belongs to whoever next edits
`scripts/lib/showcase_report.py`, today M5/12 #251). The MVP pass asks only that 07 falls back
(PLAN), which it does.

**Already checked by the lead** (free, at `a7054e5`, a debug `arc` without `gemma`):
`scripts/showcase --arc target/debug/arc` with the default `--replay` on the committed fixtures
exits 0; the solve and all 7 serve stdouts equal the recording byte for byte; `arc show`'s stdout
equals it except the exempt lines (C2); `arc calibrate --replay <mvp>/calibrate` on the replayed
store writes a file byte-equal to the committed `calibration.json`. No fixture is missing, so
scope item "make replay work" needs no script change; 10c adds the test that keeps it working.

**C2a Fixtures (committed by the lead in the spec commit).** `crates/arc-cli/tests/fixtures/mvp/`:
`solve/`, `build/`, `calibrate/`, `serve-01/` … `serve-07/` exactly as the live run recorded them
(LLM fixtures and `embeddings/`), `calibration.json`, and `run/`: the run record's `run.json`,
`transcript.txt` and each step's `steps/NN-<name>/stdout` and `status`. Not committed: `argv`,
`stderr` and `ms` (local paths and timings; the replay produces its own) and the store (signed
with the manager's key; the test rebuilds it). The one absolute path in the committed stdouts
(the live `RUN_DIR`, in three lines: build `store:`, show `cache store:`, calibrate
`calibration:`) is rewritten to `<run>`; nothing else is edited. Before committing, every file
was scanned for key-shaped text (`sk-ant`, `sk-…`, `hf_…`, `AKIA…`, `ghp_`, `Authorization`,
`x-api-key`, `Bearer`, `api_key`, `ANTHROPIC_API_KEY`, `secret`, `password`, `token=`, private
key headers): no match; gitleaks scanned the commit. `.pre-commit-config.yaml` excludes
`crates/arc-cli/tests/fixtures/mvp/` from `trailing-whitespace`, since `arc show` and `arc serve`
print lines that end in spaces and C2 compares them byte for byte.

**C2b `e2e_mvp`** (`crates/arc-cli/tests/e2e_mvp.rs`, so it runs in `gate full`'s replayed e2e):
- [ ] Runs `scripts/showcase` itself in replay mode with **no `--replay` flag** (the default
  directory is these fixtures), `--arc` the test's own `arc` binary and `--out` a new directory
  in a private (0700) temp dir; the environment has no `ANTHROPIC_API_KEY`, `ANTHROPIC_BASE_URL`,
  `ARC_LIVE`, `ARC_SHOWCASE_LIVE`, `ARC_RECORD`, `ARC_FIXTURES_DIR`, `ARC_BUDGET_USD` or
  `ARC_SHOWCASE_BUILD_CAP`, and `HOME` is a private temp dir. The script exits 0 and its
  `run.json` lists the 11 steps in order. Nothing is sent: the replay client has no key.
- [ ] **Recording equality** (from that run's record against `fixtures/mvp/run/`): the build
  exits 0 and its `function:` lines equal the recorded ones (there are 4; the test also asserts
  **≥ 3**, the criterion); `arc show`'s stdout equals the recorded one line for line except the
  `cache store:` line and the `component digest (recorded, not read):` lines (C2); each serve's
  first line and `answer` line equal the recorded step's; `arc calibrate --store <run>/store
  --dev <run>/inputs/dev.tsv --out <new file> --replay fixtures/mvp/calibrate` exits 0 and writes
  a file byte-equal to `fixtures/mvp/calibration.json` (the script's replay mode only copies it).
- [ ] **The MVP pass, not the recording** (Codex B11): a table that is the test's own constant,
  not read from `variants.tsv` or the record, so a re-recording that breaks the pass fails even
  if its record is committed with it: 01 `outcome hit`, answer 437.5; 02 hit, 680; 03 hit,
  437.5; 04 hit, 181.5 (answers compared as decimals); 05 `outcome fallback
  reason=unexplained-number`; 06 `outcome fallback reason=not-equivalent`; 07 `outcome fallback
  reason=below-threshold`, where 05 may instead be `reason=value-not-in-question` (B2's table
  allows both; PLAN asks only that near misses fall back, but the reason shows which gate
  refused). The path from the test's own replay stderr (stderr is not committed) of each serve's
  `--trace info`: an
  `equivalence` span for 03, 04 and 06, none for 01, 02, 05 and 07 (B3''s token, the same rule
  as `showcase_report.py`'s `path_of`). Fallback answers are not part of the pass (S's text).
- [ ] The test fails when a serve fixture is removed or a recorded answer is changed (the tests
  reviewer checks this by mutation; no extra test file needed).

**C3 `mvp_worst_case`** (`crates/arc-cli/tests/mvp_worst_case.rs`, not an `e2e*` binary, so it
runs in every `gate test`): reads `demo/showcase/caps.env` with the script's key rule (known
keys only, no shell), prices the four representative requests with `Pricing::max_cost` on the
committed `config/prices.toml` and the default roles (`RoleConfig::default_for`), prints the
C3 table with each exact maximum in micro-USD, and fails unless:
- [ ] each per-call maximum rounds to the table's figure (Opus 6 KiB $0.442, Opus 64 KiB $0.965,
  S 1 KiB $0.361, T 3 KiB $0.0135; the exact arithmetic values are $0.442112, $0.9647616,
  $0.3610112, $0.0135168 when the counted prompt is exactly the stated bytes, plus 4,096 for a
  structured call); the requests are built so their counted size is the stated one;
- [ ] `BUILD_CAP_USD` ≤ D43's default `max_build_cost` (`arc-build`'s `BuilderConfig`
  default) and `SERVE_CAP_USD` ≤ E6's default per-serve cap (`arc-cli`'s
  `DEFAULT_MAX_SERVE_COST_USD` is crate-private, so read it from `arc serve --help`'s printed
  default or expose nothing new and parse that line); neither value is restated in the test, and `SOLVE_CAP_USD` ≤ `arc
  solve`'s maximum;
- [ ] the printed hard bound `SOLVE_CAP_USD + BUILD_CAP_USD + SERVE_COUNT × SERVE_CAP_USD` is
  $12.00 for the committed `caps.env`;
- [ ] the uncapped build sum from `PipelineCaps::default()` (C3's formula) is printed and is
  above the hard bound (the call caps do not bound the money; the cost caps do).

**C1 and C4 status.** C1 is done (the manager's run above). C4 is the manager's: the live run
wrote `report.html` in its `RUN_DIR` (68 KiB, B4's generator), which the manager publishes; 10c
adds no report code. `e2e_mvp` checks only that its replay run writes `report.html` (exit 0
covers it). Q1 is answered (a), so C2's (b)/(c) branch does not apply.

**D69 (c)** (one paragraph appended to the D69 row): the recording's layout and what is
committed (C2a, paths rewritten, no store, no argv/stderr); `e2e_mvp` drives `scripts/showcase`
and asserts the MVP pass from its own table (C2b); the summary's answer rule unchanged (the
`90 km/h` mismatch is a Follow-up); `mvp_worst_case` and the $12.00 bound from `caps.env`.

**Size:** about 250 test lines and no production code (`e2e_mvp.rs` ~170, `mvp_worst_case.rs`
~80), plus fixtures already committed: fits one implementer assignment well under the budget.
**Bounds:** the test reads each recorded stdout with a 1 MiB cap; the script run is the
showcase's own (~35 s on a debug build). **Platform:** macOS and Linux alike (the script needs
`bash`, `python3` and `perl`, which `gate test` already needs).

### Out of scope (10c)
- A second seed or the grown set (M6).
- Changing the summary's answer rule (Follow-up above), `scripts/showcase` itself (M5/12 #251
  edits it), or any production code.

## Alternatives considered
n/a (not a one-way door). 10a A2's two mechanisms are recorded above; the choice is the
manager's because the preferred one touches `store.rs`.

10b/10c (not one-way doors; recorded for the manager):
- **The transcript.** Chosen (after Codex spec review M7): S solves the seed with `arc solve`
  (B8), as PLAN's MVP target says, for at most $0.50 more. Rejected: a lead-written transcript
  (free and deterministic, but not S's solution, D20) and a library-only S call inside the
  script's test harness (hides a paid step).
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

**10b/10c** (PR #235): `reviewer-spec` on `docs/slices/M5/10-showcase.md` at
`3d00fef898724a4a34ccd6a504e76ac4b52e6d30`: 0 blockers, 5 major, 14 minor
(https://github.com/ofeksp/reasoning-cache/pull/235#issuecomment-7212373618); cost arithmetic
confirmed. All taken: Q1 gets a criterion (B7) and C2 a form per option (M1); run directory
modes, a free preflight and `--serves-only` (M2); the path compared only once 10b2's trace
exists, answers compared as decimals (M3, minor 2); no scores in span fields (M4); a secret scan
before `--print-tests` prints (M5); minors: the 08g citation, report bound on escaped bytes and
20 streams, `--out`/`--dev` rules, the print-tests bound, dev questions written out, variant 05
per day, non-whole seed prices and answer (seed now 5 days, 2.5 dollars per cookie, answer
437.5), in-sample calibration, digest lines exempt in C2, C3's caps in `caps.env` with a
validated override, local paths rewritten in the report, live gated until 10b2.
Codex `spec` at the same commit (report
`~/.cache/reasoning-cache/codex-review/spec-10-showcase-3d00fef89872-5e61c1af6047c9f9.md`): 11
blockers, 11 majors, 1 minor. Taken: endpoint and role overrides refused in live mode (B1); a
stop rule across processes and the exception restated outside the figure (B2); exactly
`SERVE_COUNT` variants (B3); print-tests secret scan (B4, as reviewer M5); the stub records no
environment beyond a fixed list (B5); report read rules (B6); per-subcommand arguments, `show`
without `--replay` (B7); toolchain homes kept under the private `HOME` (B8); one fixture
namespace per step (B9); calibration embeds afresh (B10); `e2e_mvp` asserts the MVP pass, not
the recording (B11); approval figure from caps only (M1); digest lines exempt (M2); serve
recording covers guest embeddings (M3); threshold checked with IS1's own rule (M4); empty store,
missing class and embedder mismatch refused (M5); an out-of-sample dev set (M6); S solves the
seed (`arc solve`, B8; M7); the two-judge committee via `--judge-committee 2` (B9; M8); report
bounds (M9); input snapshot (M10); path column (M11). Dismissed: minor 1 (Python as the
generator is an implementation note; `python3` is already a dev prerequisite of `scripts/`).
No second round (Slice cycle step 2). Hard worst case after review: **$12.00** (was $11.50:
S's solve added).

**10b2 detail** (PR #245): `reviewer-spec` on the 10b2 sections at
`179c675`: 0 blockers, 1 major, 8 minor
(https://github.com/ofeksp/reasoning-cache/pull/245#issuecomment-7215700759). All taken: an
`arc-serve` scoring entry for an inspected store (major: `score_keys` needs loaded entries);
minors: calibrate's recording covers keys and dev questions only, recording scope stated, no
`round` on `extract`, B8's $0.50 cap is its own rule and its input read, the trace-token test
for the path comparison, the D66/D69 amendments and a blocking-task span test, B5's scan site,
cut rule and withheld test, the table's files and size. No second round (Slice cycle step 2).

**10c detail** (PR #252): `reviewer-spec` on the 10c sections at `1637ff0`: 0 blockers, 1 major,
5 minor (https://github.com/ofeksp/reasoning-cache/pull/252#issuecomment-7223659709); C3
arithmetic and the fixtures' path rewrite confirmed. Taken: C4's owner stated (major); 05 may
fall back as `value-not-in-question`, the path read from the replay's own stderr, the caps'
sources named, the size row updated, C1/Q1 status (minors). Dismissed: the stale C1-C4 wording
is kept as the record of what was approved (the status note says what happened); `dirty: true`
is stated, its cause not recorded. No second round (Slice cycle step 2).

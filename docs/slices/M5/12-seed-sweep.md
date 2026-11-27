# Slice 12: seed sweep (M5)

**Branch:** `m5/12-seed-sweep` **Depends on:** 10b1 (#236, merged); 10b2 (#245) merged before any
edit of `scripts/showcase` or `scripts/lib/showcase_report.py` (manager, 2026-11-27). No Rust
change (manager's brief); if one turns out to be needed, the lead asks the manager first.
**Classification:** code (scripts and demo data only); paper semantics or money: money (the
sweep runs paid steps, sets their caps and stops on budget); sandbox, generated code, network,
secrets, money or `unsafe`: money and secrets (live mode handles the API key's environment)
**Reviewers:** tests, codex, security (live-mode refusals, cap and stop paths) (manager's brief)
**Size:** about 380-450 production lines: `--demo-dir` and the S-golden in `scripts/showcase`
(~90, the handoff's estimate was "well over ~60"), the sweep runner `scripts/seed-sweep` (~150),
the summary `scripts/lib/sweep_report.py` (~200). The seed set is data (about 15 × 11 small
files), not production lines, but costs the implementer context: two assignments (Sequencing).

**One-way door:** no (demo data and scripts; the run record keeps `arc-showcase-run` version 1
and only adds a field; the sweep record is new and read only by its own summary).

## Goal
The user approved up to $200 of live runs by 2026-11-30 to learn whether the core bet holds,
"more seeds" and "threshold calibration" first (user, 2026-11-27; `docs/handoffs/manager.md`,
standing live-run approval). This slice makes those runs possible and their results readable: a
set of 12-15 seeds in the showcase layout, `scripts/showcase --demo-dir`, and a sweep runner that
runs the showcase flow over many seeds under a budget and writes one summary of hit rates,
correctness against S, costs and score distributions. The manager runs every paid step.

## Paper reference
§2.2.1 (the build per seed), §2.2.2 IS1-IS4 (each serve; IS1's threshold is what the score
distributions calibrate, D8 leaves it unspecified), §3.4/§3.6 (cost per build and per serve, the
paper's Build× and Savings× framing). The sweep observes them; it changes none.

## Sequencing (two assignments, one PR)
- **r1 (now):** the seed set (B1) and the summary generator (B5) tested on synthesized sweep
  directories; edits neither `scripts/showcase` nor `scripts/lib/showcase_report.py` (10b2 #245
  edits both). B1h's `--check` half and B5c's path (`hit fast` / `hit equivalence`, 10b2's
  `path_of`) wait for r1a; r1's tests cover the rest. Ends with a hand-off report after its `gate test` pass and push, no `ready`
  marker (round-1 work continues in r1a).
- **r1a (after #245 merges; the lead says when):** `--demo-dir` and the S-golden in
  `scripts/showcase` (B2, B3), the runner (B4), the cost command (B6), the end-to-end script
  tests, Codex before `ready` (full diff), `mark-ready`. Review starts on r1a's marker.

## Acceptance criteria

### B1 The seed set (`demo/seeds/<name>/`)
- [ ] **B1a Count and layout.** 12 to 15 seed directories, each named `[a-z0-9-]+`, each in the
  showcase layout of `docs/slices/M5/10-showcase.md` B2: `query.txt`, `caps.env`, `variants.tsv`,
  `dev.tsv`, `variants/NN-<name>.txt` (question bytes exactly as `arc serve` reads them, no
  trailing newline; the `same` variant byte-equal to `query.txt`). **No `golden.txt`** and no
  answer written by hand anywhere in the seed (user's rule: S's answer is the correct one; B3).
  `.pre-commit-config.yaml`'s `end-of-file-fixer` excludes `demo/seeds/` as it does
  `demo/showcase/`.
- [ ] **B1b Shapes.** Across the set: multi-step arithmetic, percentages, unit conversion, dates
  and durations, simple combinatorics, rates or work, averages, and one small logic or string
  puzzle; at least 3 seeds whose solution has at least 3 named intermediate quantities, so a
  plan of 3 or more functions is the expected shape (as the showcase seed, 10 B2 "≥ 3
  functions"). Combinatorics means products and sums of counts (menus, outfits, codes from
  given counts), never "choose k of n"; the logic or string puzzle has at least two numerals,
  like every seed, so the `new numbers` and `both` rows are defined. The question files hold only the question (they are the bytes the cache sees);
  `demo/seeds/README.md` lists each seed (one row: name, shape, why ≥ 3 functions if claimed,
  what the `subject` variant changes).
- [ ] **B1c Question rules** (D68 d; 10 B2's "why this seed" list, applied to every seed and
  every variant and dev question): every number a plain decimal numeral in shortest form
  (`2.5`, not `2.50`; no thousands separator; no `9:15`, `1/2`, `3rd`, dates written as
  numerals other than plain day or year counts); no number words (`twice`, `half`, `dozen`,
  `a pair`); percent written as the word `percent`, never a `%` or currency sign glued to a
  numeral; within a seed's query no numeral repeated; scalar values only (no list or table in
  the question); no relation between quantities that the question needs to stay valid (`a ≤
  b`, "divides evenly", "chooses 2 of n", a date that must exist), so Phase 3 has no reason to
  set `other_conditions` and new-number variants do not fall back as `unchecked-condition`
  (D67 c). Variant numbers are chosen so the answer is a terminating decimal of at most 4
  decimal places (rounding would blur the S comparison, B5c); the implementer checks this
  privately and commits no answer.
- [ ] **B1d A named or gendered subject.** Every seed's query has a subject with a pronoun
  (about half of them also a first name), so the subject variant (B1e) has something to change.
- [ ] **B1e Variants** (`variants.tsv`, the showcase header `id file kind expected path answer
  why`, ids `01`.. in order; `caps.env`'s `SERVE_COUNT` equals the row count). Exactly seven per
  seed, one of each `kind`:

  | kind | change from the seed | expected | path |
  |---|---|---|---|
  | `same` | none, byte-equal to `query.txt` | `hit` | `fast` |
  | `new numbers` | every number changed, wording kept | `hit` | `fast` |
  | `reworded` | same numbers, new wording | `hit` | `equivalence` |
  | `both` | new numbers and new wording | `hit` | `equivalence` |
  | `subject` | only the subject's pronoun, or its name and pronoun, changed (she to he, Maya to Tom) | `hit` | `equivalence` |
  | `near miss` | same numbers, the question asks for a different quantity | `fallback reason=not-equivalent` | `equivalence` |
  | `unrelated` | a question from another domain | `fallback reason=below-threshold` | `-` |

  `answer` is `-` in every row (no hand-written answer). `why` says in one sentence what the
  variant tests. The `subject` row expects `hit` because the right answer is unchanged; the
  first live serves (2026-11-27, `manager.md` live-run log (2)) gave a safe missed hit there
  (T judged "she" vs "he" not equivalent), and the sweep measures how often.
- [ ] **B1f Dev set** (`dev.tsv`, the showcase header `label question`): 10 rows, 6 `pass`
  (the seed's question type with other numbers and wording) and 4 `miss` (other domains); no
  row byte-equal to any variant of that seed (Codex 10 spec review M6: the variants stay
  evidence the threshold was not fitted to).
- [ ] **B1g Caps** (`caps.env`, the seven showcase keys): `BUILD_CAP_USD=2`,
  `SERVE_CAP_USD=0.5`, `SOLVE_CAP_USD=0.5`, `SERVE_COUNT=7`, `SOLVE_STEP=solve`,
  `JUDGE_COMMITTEE=2`, `SERVE_RECORD=off` (amended in r1a: `arc serve --record-fixtures` records
  only the committed `demo/showcase` variants compiled into `crates/arc-cli/src/serve/demo.rs`,
  D69 b, so `fixtures` would refuse every seed serve after the paid build; the sweep reads the
  serves' stdout, and widening the recorder is a Rust change out of scope). The build cap is 5× the dearest live build so
  far ($0.40 before M5/11; $0.14-0.16 after) and keeps a full sweep's worst case under the
  approval (B6).
- [ ] **B1h Checked by a test.** A script test runs every seed through `scripts/showcase`'s
  input check (B2c, r1a) and checks B1a, B1e's kinds and expected codes, B1f's counts and the
  no-overlap rule, B1g's values and B1c's numeral rules that a regular expression can decide
  (shortest form, no `%`, no repeated numeral in a query, no listed number word).

### B2 `scripts/showcase --demo-dir DIR` (10b1 handoff, Next 2)
- [ ] **B2a One source.** Every read of the demo inputs goes through `DIR` (default
  `demo/showcase`, so a run without the option is unchanged byte for byte in its record and
  page, except the B2d field). Messages that name `demo/showcase` name `DIR` instead.
- [ ] **B2b Live refuses** (exit 2, nothing run, nothing created): `DIR` that does not resolve
  to a directory inside the repository; any of its input files (the five names and the files
  `variants.tsv` lists) not tracked by git or different from `HEAD` (modified, staged or
  untracked files under `DIR` count); and caps over the **absolute ceilings**
  `BUILD_CAP_USD ≤ 10`, `SOLVE_CAP_USD ≤ 0.5`, `SERVE_CAP_USD ≤ 0.5`, `SERVE_COUNT ≤ 12`,
  checked for every `DIR` including the default. Every existing live refusal and per-step cap
  check of `scripts/showcase` applies to any `DIR` unchanged.
- [ ] **B2c Check only.** `scripts/showcase --check [--demo-dir DIR] [--live]` runs the input
  checks (caps, variants, the live refusals of B2b that need no key or preflight) and exits 0
  or 2 without creating anything, so the sweep can validate every seed before its first paid
  step. It reads no environment variable that holds a secret.
- [ ] **B2d Recorded and checked on resume.** `run.json` gains `demo_dir` (the path relative to
  the repository). `--serves-only` refuses (exit 2) when `--demo-dir` names a different
  directory than the run's record; live resume keeps comparing the run's `inputs/` with the
  committed files, now of the recorded `DIR`. A record without the field (10b1 runs) resumes as
  `demo/showcase`.

### B3 S's answer as the golden
- [ ] **B3a** When `DIR` has no `golden.txt`, the run's golden is S's answer to the seed: the
  solve step's answer line, written to the run's `inputs/golden.txt` before the build, which
  gets it as `--golden`. A seed without `golden.txt` and with `SOLVE_STEP=transcript` is
  refused (exit 2). An answer line that is not lossless (it contains a backslash, i.e. `arc
  solve` escaped it, or it ends with `arc solve`'s cut marker) is never passed on altered: the
  run stops before the build, its record names the reason, and the sweep records the seed as
  `golden refused` and goes on (manager, 2026-11-27, round-2 triage). S answering `none` (no answer line) stops the run before the build
  (exit 1, recorded as today's golden mismatch is). With `golden.txt` present, today's check
  (S's answer must equal it) is unchanged.
- [ ] **B3b** A variant whose `answer` is `-` is compared on outcome and path only in the
  showcase's own summary and page (the line says the answer is checked by the sweep, B5c), so a
  seed run alone reports no false mismatch.
- [ ] **B3c Per-step ledger id.** Every paid step of a live run runs with its own `ARC_RUN_ID`,
  unique per step and per run (a resume included), never starting with `live-lite-`, and an
  inherited `ARC_RUN_ID` never reaches a step. The id is saved in the step directory before the
  step starts (a killed step's id is still found). The reasons: the sweep attributes ledger
  lines to its steps by id (B4e), and the per-run cap is keyed on the run id
  (`crates/arc-llm/src/budget.rs`), so a caller's exported `ARC_RUN_ID` would make every step
  one guard run whose spend refuses the next. A caller may give a prefix (`ARC_SHOWCASE_RUN_ID`, the sweep's
  per-seed prefix), checked against a fixed character class and length.

### B4 The sweep runner (`scripts/seed-sweep`)
- [ ] **B4a Usage.** `scripts/seed-sweep [--replay DIR | --live] --out SWEEP_DIR [--budget USD]
  [--arc PATH] [SEED_DIR...]`: the seeds in the order given, or every directory under
  `demo/seeds/` in name order. `--out` must not exist. `--live` needs `--budget` (a dollar
  amount above 0 and at most 200) and the showcase's live environment (`ARC_SHOWCASE_LIVE=1`,
  `ARC_LIVE=1`, `ANTHROPIC_API_KEY`) and refuses the showcase's refused variables; replay is
  free and the default mode (no paid step without `--live`); until recorded seed fixtures are
  committed it needs an explicit `--replay DIR` and refuses without one (round-1 triage row 15). One sweep per `SWEEP_DIR` (an atomic lock, as the showcase's).
- [ ] **B4b Before anything paid**, every seed passes `scripts/showcase --check` in the sweep's
  mode, seed names are unique, and the sum of every seed's worst case (B6) is printed with the
  budget; a failure exits 2 with nothing run.
- [ ] **B4c Per seed:** the showcase flow (`scripts/showcase --demo-dir SEED --out
  SWEEP_DIR/<name>/run`, in the sweep's mode, with the sweep's per-seed `ARC_SHOWCASE_RUN_ID`
  prefix); then, for each variant whose serve was a hit, S's answer to that variant: `arc solve`
  on the run's snapshot of the variant file, under the seed's `SOLVE_CAP_USD` (as the
  showcase's solve step: `ARC_BUDGET_USD`, `--max-cost`, its own ledger id, recorded into its
  own fixtures namespace in live mode, `--replay DIR/<name>/solve-<id>` in replay mode), saved
  under `SWEEP_DIR/<name>/solve-<id>/` (argv, stdout, stderr, status, ms, run id). A variant
  byte-equal to the seed's query reuses the seed's S answer (no call). A fallback's answer is
  S's already (serve's fallback), so no extra call.
- [ ] **B4d Stop rules.** The sweep stops (no further paid step; the summary still written)
  when:
  1. **budget:** before a seed, its worst case (B6) is more than the budget minus what the
     sweep has spent (exit 4);
  2. **failed paid step:** a solve (the seed's or a variant's) fails, a serve exits non-zero,
     any step is refused by the monthly cap, any step ends by a signal, or a build or
     calibrate failure is not one of the two results below (exit 1).
  Three failures are **results, not stops** (the third, `golden refused`, is B3a's; no build ran); the seed is recorded with the reason, its serves
  are not run, and the sweep goes on:
  - `build failed`: the build exited 1 and either its stderr names a refusal by the **run** cap
    (the guard's would-exceed error for the run cap, i.e. the seed's `BUILD_CAP_USD`; the exact
    text cited from `crates/arc-llm/src/budget.rs`), or its D66 build summary is present and
    parses, no function record is `interrupted`, no attempt's root validation `ended`, and at
    least one function `failed` or one attempt's root validation `failed`. A missing or
    unparsable summary, an `interrupted` function or an `ended` root validation without a
    named run-cap refusal (a monthly cap, a transport error, cancellation) is a stop. A build
    that exits 3 (D66's stop verdict at build end, cache saved) is also `build failed`, reason
    the stop rule: the showcase stops the seed there, so its serves are not run (lead, r1a).
  - `calibration refused`: `arc calibrate` refused because the scores do not separate the
    labels (that exit and either of its non-separating stderr lines, the label scores or the
    threshold checked by serve's rule, `crates/arc-cli/src/calibrate.rs`); the summary
    keeps the lowest `pass` and highest `miss` scores that line names. Any other calibrate
    failure is a stop. (Calibrate is free, local embedding; a failure other than this one
    means the machinery is broken.)
  (Reading of the manager's "stop on the first failed paid step", confirmed by the manager on
  2026-11-27: a seed whose build fails on its own judgements or its own cap, or whose dev scores
  do not separate, is data the sweep exists to collect; an error of the machinery or a money
  refusal above the seed's cap is not.)
- [ ] **B4e Spend.** What the sweep has spent is read from the budget guard's ledger (the
  per-user JSONL file `crates/arc-llm/src/budget.rs` writes, at its default location): the sum,
  over the sweep's run ids, of each reservation's settled cost, 0 for a released one, and its
  estimate for one still open (flagged in the summary). A last line without its newline (a
  writer mid-append; the ledger is shared with other `arc` processes) is ignored. If the
  ledger cannot be read or holds another invalid line, each finished seed counts at its worst
  case, the summary says so, and the budget rule uses that figure. Replay mode reads no ledger
  (its steps run under a private `HOME` and are free): spend is 0.
- [ ] **B4f Record.** `SWEEP_DIR/sweep.json` (format `arc-seed-sweep`, version 1): mode, head,
  dirty, budget, seeds in order with each one's state (`done`, `build failed`, `calibration refused`, `golden refused`, `stopped`, `not
  run`), the stop reason if any; rewritten after every seed and every variant solve (as the
  showcase's `run.json`), so a killed sweep leaves a readable record. Exit 0 every seed ran
  (failed builds and mismatches included), 1 a failed paid step, 2 usage or a refused input, 4
  the budget rule.
- [ ] **B4g Ctrl-C** (SIGINT or SIGTERM to the sweep): when the sweep exits, no process it
  started is still running, the showcase's `arc` children included (never a kill by name or
  pattern); the seed in flight is `stopped` (not `build failed`, whatever its build summary
  says), its open reservations count at their estimate, the showcase's run lock is released,
  and the record and summary are written.

### B5 The summary (`scripts/lib/sweep_report.py`, written by the runner, also by hand)
- [ ] **B5a Files.** `scripts/seed-sweep report --out DIR SWEEP_DIR...` (one or more sweeps,
  e.g. batches; a seed `done`, `build failed` or `calibration refused` in more than one of them
  is refused, exit 2, naming it; a `stopped` or `not run` entry yields to the sweep where that
  seed finished) writes `DIR/summary.md` (tables a person reads) and `DIR/summary.json` (the
  same figures, for the scorecard and later calibration); the runner writes both into
  `SWEEP_DIR` at its end. It reuses `scripts/lib/showcase_report.py`'s checked reader
  (`Record`), `answer_of`, `same_answer` and 10b2's path rule rather than copies; every byte from
  a run is treated as untrusted (B5f).
- [ ] **B5b Per seed:** build passed or failed (and why), attempts, functions (count and
  names), tries per function, the root-validation result and stage per attempt (from the build
  summary, D66), the calibrated `min_score` and the dev scores per label (from `arc calibrate`'s
  stdout), and the seed's cost split into solve, build, serves and variant solves.
- [ ] **B5c Per variant:** kind, outcome (`hit fast`, `hit equivalence`, `fallback <reason>`,
  `error`), IS1 best score, the answer, S's answer, the verdict and the cost. Verdict: on a hit,
  `correct` (equal to S's answer as `same_answer` decides), `rounding` (both plain decimals, and
  the cache's answer rounded to S's number of decimal places equals S's answer), `wrong` (both
  plain decimals, neither of the above), `unparsed` (not equal and at least one side is not a
  plain decimal: `$437.50`, `437.5 dollars`, a text answer), or `unknown` (S's answer missing:
  its solve failed or said `none`); on a fallback, `S` (the answer is S's by construction).
- [ ] **B5d Totals,** with numerator and denominator for every rate:
  - **served** variants are those with a serve outcome (hit or fallback); `error` variants and
    the variants of seeds that were `build failed`, `calibration refused`, `golden refused`, `stopped` or `not
    run` are excluded from every rate and counted beside it;
  - **hit rate:** hits / served variants of the match class (`same`, `new numbers`,
    `reworded`, `both`, `subject`), also per kind (the `subject` row is the "she/he" figure);
  - **wrong-hit rate:** `wrong` hits / all hits (`rounding`, `unparsed` and `unknown` counted
    beside it, `unparsed` ones listed one by one); hits on `near miss` or `unrelated` variants
    listed one by one;
  - **false-fallback rate:** fallbacks / served match-class variants, with the count per reason;
  - **cost:** total, per build (mean, min, max over builds that ran), per serve (mean for hits
    and for fallbacks), variant solves, and the cost per seed.
- [ ] **B5e Score distributions** per class (match, near miss, unrelated; and the dev `pass` and
  `miss` rows pooled over seeds): count, min, quartiles, max and the sorted list, plus, per
  class, how many scores fall below their own seed's calibrated `min_score`. A `calibration
  refused` seed contributes its two named scores (lowest `pass`, highest `miss`) to a separate
  list, not to the dev distributions. These feed the threshold calibration; the summary
  proposes no threshold.
- [ ] **B5f Untrusted text.** Answers, function names, reasons and every other string from a
  run reach `summary.md` only after control characters are replaced, Markdown's active
  characters (`|`, `` ` ``, `<`, `>`, `[`, `]`, `*`, `_`, `\`, `#` at a line start) are escaped
  or the value is put in a code span that cannot be closed early, and each is cut at 120
  characters with a marker; local paths are rewritten as the showcase page does (`<run>`,
  `<repo>`, `~`). `summary.json` holds the same strings as JSON strings. A malformed or missing
  file of one seed marks that seed's figures `unknown` and the summary is still written.

### B6 Worst case and expected cost
- [ ] **B6a** `scripts/seed-sweep cost [SEED_DIR...]` prints, free and without the API key, each
  seed's worst case and the total: **seed worst case = `SOLVE_CAP_USD` + `BUILD_CAP_USD` +
  `SERVE_COUNT` × `SERVE_CAP_USD` + (`SERVE_COUNT` − E) × `SOLVE_CAP_USD`**, where E is the
  number of variant files byte-equal to `query.txt` (every serve, then a variant solve for every
  hit except those, B4c), rounded up to the cent. The runner's budget rule uses the same
  function. **Exception, outside the figure** (as 10's C3): a reply billed with a modifier the
  request never asks for overshoots that one call's reservation; the guard stops that process
  after the call, and the sweep stops (B4d 2: that build's failure is not a result).
- [ ] **B6b The figure for this set** (recorded in the PR and the handoff, computed by B6a on
  the committed seeds, each with E = 1): per seed $0.50 + $2.00 + 7 × $0.50 + 6 × $0.50 =
  **$9.00**; **15 seeds
  $135.00** (12 seeds $108.00). The approval's remaining budget (~$187 after the live-run log's
  $1.08 and before 10c's ≤ $12) covers it; the runner's `--budget` is what holds the sweep to
  whatever the manager passes. **Expected:** per seed about $0.20-0.45 (S's solve $0.005-0.02,
  build $0.14-0.40 with the second judge, 7 serves at $0.0001-0.005, about 4 variant solves at
  $0.003-0.005), so **about $3-7 for 15 seeds**.

## Bounds
- Seed count: at most 32 per sweep (B4a); each seed's own bounds are the showcase's (caps,
  ≤ 12 serves, file sizes, MAX_STEPS 16 per run, which the seven variants fit: 4 + 7 = 11).
- Money: every paid step under its caps.env cap (the guard's per-run cap and the CLI cap); the
  sweep under `--budget` (B4d 1) with spend from the ledger or, if unreadable, at worst case
  (B4e); each variant solve under `SOLVE_CAP_USD`. Tested with a stub `arc` that appends ledger
  lines (B4 tests).
- The summary's reads: the showcase reader's caps per stream; the ledger read capped at
  64 MiB, an over-cap ledger treated as unreadable (B4e).
- Time: none added; the showcase's steps bound themselves (the build's own limits).

## Validation rules for model output
The sweep parses `arc` output, which carries model text (S's answer, function names, reasons):
- `arc serve` stdout: only G2's labelled lines (`outcome`, `scores best=<f> ...`, `answer`,
  `cost total=$<d>.<6d> ...`); a line that does not parse marks that field `unknown`, never a
  guess. Scores must be finite decimals in [-1, 1]; costs `$` + digits + `.` + 6 digits.
- `arc solve` stdout: the first `answer ` line; `answer none` is no answer.
- `arc build` stdout/stderr: `function:` lines and D66's `build summary (D66):` block; tries
  `after <n> tr(y|ies)`, stage `before stage 1 | at stage 1 | at stage 2 round <n>`.
- `arc calibrate` stdout: `pass|miss <score> <question>` lines and `min_score <f>`; on exit 1,
  stderr's non-separating refusal with its two scores (B4d); anything else is a stop.
- Budget refusals in a step's stderr: the guard's run-cap and monthly-cap would-exceed texts
  (cited from `budget.rs`); a build stderr matching neither is not a run-cap refusal (B4d's
  default is a stop).
- Ledger lines: JSON objects with the fields `budget.rs`'s `Line` writes; kind, run id,
  reservation id and micro-dollar integers checked; any other shape is an invalid ledger (B4e).
- All of them: decoded as UTF-8 with replacement, then B5f before display.

## Tests to add first
Script tests in `scripts/tests/` (run by `gate test`), with a stub `arc` (the showcase tests'
pattern) that writes canned output, appends ledger lines under a temporary `HOME` and exits as
told. Each binding test is mutation-confirmed (a hand-made mutant named in the PR).
- `seeds.test.sh`: B1h over the committed seeds.
- `showcase.test.sh` (extended): `--demo-dir` reads only `DIR` (a second seed dir with different
  files gives a different snapshot); live refusals for an untracked file, a modified file, a
  `DIR` outside the repo, each ceiling (one over and exactly at it); `--check` creates nothing;
  `demo_dir` in `run.json` and the resume refusal; S-golden with no `golden.txt` (build gets S's
  answer; `answer none` stops before the build; `SOLVE_STEP=transcript` refused); per-step
  `ARC_RUN_ID` distinct and an inherited one not passed; answer `-` gives no mismatch line.
- `seed-sweep.test.sh`: B4b (one bad seed refuses before any step); variant solves only on
  hits, none for the `same` variant; `cost` with E = 0 and E = 1; budget stop before a seed whose worst case exceeds what is
  left (spend from stub ledger lines: settled, released, open); unreadable ledger counts at
  worst case, a trailing partial line is ignored; a build with root validation `failed`
  continues, a build refused by the run cap continues, a build with root validation `ended`
  and a monthly-cap refusal stops (exit 1), a build with no summary stops, a calibration
  refused for non-separating scores continues, a serve exit 1 stops; `sweep.json` after each
  seed; Ctrl-C (a stub `arc`, started by the showcase, that records its PID and waits; SIGINT to
  the sweep) leaves the record and summary, the seed `stopped`, and no stub process.
- `sweep-report.test.sh` (r1, synthesized sweep dirs): every B5c verdict (`correct`,
  `rounding`, `wrong`, `unparsed`, `unknown`, `S`), the excluded-variant counts, two sweeps
  merged and a seed finished in both refused, the B5d rates with their denominators, B5e's quartiles
  and below-`min_score` counts, B5f escaping (a `|`, a backtick, a newline, a terminal escape
  and a long answer in a function name and an answer), a seed with a malformed file marked
  `unknown`, `cost` arithmetic (B6a) including rounding up to the cent.

## Platform-specific tests
none (bash and Python standard library; the ledger location differs between macOS and Linux,
so the reader follows `default_ledger_path`'s rule on both and the tests set it through `HOME`
and `XDG_STATE_HOME`).

## Out of scope
- Any paid run (the manager runs the sweep). Repeat builds of one seed, a combined store over
  all seeds (cross-seed IS1 confusion), a fix loop and the cheaper-model check: later items of
  the user's spending plan.
- Proposing a threshold: the summary gives distributions; the manager calibrates.
- Resuming a stopped sweep (start a new `--out` on the remaining seeds; `report` merges
  sweeps, B5a).
- Pure hardening found in review: "After MVP (hardening freeze)" (user, 2026-11-27). Money and
  correctness checks stay in scope.

## Decisions
D71 (new, this slice): the seed sweep's rules: S's answer as each seed's golden and as the
reference for every hit (B3a, B4c), the verdict and rate definitions (B5c-d), the stop rule
and its "a failed build is a result" reading (B4d), spend from the ledger (B4e), the caps
(B1g) and the worst-case formula (B6a).

## Alternatives considered
n/a (not a one-way door). Choices made in the spec: variant solves run in the sweep, not as
showcase steps (the showcase's 16-step record cap: 4 + 7 serves + 7 solves would exceed it);
solve only hits (a fallback's answer is S's already; halves the solve worst case); spend from
the ledger rather than stdout (`arc solve` prints no cost and a failed build prints no
`spent:` line).

## Spec review
`reviewer-spec` on this file at `5f5b5e8c95e75a116d555ab1f52c382a74403782`:
https://github.com/ofeksp/reasoning-cache/pull/251#issuecomment-7220364813 (0 blockers, 5 major,
6 minor; all taken). Changed: M1 B4d's build-as-result narrowed to run-cap refusals and
pipeline judgements (an `ended` root validation or `interrupted` function stops); M2 a
calibration refused for non-separating scores is a seed result; M3 B6a counts E byte-equal
variants instead of assuming one; M4 B4g states the no-surviving-`arc` behaviour and the
in-flight seed's class; M5 an `unparsed` verdict; m1 r1/r1a split of B1h and the path; m2 the
C3 exception restated; m3 B3c's reasons corrected; m4 combinatorics and puzzle defined; m5
file count; m6 report merging, rate denominators, partial ledger line, replay reads no ledger.
B4d's reading confirmed by the manager (2026-11-27): failed builds (own checks or own cap) and refused calibrations are results; monthly cap, transport, cancel or interrupt, and failed solves or serves stop the sweep; both paths tested.

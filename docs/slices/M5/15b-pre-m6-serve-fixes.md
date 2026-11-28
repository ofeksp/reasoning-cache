# Slice 15b: pre-M6 serve and tooling fixes (M5)

**Branch:** `m5/15b-pre-m6-serve-fixes` **Depends on:** M5/14 (#263, merged). Runs beside M5/15a,
which owns `arc-build`, `arc-host` and `guests/`; this slice touches none of them.
**Classification:** code; paper semantics: no; sandbox, generated code, network, secrets, money or
`unsafe`: money and secrets (recording of paid exchanges, the live-run tooling that spends).
**Reviewers:** spec, tests, rust, security, codex.
**Size:** about 250 production lines: two `arc-llm` accessors and the `arc-serve` preflight
(about 40), the live binary identity rule in `scripts/showcase`, `scripts/lib/seed_sweep.py` and
the run/sweep records (about 130), the hit-answer parser in `scripts/lib/showcase_report.py` (about
40), the fallback-answer comparison (about 30). One implementer context.
**Decision:** D75 (one row, parts a-d, one per item below).

**One-way door:** no. No WIT, manifest, entry-record, fixture or reply-schema change. `run.json`
and `sweep.json` gain one additive field each; their readers keep accepting records without it (the
committed recording `crates/arc-cli/tests/fixtures/mvp/run/run.json` has none). The `arc-serve`
change only adds refusals.

## Goal
Close four defects the M5 milestone-end integration review (main `03415ef`) found in code that the
M6 eval harness will call as a library or drive as tooling: a serve session must judge recording
and the run cap by the client it will actually use; a live recording must name the binary that made
it and refuse one not built from the recorded revision; the reports must read a hit's answer
exactly; and the showcase must not call a correct fallback a mismatch.

## Evidence (each item confirmed against the code at `f8eeb84`)
1. **Preflight reads the lookup, not the client** (Codex B4; PLAN Follow-ups row "A library caller
   can open a serve session with a client that records…"). `crates/arc-serve/src/session.rs`
   `preflight` decides `recording` from `lookup(RECORD_ENV)` and the run cap from
   `BudgetConfig::from_env(lookup)`. Whether the client records is fixed when it is built
   (`LlmClient::live_from_env` → `Mode::Paid { recorder: Some(_) }`, `crates/arc-llm/src/client.rs`),
   and its run cap is its guard's `config().run_cap`. A caller that builds the client from one
   environment and passes `open` a lookup over another gets a session that records raw questions
   into fixtures, or one whose guard stops a serve mid-flight below `max_serve_cost`. `arc serve`
   is safe today (one lookup builds both); M6's harness is a library caller.
2. **Live recordings are attributed to the checkout, not the binary** (Codex M2). `scripts/showcase`
   takes `--arc PATH` (default `target/release/arc`) and records `git rev-parse HEAD` and a dirty
   flag in `run.json`; nothing ties the binary to that revision. `scripts/lib/seed_sweep.py` does
   the same in `sweep.json` and also runs `arc solve` directly with that binary for its variant
   solves. A live `--serves-only` resume keeps the run's old `head` while using whatever binary is
   there now. On 2026-11-28 a showcase recording ran with a release binary built at the previous PR
   and had to be discarded (`docs/handoffs/manager.md`, live-run log entry 8, about $0.32).
3. **The hit answer parser splits at the last ` = `** (Codex M5). `arc serve` prints a hit as
   `answer <output> = <json>` (`crates/arc-cli/src/serve/output.rs` `write_report`), the whole line
   escaped by `escaped_cut` (`\` doubled, control characters as `\u{..}`, cut with `CUT_MARKER`).
   `<output>` is B's free-text output description (the recording has
   `total profit in dollars over the whole period`) and `<json>` can be a text value. Both
   `showcase_report.answer_of` (used by the showcase summary, the golden check and the sweep's
   verdicts through `sweep_report`) and `e2e_mvp`'s own `answer_of` take the text after the last
   ` = `, so `answer result = "x = 4"` scores as `4"`, and a text value with an escaped quote or
   backslash is not decoded.
4. **A correct fallback is flagged as a mismatch** (Codex B10). `demo/showcase/variants.tsv` row 07
   expects answer `90`; the recorded S fallback answers `90 km/h`
   (`crates/arc-cli/tests/fixtures/mvp/run/steps/11-serve-07/stdout`); `same_answer` compares the
   two byte for byte, so the showcase summary says `mismatch`. `e2e_mvp` stays green because it
   checks only the showcase's exit status and its own table (which skips 07's answer), never the
   report's verdicts.

## Paper reference
n/a (tooling, recording and money rules; no paper concept changes). §2.2.2's serve gating is
unchanged.

## Acceptance criteria
State behaviour, not mechanism; where a mechanism is named it is one acceptable option.

### (a) The session judges the client it uses (item 1)
- [ ] A1. `arc-llm` exposes, on `LlmClient`, whether the client writes fixtures (true exactly for a
  paid client built with recording on: `ARC_RECORD=1` through `live_from_env`, or
  `fake_paid_recording`; false for replay, fake and plain paid clients) and the run cap its budget
  guard enforces (paid clients; none for free ones). Both are read-only and expose no secret.
- [ ] A2. `ServeSession::open` refuses (`OpenError::Recording`) a paid client that records, unless
  `ServeEnv::record_fixtures` allows it, **whatever the lookup says** (a recording client with a
  lookup that says off is refused).
- [ ] A3. `open` refuses (`OpenError::RunCapBelowServeCap`) a paid client whose own guard run cap is
  below `max_serve_cost`, whatever the lookup says (a client capped at $0.01 with a lookup saying
  `ARC_BUDGET_USD=5` is refused; the error carries the client's cap).
- [ ] A4. The recording and run-cap decisions come only from the client: a paid client that does
  not record and whose guard cap covers `max_serve_cost` opens with an empty lookup (`|_| None`),
  so the lookup's `OpenError::Guard` refusal for a missing `ARC_BUDGET_USD` no longer applies (a
  paid client cannot exist without a guard). Whether the lookup parameter is removed or kept for
  something else is the implementer's choice; if removed, `arc serve` and every workspace caller
  are updated, and in either case the doc comment says what `open` reads. Tests that put the cap
  only in the lookup are moved to the client's guard. Every other E1 refusal, the order of the
  refusals, and `arc serve`'s behaviour (including `--record-fixtures` on a committed showcase
  variant) are unchanged.
- [ ] A5. The PLAN Follow-ups row for this defect is named in the PR as closed (the manager removes
  it).

### (b) A live recording names and verifies its binary (item 2)
Definitions for (b). **Identity**: the pair (git revision the binary was built from, SHA-256 of
the binary file). **Clean tree**: `git status` shows no modified, staged or untracked non-ignored
file anywhere in the repository. **Verified**: the binary is shown to be built from the current
`HEAD` of a clean tree, either because the live path builds it itself (`cargo build --release
--locked -p arc-cli` on a clean tree at `HEAD`) or because `arc` embeds, at build time, both its
revision and whether its tree was clean, in a way cargo rebuilds when either changes (a build
script that reads `git` but whose rerun triggers miss a commit or an edit is not acceptable: it can
report a stale state). Reading an embedded revision runs the binary: that call gets an environment
without the API key and is not a paid step. The implementer picks one mechanism and records it in
D75 b.
- [ ] B1. `scripts/showcase --live` runs no paid step (nor any `arc` command that could spend) unless
  the tree is clean and the binary is verified; the tree is checked before the binary is chosen and
  again right before the first paid step. A live run's directory (`--out`) must be outside the
  repository or under an ignored path (today `/runs/`), else the run refuses, so the run's own
  output never makes the tree dirty. A refusal exits 2 before any paid step, with a message naming
  the reason (dirty tree, binary of another revision, binary of unknown revision or built from a
  dirty tree, run directory inside the tracked tree) and never printing the environment.
- [ ] B2. Once verified, the binary is fixed for the run: the run keeps a private copy of it in the
  run directory (owner-only) and every `arc` command of the run uses that copy; its SHA-256 is
  checked against the recorded identity before every paid step, and a mismatch stops the run
  before that step.
- [ ] B3. `run.json` of a live run records the identity (field name and shape: the implementer's,
  documented in the `scripts/showcase` header). A replay run may record it too or record none;
  readers (`showcase_report.py`, `sweep_report.py`, `e2e_mvp`) accept a `run.json` without it, so
  the committed recording still loads unchanged.
- [ ] B4. A live `--serves-only` resume uses the run's own private copy (it builds nothing) and
  refuses (exit 2, before any paid step) when the current `HEAD` differs from the recorded
  revision, the tree is not clean, or the copy's SHA-256 differs from the recorded one. A run
  recorded before this slice (no identity) cannot be resumed live.
- [ ] B5. `scripts/seed-sweep --live` checks the tree and verifies the binary once for the whole
  sweep, keeps its own private copy in the sweep directory, and records the identity in
  `sweep.json`. Every seed's showcase is handed that copy and its identity: the showcase checks the
  hash (and the tree and `HEAD`) and does not build or re-verify the revision itself, and records
  the same identity in its `run.json`. Every variant solve the sweep runs uses the same copy. A
  hash mismatch or a moved `HEAD` before a seed or a variant solve stops the sweep before that
  paid step (exit 2 as a refused input, or the sweep's failed-step stop: the implementer's choice,
  in the header). The sweep's `--out` follows B1's rule for the run directory.
- [ ] B6. Replay mode (`scripts/showcase` and `scripts/seed-sweep` without `--live`, and `e2e_mvp`)
  is unchanged: `--arc PATH` still runs any binary, no build is forced, no clean tree is required.
- [ ] B7. The live path stays testable without a real build or the API: `scripts/tests/showcase.test.sh`
  and `scripts/tests/seed-sweep.test.sh` cover B1, B2, B4 and B5 with stubs (a stub `cargo` or a
  stub `arc` that reports a revision, as the mechanism requires).

### (c) The report reads a hit's answer exactly (item 3)
- [ ] C1. On a hit, the reports recover exactly the JSON value `arc serve` printed, for any output
  description and any value that fits an uncut line (`MAX_LINE_BYTES`, 1024 escaped bytes; a longer
  value is a cut line, C2): a ` = ` inside the description, inside a text value, or both; a text
  value with `"`, `\` or a control character (reversing `escaped_cut`'s escaping); a number; a list
  or record. The value is the text after the leftmost ` = ` whose remainder, unescaped, is one
  complete JSON value (an unescaped `"` cannot sit inside a JSON string, so at most one split can
  qualify in a line `arc serve` prints; the tests include a line where an earlier split fails). A
  text value is compared as its decoded string; any other value as before.
- [ ] C2. A hit line cut by `CUT_MARKER`, or one whose value cannot be recovered as complete JSON, is
  never scored as correct or as matching an expected answer: the summary shows it as cut or
  unparsed.
- [ ] C3. One parser serves the showcase summary, the showcase golden checks, the sweep's verdicts,
  and `e2e_mvp`'s answer comparison (the test calls the script's parser as it already does for
  `path_of`, or the two are tested against the same table), so they cannot drift apart.
- [ ] C4. `arc serve`'s stdout is unchanged (no re-record, `e2e_mvp`'s byte-for-byte comparison
  with the recording stays as it is).

### (d) A correct fallback is not a mismatch (item 4)
- [ ] D1. A fallback's answer (S's free text, on the `answer` line after reversing `escaped_cut`)
  matches an expected number when, after removing at most one leading currency symbol (also after
  a leading `-`) and at most one trailing `%` (the sweep's `bare`), it is exactly a plain decimal
  (`-?[0-9]+(\.[0-9]+)?`) equal to the expectation by decimal compare, optionally followed by one
  space and a unit of one to three words made only of letters and `/` (`km/h`, `km per hour`,
  `dollars`). Anything else is a mismatch: a line ending in `CUT_MARKER`, a different number, a
  leading word, a second number. Required cases: `90 km/h`, `90`, `90.0 km/h`, `$90`,
  `90 km per hour` match `90`; `900 km/h`, `90.5 km/h`, `-90`, `95 km/h`, `about 90 km/h`,
  `90 km/h or 95 km/h`, `90 km/h` cut with `CUT_MARKER`, and a non-number mismatch. The rule is a
  separate function used only for fallback answers, written in its docstring and in D75 d;
  `same_answer` (the hit comparison, the golden checks and the sweep's verdicts, pinned by
  `scripts/tests/sweep-report.test.sh`) is unchanged. With the rule, variant 07 of the committed
  recording (expected `90`, S answered `90 km/h`) is reported as matching.
- [ ] D2. `e2e_mvp` asserts the showcase report's verdicts on the replayed run: every variant of the
  recording is reported as matching (no `mismatch` in the summary), using the script's own summary
  (not a re-implementation). The test fails at `f8eeb84`'s `showcase_report.py` (shown in the PR).
- [ ] D3. No recorded LLM request or expected stdout changes; if `demo/showcase/` inputs change,
  the replayed run still passes and the live input checks (`--check --live`) still pass on a
  committed tree.

### All
- [ ] E1. D75 is added to `docs/ARCHITECTURE.md` Decisions (parts a-d) and the `scripts/showcase`
  and `scripts/seed-sweep` headers describe the new live rules.
- [ ] E2. `scripts/gate test` passes; no production `unwrap`/`expect`/`panic!`; no new dependency.

## Bounds
- The binary hash (B3): bounded by the binary's size (one read of one file per verification); no
  network.
- The hit-answer parser (C1): `arc serve` caps a line at `MAX_LINE_BYTES` (1024 escaped bytes); the
  report reads stdout with its existing 1 MiB cap, so a hostile or foreign recording can hold a
  1 MiB line. The split search must finish quickly on a 1 MiB line made of ` = ` (test; for
  example by trying splits only up to a bound, or by a linear scan).
- The live build (if the mechanism builds): not under the API budget (no API call); bounded by
  cargo, run before any paid step.

## Validation rules for model output
The reports parse `arc serve`'s stdout, which holds model-written text (B's output description, T's
or S's answer). Listed up front:
- A hit's value must decode as one complete JSON value after reversing `escaped_cut`; anything else
  (trailing text, a cut marker, an invalid escape) is unparsed (C2), never correct.
- A fallback answer is compared under D1's rule only; text the rule cannot read is a mismatch.
- Nothing parsed from stdout is executed, used as a path, or interpolated into a shell command.

## Tests to add first
Binding tests are mutation-confirmed (the PR shows each fails on the code it guards).
- `arc_llm` client tests: the recording and run-cap accessors on replay, fake, paid and
  paid-recording clients (A1).
- `arc_serve::session` tests: a `fake_paid_recording` client with a lookup saying off is refused
  (A2); `record_fixtures` still lifts it; a paid client with a low guard cap and a lookup saying a
  high one is refused with the client's cap (A3); an existing accepted open still opens (A4).
- `scripts/tests/showcase.test.sh`: live with a dirty tree (an untracked file outside the demo
  dir), with a binary of another revision, with a binary swapped after verification, and a live
  resume after `HEAD` moved, each refused before any paid step (the stub `arc` records no paid
  command); a live run's `run.json` holds the identity (B1-B4); replay with an arbitrary `--arc`
  still runs (B6).
- `scripts/tests/seed-sweep.test.sh`: a live sweep passes one identity to every seed and variant
  solve and records it; a binary change between seeds stops it (B5).
- Report parser cases (in `scripts/tests/showcase.test.sh` or a sweep-report fixture): ` = ` in
  the description, in a text value and in both; escaped quote and backslash; a cut line; a 1 MiB
  line of ` = ` finishes quickly (C1, C2, Bounds).
- `e2e_mvp`: the report's summary has no mismatch on the replayed run (D2); its `answer_of` goes
  through the script's parser (C3).

## Platform-specific tests
none (bash, Python and portable Rust; macOS `shasum`/Linux `sha256sum` differences, if a shell
hash is used, are covered by `gate test` on macOS and noted for the approval-time CI run).

## Notes for the manager
- After this merges, a live showcase run recorded before it (no identity) cannot be resumed live
  (B4), so merge it between live runs.

## Out of scope
- The public `Checked::answer` provenance (an M6 harness design question).
- The showcase control-file bounds, the nested-ledger `RecursionError`, the per-step cap race
  (hardening freeze).
- Unicode and autolink escaping in the reports (hardening freeze).
- Other Follow-ups rows on `session.rs` (`--log-raw-question` LaTeX, hardening freeze).
- Anything in `arc-build`, `arc-host` or `guests/` (M5/15a).
- Any live run or re-record (manager only).

## Alternatives considered
n/a (not a one-way door). For (b), building in the script versus an embedded revision and
clean flag is left to the implementer under the definitions and B1-B7.

## Spec review
`reviewer-spec` on `5e43e6df39a664e22d64ab7c6b8e3cd65d8df4dd`
(https://github.com/ofeksp/reasoning-cache/pull/268#issuecomment-7241758383): 0 blockers, 4 major,
6 minor; all four evidence items confirmed in the code, no re-record forced. All fixed in this
revision: M1 (the run directory must be outside the tracked tree; the sweep hands its verified copy
and identity to each showcase, B1, B5), M2 (identity defined; the private copy lives in the run
directory and a resume reuses it, B2, B4), M3 (an embedded revision must carry a clean flag too;
reading it is an unpaid call without the key, definitions for (b)), M4 (the fallback rule and its
cases stated, D1), m1 (A4: an empty lookup opens a compliant paid client), m2 (cut fallback lines
never match, D1), m3 (leftmost complete-JSON split, C1), m4 (`MAX_LINE_BYTES` is 1024; the 1 MiB case
is a foreign recording, Bounds), m5 (`same_answer` unchanged, D1), m6 (Notes for the manager).

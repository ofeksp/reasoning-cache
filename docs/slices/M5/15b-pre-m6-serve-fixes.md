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
State behaviour, not mechanism; the notes under each item list acceptable mechanisms only as hints.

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
- [ ] A4. The lookup can no longer make `open` accept what the client says must be refused. If the
  lookup parameter is kept, a lookup that says recording on or a lower cap may still refuse (more
  refusals only); if it is removed, `arc serve` and every caller in the workspace are updated and
  the doc comment says what `open` reads. Every existing refusal, its order relative to the other
  E1 refusals, and `arc serve`'s behaviour (including `--record-fixtures` on a committed showcase
  variant) are unchanged.
- [ ] A5. The PLAN Follow-ups row for this defect is named in the PR as closed (the manager removes
  it).

### (b) A live recording names and verifies its binary (item 2)
- [ ] B1. `scripts/showcase --live` runs no paid step (nor any `arc` command that could spend) with an
  `arc` binary that is not built from the repository's current `HEAD` with a clean working tree.
  "Clean": no modified, staged or untracked (non-ignored) file anywhere in the repository, checked
  before the binary is chosen and again right before the first paid step. A refusal exits 2 before
  any paid step, with a message naming the reason (dirty tree, binary of another revision, binary
  of unknown revision) and never printing the environment.
- [ ] B2. The run cannot switch binaries partway: every `arc` command of a live run (first run and
  `--serves-only` resume alike) uses the one verified binary, and a binary replaced on disk after
  verification is either not used or detected and refused before the next paid step.
- [ ] B3. `run.json` of a live run records the binary's identity: the revision it was built from
  and the SHA-256 of the file that ran (field name and shape: the implementer's, documented in the
  `scripts/showcase` header). A replay run may record it too or record none; readers
  (`showcase_report.py`, `sweep_report.py`, `e2e_mvp`) accept a `run.json` without it, so the
  committed recording still loads unchanged.
- [ ] B4. A live `--serves-only` resume refuses (exit 2, before any paid step) when the current
  `HEAD` or the binary's identity differs from what the run's `run.json` records, so one run never
  mixes two binaries; a run recorded before this slice (no identity) cannot be resumed live.
- [ ] B5. `scripts/seed-sweep --live` applies the same rule once for the whole sweep: every seed's
  showcase and every variant solve it runs uses the same verified binary, `sweep.json` records its
  identity, and a binary that changes during the sweep stops the sweep before the next paid step
  (as a refused input, exit 2, or the sweep's failed-step stop: the implementer's choice, in the
  header).
- [ ] B6. Replay mode (`scripts/showcase` and `scripts/seed-sweep` without `--live`, and `e2e_mvp`)
  is unchanged: `--arc PATH` still runs any binary, no build is forced, no clean tree is required.
- [ ] B7. The live path stays testable without a real build or the API: `scripts/tests/showcase.test.sh`
  and `scripts/tests/seed-sweep.test.sh` cover B1, B2, B4 and B5 with stubs.
  *Acceptable mechanisms (hints):* the live path builds the binary itself
  (`cargo build --release --locked -p arc-cli` at `HEAD`, then a private copy whose hash is
  recorded), or `arc` embeds its build revision (for example a build-time variable cargo tracks)
  and the script verifies it against `HEAD`. A `git`-reading `build.rs` whose rerun triggers miss a
  commit is not acceptable (it can report a stale revision).

### (c) The report reads a hit's answer exactly (item 3)
- [ ] C1. On a hit, the reports recover exactly the JSON value `arc serve` printed, for any output
  description and any value: a ` = ` inside the description, inside a text value, or both; a text
  value with `"`, `\` or a control character (reversing `escaped_cut`'s escaping); a number; a list
  or record. A text value is compared as its decoded string; any other value as before.
- [ ] C2. A hit line cut by `CUT_MARKER`, or one whose value cannot be recovered as complete JSON, is
  never scored as correct or as matching an expected answer: the summary shows it as cut or
  unparsed.
- [ ] C3. One parser serves the showcase summary, the showcase golden checks, the sweep's verdicts,
  and `e2e_mvp`'s answer comparison (the test calls the script's parser as it already does for
  `path_of`, or the two are tested against the same table), so they cannot drift apart.
- [ ] C4. `arc serve`'s stdout is unchanged (no re-record, `e2e_mvp`'s byte-for-byte comparison
  with the recording stays as it is).

### (d) A correct fallback is not a mismatch (item 4)
- [ ] D1. The showcase summary reports variant 07 of the committed recording (expected `90`, S
  answered `90 km/h`) as matching, and still reports a mismatch when S's fallback answer is a
  different number (`95 km/h` against `90`) or not a number. The rule is written in the
  `showcase_report.py` docstring and in D75 d; it applies to fallback answers (S's free text) and
  does not loosen the hit comparison or the golden checks. Fixing the expectation in
  `demo/showcase/variants.tsv` instead is acceptable only together with a comparison that would
  not flag the next recording's equally correct wording (`90`, `90 km/h`, `90 km per hour`).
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
- The hit-answer parser (C1): bounded by the line, which `arc serve` caps at `MAX_LINE_BYTES` and the
  report reads with its existing 1 MiB stdout cap; any split search over ` = ` positions is at most
  quadratic in that line and must be shown not to time out on a 1 MiB line of ` = ` (test).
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

## Out of scope
- The public `Checked::answer` provenance (an M6 harness design question).
- The showcase control-file bounds, the nested-ledger `RecursionError`, the per-step cap race
  (hardening freeze).
- Unicode and autolink escaping in the reports (hardening freeze).
- Other Follow-ups rows on `session.rs` (`--log-raw-question` LaTeX, hardening freeze).
- Anything in `arc-build`, `arc-host` or `guests/` (M5/15a).
- Any live run or re-record (manager only).

## Alternatives considered
n/a (not a one-way door). For (b), building in the script versus an embedded revision is left to
the implementer under B1-B7.

## Spec review
Pending.

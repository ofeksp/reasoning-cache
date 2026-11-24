# Slice 04: `live-lite` gate (M5)

**Branch:** `m5/04-live-lite` **Depends on:** M5/03 (schema-enforced replies, #151, #152; merged)
**Classification:** code; paper semantics or money: yes (money: a new entry point that spends
real money, its per-run cap); sandbox, generated code, network, secrets, money or `unsafe`: yes
(money, secrets: the API key reaches the live client; network: real API calls when run by the
user)
**Reviewers:** security (mandatory: money + secrets), spec, tests, rust, codex (round 1). Spec
review: `reviewer-spec`.
**Size:** about 350 production lines: `arc-build` public T-extraction entry and read-only
schema access (about 30–50, manager OK 2026-11-24), the run driver and report in a test-support
location (about 200; implementer's choice where, see A11), `scripts/gate` `live lite` mode (about 40),
an `arc-llm` opt-in, bounded call log for per-call usage (about 130 as landed). Tests and docs excluded.

**One-way door:** no. It adds no new path to the API: every call goes through the existing
`LlmClient` paid path (M2 guard, D18/D48) and the D43 build budget. No WIT, on-disk format or
open decision changes.

## Goal
A cheap, user-started check that real model replies still fit our formats now that every
structured role uses schema-enforced replies (D61): one short real call per role on Haiku 5.5,
a hard cap of $0.25 per run, a per-call token and cost report for calibrating D61 d. Decision
**D62**. It is built and tested on fakes only; agents never run it (CLAUDE.md, `gate live` rule;
`docs/PLAN.md`, Post-M4 design review, "`live-lite` shape").

## Paper reference
n/a for new semantics. It exercises existing paper concepts unchanged: S's solve (§2.1), B's
Phases 1–4 (§2.2.1), J's verdict (§2.2.1 Phase 5, §3.4), T's parameter extraction (§2.2.1 root
validation Stage 2, §2.2.2 IS2). No Phase 5 candidate build, no generated-code compile.

## Binding inputs
`docs/PLAN.md` M5 spec decisions (`live-lite` gate) and Post-M4 design review (all roles on Haiku
via the role model override; hard cap about $0.25 per run under the budget guard and D43; runs
only when the user asks in the session; no standing approval); `docs/ideas.md` I3; D43, D53,
D58, D61 (d: `structured_output_tokens` 4096, uncalibrated, to calibrate from this run); manager
conditions on the `arc-build` entry (2026-11-24, A9).

## Acceptance criteria
**Opt-in and reach**
- [ ] A1. The only entry point is `scripts/gate live lite` (A3a). `scripts/gate live` with no
  argument keeps today's behaviour (cumulative, then all live e2e tests), except that both live
  paths now run nextest with `--retries 0` (round-1 triage, Codex B1: a retry would start a
  second paid run under a fresh run id); any other argument after
  `live` is a usage error (exit 64). `live lite` refuses (exit 2, message names
  `ARC_LIVE=1`, no cargo invocation) unless `ARC_LIVE=1`. It is not cumulative: it runs no
  other level, and no other level (`fast`, `test`, `full`, `docs`, `linux`, `--stamp-key`), no
  hook (pre-commit, pre-push, `SubagentStop`), `scripts/gate-pr`, `scripts/merge-pr`,
  `scripts/gate-linux` or CI workflow can reach the live-lite test. The one exception is `gate
  live` (A2), which also needs `ARC_LIVE=1`. The proof is a script test with a stub `cargo` that
  records invocations, plus a static check that no file under `.github/`, `.claude/` (hooks,
  settings, agents), the prek/hook config or `scripts/` other than `gate` and its own test names
  the level or the test binary. It takes a gate slot like `live`.
- [ ] A2. The live test is `#[ignore = "live: …"]` in a test binary named `e2e_live_lite`; it
  also refuses (no call, clear error) without `ARC_LIVE=1`, the API key or the budget variable,
  i.e. the existing `LlmClient::live_from_env` refusals. `gate live` may also run it (it matches
  `binary(/^e2e/)`); it is then bound by A4's cap, not `gate live`'s $5.
- [ ] A3. Neither the script nor the test reads, sources or prints `.env` or any key value. The
  key comes from the process environment, as for `gate live` (which reads no `.env` either);
  the user exports it. The script's output and the run report never contain the key (a fake run
  with a sentinel key asserts the report and every error lack it).
- [ ] A3a. Agents cannot start it. The entry point is spelled `scripts/gate live lite` (level
  `live` plus the argument `lite`; manager decision 2026-11-24, option b of the spec-review M1
  escalation). The existing deny `Bash(scripts/gate live:*)` in `.claude/settings.json` therefore
  covers it, and no settings change is needed. A static test checks two things: every live entry
  point the script accepts starts with `scripts/gate live`, and `settings.json` still denies that
  prefix (and `ARC_LIVE=1`). The `ARC_LIVE=1` checks of A1/A2 stay.

**Money**
- [ ] A4. Per-run cap: the run's guard cap (`ARC_BUDGET_USD`'s role) is
  `min(ARC_BUDGET_USD, LIVE_LITE_CAP)` with `LIVE_LITE_CAP` = $0.25, a constant no environment
  variable raises; `ARC_BUDGET_USD` unset means $0.25 (the script exports it if unset). The D43
  build budget of the B/J/T calls uses the same figure. The monthly ledger (D18,
  `ARC_MONTHLY_BUDGET_USD`, `MONTHLY_CEILING`) applies unchanged.
- [ ] A5. Cannot exceed the cap. Tested with a paid fake transport (`LlmClient::fake_paid` or
  equivalent, the real guard, a temp ledger):
  (a) a run whose replies would cost more than the cap is refused before the call that would
  cross it is sent; total settled spend stays ≤ cap, except for D48's one-reply overshoot;
  (b) two figures (B's carried artifacts at their worst-case size as sent, `<` escaping
  included; round-2 triage), computed by a test from the run's actual requests and fixed `max_tokens`,
  bundled prices, `server_default_bound` included, and printed for the manager to quote to the
  user:
  - **worst-case spend**: every planned call (A7, A10; no re-asks, A7), every reply at its
    full `max_tokens`, priced with `PriceTable::cost` at the tier the prompt falls in. It must
    be ≤ $0.25;
  - **largest single reservation** (`PriceTable::max_cost` of the dearest call, dearest tier).
    Worst-case spend plus this figure must be ≤ $0.25, so the guard (which refuses when
    spent + in flight + estimate > cap, calls being sequential) never cuts a normal run short.
  This is a sufficient condition, stricter than the guard's own rule (spec review m3): do not
  shrink `max_tokens` below A6's values to meet it; fail the test and report instead.
- [ ] A6. Haiku only: every request of the run names `claude-haiku-5-5` with no D17 fallbacks,
  whatever `ARC_MODEL_<ROLE>`, `ARC_EFFORT_<ROLE>`, `ARC_MAX_TOKENS_<ROLE>` or fallback variables
  the environment holds; the per-role `max_tokens` and effort are fixed constants of the run.
  Proved with a fake transport that records each request's model, `max_tokens` and fallbacks
  under an environment that sets every override to something else. Fixed values: effort `low`
  for every role; `max_tokens` S 2048, B 4096, J 1024, T 1024, calibration calls 256 (raised from 64 in round-2 triage, so a
  conforming minimal object fits);
  `max_reply_bytes` 4 KiB (D62 b, stricter than a build; lowered from 8 KiB in round-2 triage so the escaped worst case fits A5 b); D43 build budget = the run cap. The
  implementer may change a value only if A5 (b) requires it, and the PR states the reason.
  A6 also masks the other variables `live_from_env` reads (spec review m1). Recording is off
  whatever `ARC_RECORD`/`ARC_FIXTURES_DIR` say, so no Haiku fixtures are written.
  `ANTHROPIC_BASE_URL` is ignored, so the key goes only to the default API host.
  `ARC_HTTP_TIMEOUT_SECS` passes through. The same hostile-environment test covers these.

**What it exercises**
- [ ] A7. One run makes, in order, with fixed inputs (the GSM8K seed of `e2e_build`/the
  committed build fixtures: query, transcript, golden; a fixed J case; fixed Phase 3 parameters
  for T):
  1. S: one solve of the seed query (free text; passes if the reply ends `end_turn` with
     non-empty text).
  2. B Phases 1–4 chained (`Builder::analyze` or the four public phase calls), structured.
  3. J: one verdict with committee size 1 on a fixed `CandidateRun`/`Reference`, structured.
  4. T: one extraction through the new entry (A9), structured, positional `values`.
  5. Calibration pairs (A10).
  Each role is attempted even if an earlier one failed (B failing does not skip J or T; a later
  B phase is skipped when an earlier one failed, and reported as skipped). Every structured
  reply must pass D61 f's checks and the host validators exactly as in a build (no relaxed
  path). Each call's outcome is one of: pass; schema failure (`PhaseError::Schema`); validator
  failure (`Invalid`); reply too large (over the reply cap); **truncated** (`max_tokens`, its own outcome, so a token
  limit is never mistaken for format drift); refused; cost-cap or guard refusal; transport or
  API error; unknown stop reason (`other`); skipped. A truncated *calibration* call is reported
  as truncated, but it does not fail the run: calibration reads only `usage` (round-2 triage).
  The test passes only if every role passed. Otherwise it fails and lists
  each role's outcome. **Amended in round-1 triage (2026-11-25):** the run sets
  `max_format_retries = 0`, so a reply that fails a host validator is reported as `Invalid` (with
  a note that a build would re-ask) instead of being re-asked. With no re-asks, no thinking
  blocks are echoed back, and A5 (b)'s worst case is a true bound (Codex M1, security m2).
  Re-asks are covered offline. Steps that a setup failure stops (for example a zero cap) are each
  reported as refused or skipped, so the report always lists every planned step.
  Plumbing (I3) is part of the pass rule:
  - every reply carries usage;
  - every call's charged cost is ≤ its reservation (a breach fails the run and is named);
  - the guard's `RunReport` call counts per role equal the calls the report lists;
  - no reservation is left open at the end.
- [ ] A8. Report: printed to stdout at the end of every run (pass or fail, including after a
  cap refusal), one line per call: role, phase, model served, `input_tokens`, `output_tokens`,
  cache read/write tokens as the API reported them, the request's serialised bytes, whether it
  carried a format (and the schema's serialised bytes), stop reason, cost charged; then per-role
  totals (calls, tokens, cost), the run total, the guard's `RunReport`, and the calibration
  result (A10). The format is stable, documented in the test's doc comment, and contains no
  model text beyond role/phase/status (no reply bodies; failure problems are quoted through
  `validate::quote`/`display_safe`).
- [ ] A10. Calibration of D61 d. The prompt token count used throughout is **total prompt
  tokens**: `input_tokens + cache_read + cache_write`, as D15 counts them (spec review M3; the
  injected prompt may land in the cache counters).
  1. For every structured call (A7 and the pairs below), the report prints the D61 d quantity
     directly: excess = total prompt tokens − the request's serialised bytes. The bound charges
     bytes + N per model, so N must cover the largest excess. The report gives the maximum excess
     over all structured calls next to the current `structured_output_tokens` and flags any call
     where the excess exceeded N.
  2. Cross-check: for each distinct reply schema (Phase 1, 2, 3, 4, J, T), one pair of small
     calls with the same short system and user text, one with the format and one without, at the
     `max_tokens` of A6. The report gives the difference in total prompt tokens per schema, and
     the schema's serialised bytes.
  Nothing is written to `config/prices.toml`; the manager calibrates from the report. The run
  measures Haiku 5.5 only. N also applies to Opus 5.5, whose injected prompt and tokenizer may
  differ. The report says so, and the handoff gives the manager the margin question (Opus is
  checked at Q6).

**`arc-build` entry (manager conditions, 2026-11-24)**
- [ ] A9. `arc-build` gains one public way to run a single T extraction of a query against
  Phase 3 parameters, documented as existing for `live-lite` and citing §2.2.1 root validation
  Stage 2. It takes the same `LlmClient` and `BuildBudget` the builder holds (no new client, no
  path around the M2 guard or the D43 budget), runs the same checks and re-asks (as configured; live-lite configures none) as Stage 2's
  extraction, and sends a request **byte-identical** to Stage 2's for the same inputs and round
  (a test pins it: the recorded request of the new entry equals Stage 2's, and the committed
  `arc-cli` build fixtures' keys are unchanged). Read-only public access to the reply schemas
  (the built `JsonSchema`s, no mutation, no way to swap a schema the phases send). About 30–50
  production lines.

**Placement**
- [ ] A11. The fake-transport proofs (A2–A10) run in `gate test` (a test binary not named
  `e2e*`), sharing the run driver with `e2e_live_lite` (shared test module, or an
  `arc-build` `test-support` feature item; implementer's choice, no runner in the default
  production build of any crate). The `e2e_live_lite` test itself does nothing but build the
  live client per A4/A6 and call that driver.
- [ ] A12. Docs: D62 row in `docs/ARCHITECTURE.md`; `CLAUDE.md` Commands and
  `docs/ORCHESTRATION.md` Gates table gain the `live lite` line (only the user, by hand,
  `ARC_LIVE=1`, cap $0.25, Haiku); `scripts/gate` usage/header updated.

## Bounds
- Money: bounded by A4's cap (guard reserve-before-send, D18/D48) and the D43 build budget;
  tested by A5. The only overshoot is D48's one reply above its estimate, after which every
  call is refused.
- Calls: bounded by the fixed plan (A7, A10) with `max_format_retries = 0` (no re-asks), tested by
  A5 (b)'s count. No loop depends on model output.
- Time: each call is bounded by the client's HTTP timeout (`ARC_HTTP_TIMEOUT_SECS`) and retry
  cap; no new unbounded wait.
- Report size: per-call lines only, no reply bodies (A8).

## Validation rules for model output
No new rules. Structured replies use D61 f (schema conformance, `reply::sole_text`,
`parse_reply`) and the existing host validators (D37, D38 b, D44 e/f, D57). S's reply: stop
reason `end_turn` and at least one non-empty text block; its content is not parsed. Calibration
replies are not parsed (only `usage` is read). Any model text in the report or errors goes
through the existing quoting (`validate::quote`, `display_safe`).

## Tests to add first
Binding tests are mutation-confirmed.
- Script test (`scripts/tests/gate-live-lite.test.sh`): without `ARC_LIVE=1` exit 2 and no cargo
  call; with it, exactly one cargo invocation that runs only `e2e_live_lite` ignored tests;
  `gate fast|test|full|docs` never invoke it (stub cargo records args); `ARC_BUDGET_USD` exported
  as 0.25 when unset; `.env` present in the tree with a sentinel is never read (the sentinel is
  absent from output). Static check: no file under `.github/`, `.githooks`/prek config,
  `scripts/` other than `gate` and its test names `live lite` or `e2e_live_lite`; static check of A3a (entry points start with
  `scripts/gate live`; settings still deny that prefix and `ARC_LIVE=1`); `scripts/gate live foo`
  exits 64.
- Cap (A5 a): paid fake with replies priced to cross $0.25 → the crossing call is never sent,
  spend ≤ cap + one overshoot, report still printed.
- Worst case (A5 b): computes worst-case spend and the largest single reservation, asserts
  both conditions, prints both figures.
- Truncation (A7): a fake `max_tokens` stop is reported as truncated, not as a schema failure.
- Plumbing (A7): a fake reply charged above its reservation fails the run and is named.
- Cap clamp (A4): `ARC_BUDGET_USD=5` → guard cap $0.25; `ARC_BUDGET_USD=0.10` → $0.10.
- Haiku only (A6): hostile overrides in env → every recorded request is Haiku, fixed
  `max_tokens`, no fallbacks.
- Independence (A7): fake B phase 2 fails schema → J and T still called, phases 3–4 reported
  skipped, run fails naming B.
- Report (A8, A10): fake usage numbers → exact report lines, calibration difference computed
  per schema; sentinel key absent.
- T entry (A9): byte-identical request to Stage 2's for the same inputs; existing fixture keys
  unchanged (the existing committed-fixture tests keep passing untouched).
- Opt-in (A2): `e2e_live_lite` driver with `ARC_LIVE` unset → setup error, zero transport calls.

## Platform-specific tests
none.

## Out of scope
- Running it (the user, through the manager, with the figure from A5 b).
- Phase 5, candidate builds, root validation with a compiled root, `serve()`.
- Changing `config/prices.toml` (calibration is the manager's follow-up from the report).
- Committing fixtures recorded from Haiku (unrepresentative of the configured models, I3).
- Testing configured (Opus) models' output (that is Q6).
- Server-side fallback path (Haiku refuses fallbacks, I3).

## Alternatives considered
n/a (not a one-way door). Considered: a separate level `scripts/gate live-lite` (spec draft 1),
rejected after spec review M1 because the existing deny may not cover it and agents cannot edit settings; `live lite` is a
non-cumulative argument form of `live` instead (making it cumulative would run `gate test` first,
~7 min for a cents check). Also rejected: an
`arc live-lite` CLI subcommand (`arc-cli` is in 02c's hands, and a test binary keeps it out of
the shipped binary); counting tokens with the free `count_tokens` endpoint for calibration (a
second API path outside the guard).

## Spec review
`reviewer-spec` on `docs/slices/M5/04-live-lite.md` at `a3aad0fbe6743556d8b094d60d775ffa2d82ae52`:
0 blockers, 3 majors, 4 minors (PR #158 comment 7144510852). Changes:
- M1 (the deny rule may not cover `live-lite`): escalated. The manager chose the argument form
  `scripts/gate live lite` (A1, A3a).
- M2 (`max_tokens` and effort unpinned; truncation hidden): values pinned in A6, truncation is its
  own outcome in A7.
- M3 (calibration read `input_tokens` only, and the with/without difference instead of the D61 d
  quantity): A10 now uses total prompt tokens and reports excess = prompt tokens − request bytes
  per structured call. Haiku-only is noted, with the Opus margin as a manager question.
- m1: masking of record, base URL and timeout added to A6.
- m2: `gate live` named as the one other path in A1; `.claude/` added to the static check.
- m3: A5 (b) reworded as a sufficient condition with two figures.
- m4: plumbing pass rule added to A7.

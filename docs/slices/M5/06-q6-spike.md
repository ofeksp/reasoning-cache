# Slice 06: the Q6 live spike, built and not run (M5)

**Branch:** `m5/06-q6-spike` **Depends on:** 04 (D62), 04b (D64), 03a/03b (D61)
**Classification:** code (test code in `arc-build`, one nextest override, docs; at most a small
test-support addition in `arc-llm` if the fake record/replay proof needs one); paper semantics:
no (it exercises §2.2.1 Phases 1–4 and §3.4's judge unchanged); money: yes (a paid test path);
secrets: yes (fixtures recorded from the live API are committed)
**Reviewers:** tests, rust, security, spec, codex
**Size:** about 0–40 production lines; about 500 lines of test code (driver generalisation,
live test, replayed test, fake proofs)

**One-way door:** no. No WIT, no on-disk format change (fixtures use the existing D50 format),
no open decision. The test files can be deleted to return to today's state.

## Goal
Build the Q6 spike (`docs/owner-questions.md` Q6; `docs/PLAN.md` Post-M4 design review, "Q6
spike timing"): one live run on the **configured production models** of S once on the seed
problem, B's analysis Phases 1–4 chained on S's real solution, J once and T once, under the
budget guard, recording every reply as replay fixtures, with a replayed counterpart that runs in
`gate test` once the fixtures are committed. **Nobody in this slice runs it**: the run is the
user's go, asked by the manager with the figures below. Decision **D65**.

## Background (facts found while writing this spec, lead, 2026-11-25)
- `live-lite` (D62) runs every role on Haiku 5.5 at effort `low` on a **fixed** transcript and
  fixed T parameters; nothing has ever run B, J or S on Opus 5.5. Its first runs (ledger,
  2026-11-25): S $0.000039, B phases $0.000115 / $0.000369 / $0.000293 / $0.000335, J $0.000107,
  T $0.000123; total with calibration $0.001990. B's prompt tokens were all cache writes
  (~8.1k over the four phases), `cache_read = 0`. Schema overhead (with − without format)
  212–1,448 tokens; largest D61 d excess 244 tokens under N = 4,096.
- Production role settings (`RoleConfig::default_for`, D4/D9/D19): S, B, J `claude-opus-5-5`,
  effort `high`, `max_tokens` 16,000, thinking display omitted; T `claude-haiku-5-5`, effort
  `low`, `max_tokens` 2,048; B alone sends top-level automatic caching (`cache_ttl` 5 minutes);
  no fallbacks.
- Prices (`config/prices.toml`, the bundled table the guard uses, D18; source
  platform.claude.com pricing read 2026-11-20, matching the claude-api reference 2026-11-03):
  Opus 5.5 input $4, output $20, cache read $0.20, cache write 5m $5, 1h $8 per MTok; Haiku
  5.5 (≤100k prompt) $0.10 / $0.50 / $0.01 / $0.125 / $0.20. The guard's estimate (D14, D61 d)
  charges request bytes plus 4,096 per structured call at the dearest prompt rate ($8 on Opus),
  `max_tokens` at the output rate, times 1.1.
- No production S path exists yet (S's solve arrives with `serve()`); `live-lite`'s S prompt
  (`S_SYSTEM`) is the only one. The seed is the Maya apples problem used by every build fixture.
- `scripts/gate live` (plain) runs **every** ignored `e2e*` test (`binary(/^e2e/)`), so a new
  live binary would also run, and re-record, inside any later full live run unless it is opt-in
  (A2).

### Why B's prompt cache is never read (finding 3 of the brief)
Not a bug in the client; a property of how B's Phases 1–4 build requests. B's role sends the
top-level `cache_control` (automatic caching), which places the one breakpoint on the **last
block** of each request. Every phase's request differs from the first bytes of the prefix on:
the injected structured-output prompt carries that phase's schema, the system prompt is
`B_INTRO + STRUCTURED_PREAMBLE + <phase task>` (the shared part is about 800 bytes, roughly 200
tokens, below the 512-token minimum cacheable prefix the claude-api reference gives for Opus 5.5
and Haiku 5.5, `shared/prompt-caching.md`, cached 2026-11-03; even an explicit breakpoint there
would not cache), and the user message is that phase's own data object. So each phase
writes its whole prompt (1.25× input on the 5-minute TTL) and no later request has a matching
prefix. The only request that can read it is a **re-ask** of the same phase, which appends turns
to the same prefix and sends the same schema (D61 f: "so the prompt cache survives"). With no
re-ask, `cache_read = 0` by construction; `live-lite` ran with `max_format_retries = 0`, as
this spike will (A6).

Cost of keeping it: the write premium is 0.25 × B's input. On Opus 5.5 (read 0.05×) caching a
phase pays off only if that phase is re-asked in more than about 26% of builds (1.25 + 0.05p <
1 + p). The fix is not small (it changes every B request, so every committed `arc-cli` build
fixture key, D61 h) and the right default depends on the re-ask rate, which Q6 cannot measure
(no re-asks). **Proposed deferral** (manager to record in Follow-ups): decide B's caching for
Phases 1–4 (drop it, or an explicit breakpoint after a shared prefix moved ahead of the
per-phase text) together with Phase 5's, from the first live build's re-ask and iteration
counts. This slice reports the numbers (A8 (d)).

## Cost of one run (D65; the figure the manager asks the user with)
Per call, **expected** (assumptions: Opus tokenizer ~1.2× the byte/4 estimate; Opus at effort
`high` thinks 0.5k–3.5k tokens on this easy problem, billed as output; B's input billed as
5-minute cache writes; prompt sizes from `live-lite`'s B cache writes, ~8.1k tokens, scaled by
the longer S transcript Opus writes; schema overhead from `live-lite`'s 212–1,448):

| # | Call | Model | Input (tokens) | Output incl. thinking | Expected cost |
|---|---|---|---|---|---|
| 1 | S solve | Opus 5.5 | ~100 input | ~1,500 | ~$0.031 |
| 2 | B Phase 1 | Opus 5.5 | ~850 cache write | ~2,000 | ~$0.045 |
| 3 | B Phase 2 | Opus 5.5 | ~2,200 cache write | ~3,600 | ~$0.083 |
| 4 | B Phase 3 | Opus 5.5 | ~2,250 cache write | ~2,800 | ~$0.067 |
| 5 | B Phase 4 | Opus 5.5 | ~2,800 cache write | ~4,000 | ~$0.094 |
| 6 | J verdict | Opus 5.5 | ~1,300 input | ~1,500 | ~$0.035 |
| 7 | T extraction | Haiku 5.5 | ~900 input | ~100 | ~$0.0002 |
| | **Total** | | ~10.4k | ~15.5k | **~$0.36 expected; $0.25–0.70 likely** |

**Worst case under the run's settings** (the guard's own arithmetic, every reply at full
`max_tokens`, S's transcript and every carried B artifact at their caps of 8 KiB, written
without escaping): S ≈ $0.37, B Phase 1 ≈ $0.50, 2 ≈ $0.58, 3 ≈ $0.67, 4 ≈ $0.74, J ≈ $0.42, T
≈ $0.01: **≈ $3.29** (lead's estimate; the A5 test, pricing the requests as built, gives
**$3.023503**, largest reservation $0.630283, B Phase 4). With every carried byte escaped six times (a reply made of `<` only, D62's
padding) it would be ≈ $6.8 (A5 test: $4.870799); the cap stops such a run early.

**Per-run cap: $4.00** (`Q6_CAP`): the guard's run cap and the D43 build budget are
`min(ARC_BUDGET_USD, $4.00)`. The monthly ledger (D18, $200) applies unchanged. A5 makes the
implementer compute the worst case from the run's actual requests in a fake test and print it;
if it exceeds $4.00 the PR says so and the lead revisits the caps before approval.

## The command the user runs (after merge, from the main checkout at `origin/main`)
```sh
git fetch origin && test "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" \
  && test -z "$(git status --porcelain)" \
  && cargo nextest run -p arc-build --all-features --locked --no-run \
  && test "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" \
  && test -z "$(git status --porcelain)" \
  && ANTHROPIC_API_KEY="$(. ./.env; printf %s "$ANTHROPIC_API_KEY")" \
     ARC_LIVE=1 ARC_Q6_SPIKE=1 ARC_BUDGET_USD=4 \
     cargo nextest run -p arc-build --all-features --locked --no-tests=fail \
     --run-ignored only -E 'binary(=e2e_q6_spike)' --no-capture --retries 0
```
Round 1 (security m1–m3, Codex B1/B2) replaced an `env -i` form: this one checks a clean
`origin/main` before and again after the build (round 2 m1), builds before the key is set, takes only the key from `.env` (a subshell sources it
without exporting) as a shell assignment, so it is in no argument list, and keeps the caller's
environment (`ARC_MONTHLY_BUDGET_USD`, `XDG_STATE_HOME`: the same ledger and monthly limit).
The key is in the test process's environment during the run, as with `live-lite`; run it with no
agent sessions active.
It does not go through `scripts/gate` (a parallel tooling slice owns `scripts/`); `--retries 0`
for the same reason as D62 (a retry is a new process, run id and cap). Agents never run it `[none]`: the settings' `ARC_LIVE=1` deny is a
prefix rule and does not match a command that starts with `git fetch`, so the barriers are that
`.env` is unreadable to agents, the key is not in their environment (checked 2026-11-25,
Follow-ups row of M5/04) and CLAUDE.md; the manager's D64 standing approval covers
`scripts/live-lite` only (spec review m1). Expected wall time: 5–15 minutes (six Opus
calls at effort `high`, sequential). Afterwards the fixtures under
`crates/arc-build/tests/fixtures/q6_spike/` are committed in a small PR; the replayed test then
runs in `gate test`.

## Acceptance criteria
- [ ] **A1 Plan.** One run makes, in order, each attempted whatever failed before (a later B
  phase after a failed one, and T without a passed Phase 3, are skipped and reported as such):
  S solves the seed query (free text, `S_SYSTEM`); B's Phases 1–4 chained on **S's actual
  reply** as the transcript (D20), not a fixed one; J judges `live-lite`'s fixed case once
  (committee of one); T extracts the parameters **Phase 3 returned** from the seed query
  (`Builder::extract_parameters`, Stage 2's own path). No Phase 5, no generated code built or
  run, no calibration pairs, no container. At most 7 `complete` calls (the guard reserves once per
  `complete` call; the client's transport retries inside it are not reserved separately, D34).
- [ ] **A2 Opt-in.** The live test is `#[ignore = "live: …"]` in a test binary named
  `e2e_q6_spike`. Order: first, without `ARC_Q6_SPIKE=1` it makes no call, touches no file
  and passes with a printed "skipped" line whatever else is set, so a plain `scripts/gate live`
  neither spends on it nor re-records its fixtures; then it refuses before any call (an error
  naming the variable, never a value) unless `ARC_LIVE=1`, `ANTHROPIC_API_KEY` and a valid
  `ARC_BUDGET_USD` are set; then A7's directory check.
- [ ] **A3 Production models.** The live client is built from a masked environment: only
  `ARC_LIVE`, `ANTHROPIC_API_KEY`, `ARC_HTTP_TIMEOUT_SECS`, `ARC_MONTHLY_BUDGET_USD` and
  `ARC_LEDGER_LOCK_TIMEOUT_SECS` pass through; every `ARC_MODEL_*`, `ARC_EFFORT_*`,
  `ARC_MAX_TOKENS_*`, `ANTHROPIC_BASE_URL`, `ARC_RUN_ID`, `ARC_RECORD` and `ARC_FIXTURES_DIR`
  from the caller is ignored, so every role runs at `RoleConfig::default_for` (models, effort,
  `max_tokens`, B's cache TTL, no fallbacks). Recording is switched on by the test itself into
  the fixed directory of A7. The report names each role's model.
- [ ] **A4 Money.** Every call goes through `LlmClient::complete` (the M2 guard) and every B, J
  and T call also through the D43 build budget; both caps are `min(ARC_BUDGET_USD, $4.00)`, no
  variable raises it, an unset or invalid `ARC_BUDGET_USD` is refused before any call. The
  ledger run id carries a `q6-spike-` prefix and never `live-lite-` (D64's monthly counter must
  not count it).
- [ ] **A5 Worst-case figure.** A fake test (in `gate test`) computes the worst-case spend of the
  plan from the run's actual requests with the assumptions stated in "Cost of one run" (S's reply
  and each carried artifact at its cap, written without escaping, every reply at full
  `max_tokens`, the guard's own `PriceTable::max_cost`), prints it and the largest single
  reservation, and asserts the sum is ≤ `Q6_CAP`. It also prints D62's padded figure (every
  carried byte escaped six times), which exceeds the cap ($4.870799 by the A5 test): accepted, since the guard
  refuses any call that would pass the cap, so such a run stops early and spends at most $4.00
  (spec review m3). The PR quotes both numbers; the handoff repeats them with this spec's expected
  figure.
- [ ] **A6 Fixed run settings.** `max_format_retries` 0 (a reply a host validator refuses is
  reported as invalid with its first problem through `display_safe`; nothing is echoed back);
  `max_reply_bytes` 8 KiB; `max_transcript_bytes` 8 KiB (S's reply above it is reported as
  B's input too large, not sent); everything else `BuilderConfig::default()`.
- [ ] **A7 Recording.** Every exchange is recorded (D50 format, `RecordingTransport`'s secret
  scan) into `crates/arc-build/tests/fixtures/q6_spike/`. The live test refuses before any call
  if that directory exists and is not empty (delete it to re-record), and before any call takes
  ownership of it with an atomically created `.q6-recording` marker, so two starters cannot both
  record and fixtures of two sessions never mix (round 1, Codex M1). A record error fails the run
  after its report is printed. The report of A8, without model text, is also written there as
  `report.txt`, through the same secret scan as the fixtures: a hit refuses the write, fails the
  run and withholds the report from the output too (a fixed diagnostic only; Codex B3).
- [ ] **A8 Report.** Printed at the end of every run, pass or fail, built from `CallRecord`s like
  `live-lite`'s (no model text; stop reasons by known name; errors through `display_safe`):
  (a) one line per call: role, step, served model, input / output / cache read / cache write
  tokens, request bytes, format and schema bytes, D61 d excess, stop reason, reservation, cost,
  and the step's wall time in milliseconds; (b) per-role and run totals, and the guard's
  `RunReport`; (c) **N check**: the largest excess over all structured calls, its call, N
  (`structured_output_tokens`), and a status `ok` (< 80% of N), `close` (80–100%) or `over`
  (> N), per model; (d) **prompt cache**: B's summed cache-write and cache-read tokens, and
  the number of B re-asks (0 under A6); the explanation "reads are possible only on a re-ask"
  is printed only when both the re-asks and the reads are 0, otherwise the numbers alone;
  (e) one outcome line per planned step (pass, schema, invalid, too large, truncated, refused,
  cap, setup, transport, other, skipped) and the tries per step (always 1 here); (f) PASS only if
  every step passed and the plumbing holds as in D62 (every reply carries usage, no charge above
  its reservation, the guard's per-role counts equal the listed calls, no reservation left
  open, no record error).
- [ ] **A9 Replayed counterpart.** A test **not** named `e2e*` (so `gate test` runs it) replays
  the run from `crates/arc-build/tests/fixtures/q6_spike/` with the same role configs and run
  settings, offline and free. If the directory does not exist, or exists and is empty, it
  prints "skipped: no Q6 fixtures yet" and passes; this is the only skip. Otherwise it must hold
  `report.txt`, every planned request must be found (a replay miss fails), and the replayed run
  must reproduce the recorded report's **replay-stable part**: every outcome line (with tries),
  and per call the role, step, served model, the four token counts, request, format and schema
  bytes, excess and stop reason, plus the N-check and prompt-cache lines. Reservations, costs,
  the guard's `RunReport`, the guard-based plumbing checks and wall times are not compared: a
  replay client is free and never reserves or settles (`LlmClient::complete`, `Mode::Free`;
  spec review M1). The plumbing check that applies to a free client (every reply carries usage)
  still holds. Round 1 additions (Codex M2–M4): `report.txt` is read bounded and only as a
  regular file; a recorded report with an outcome replay cannot reproduce (cap, setup, transport)
  is refused as not replayable (a model refusal is a recorded reply and replays); any replay miss
  fails the test on its own, whatever the report says.
- [ ] **A10 Record → replay proof.** A fake test (in `gate test`, no network) runs the whole
  driver against scripted Opus-shaped replies with recording into a temp directory, then runs
  A9's replay over that directory and reproduces its replay-stable part, so the path
  the user's money pays for is proven before it is used. It also proves: A2's skip and refusals;
  A3's masking (a hostile environment with model, effort, max-tokens, base-URL, run-id and
  fixture-dir overrides changes no request); A7's non-empty-directory refusal (zero transport
  calls); A1's chaining (B Phase 1's request carries S's scripted reply, T's request carries
  Phase 3's scripted parameters) and skips; A4's cap clamp.
- [ ] **A11 Runner timeout.** `.config/nextest.toml` gives `binary(=e2e_q6_spike)` the same
  one-hour allowance as `e2e_live_lite`, placed before the `arc-build` package watchdog (first
  match wins).
- [ ] **A12 Docs.** D65 in `docs/ARCHITECTURE.md` (the spike's plan, caps, opt-in, recording
  rule, report, the prompt-cache finding); the handoff `docs/handoffs/M5-06-q6-spike.md` with the
  command, the expected and worst-case figures, and how to read the report.

## Bounds
- Money: the run cap `min(ARC_BUDGET_USD, $4.00)` and the build budget (same value), tested by
  A10's clamp test; the D18 monthly ledger unchanged.
- Carried artifacts and S's transcript: 8 KiB each (A6), tested by A5's figure.
- Wall time: the nextest override (A11, 1 h) plus the client's HTTP timeout per call.
- Fixture size: the replay read cap (D50), unchanged.

## Validation rules for model output
No new rules: S's reply passes if `end_turn` with non-empty text (as `live-lite`); B, J and T
replies go through D61 f and the existing host validators unchanged. A8's report prints no model
text.

## Tests to add first
- `arc-build` tests `q6_spike_fake::*` (names the implementer's): A2, A3, A4, A5, A7, A10.
- `arc-build` test `q6_spike_replay` (A9), skipping until fixtures exist.
- `live_lite_fake` stays green if the driver is shared (no behaviour change to `live-lite`;
  D62's report format is unchanged).

## Platform-specific tests
none

## Out of scope
- Running the spike (the user's go) and committing its fixtures (a follow-up PR after the run).
- Changing B's prompt caching (proposed deferral above), Phase 5, `serve()`, `tracing`.
- A `scripts/gate` level for the spike (tooling owns `scripts/`); calibration pairs (the excess
  on the real structured calls answers D61 d for Opus).
- Re-asks (`max_format_retries` > 0): their spend and echo rules are a build's, not the spike's.

## Alternatives considered
n/a (not a one-way door). Considered and rejected: re-using `scripts/gate live` (it runs every
live test and would re-record); production `max_reply_bytes` 128 KiB (the worst case would be
far above any sensible cap); re-asks on (cost ×3, nothing echoed back is the safer rule).

## Spec review
`reviewer-spec` on `docs/slices/M5/06-q6-spike.md` at `72a15fc28e95890188646d1f98b8b9950bfc268b`:
0 blocker, 1 major, 8 minor
(https://github.com/ofeksp/reasoning-cache/pull/176#issuecomment-7159044600). All fixed in the
next commit: M1 (replay comparison limited to the replay-stable part, A9/A10), m1 (who can run
the command), m2 (`env -i`), m3 (padded figure stated and accepted), m4 (cache minimum sourced,
shared-prefix size measured), m5 (A8 d conditional), m6 (`report.txt` scanned), m7 (empty
directory skips, partial fails), m8 (`complete` calls), m9 (A2 order). No Codex spec review (not a
one-way door).

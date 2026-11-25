# Slice 07: tracing, build summary and the stop rule (M5)

**Branch:** `m5/07-tracing` **Depends on:** none (M5/06 merged, #176; tooling/04 #175 for the
crate assessment)
**Classification:** code; paper semantics or money: yes (money: the stop rule ends a build early
to save spend and decides whether live builds go on; no new paid path); sandbox, generated code,
network, secrets, money or `unsafe`: yes (money as above; secrets: trace output must never carry
the API key; untrusted model text must not reach the terminal through it)
**Reviewers:** tests, rust, security, spec, codex (round 1). Spec review: `reviewer-spec`.
**Size:** about 430 production lines: the per-build summary, stop rule and early stop in
`arc-build` (about 200), spans and events in `arc-build` and `arc-llm` (about 90), `arc-host`
spans (about 20, only if cheap, see A6), the subscriber, flag, environment variable, summary
printing and exit status in `arc-cli` (about 110), workspace dependencies. Tests and docs
excluded.

**One-way door:** no. No WIT, on-disk or manifest format changes, no open decision, no new path
to the API (the early stop only sends less). Trace output is for people and has no stability
promise; the counts that programs act on are data in the build result (A4), not parsed from log
lines.

**Decision:** D66 (`docs/ARCHITECTURE.md`, Decisions), new row.

## Goal
Make a build observable before the first live B build (`docs/PLAN.md`, Post-M4 design review,
roadmap item 3): `tracing` spans per B phase, per Phase 5 function and try, per model call and
per host compile/run, shown only when asked; a per-build summary (tries per function, per-phase
wall times) as data in the build result; and a configurable stop rule (defaults: median tries
> 3, or > 30% of functions failing after 5 tries) that says "stop live builds" when it trips,
and whose failure arm ends a build early once it can no longer pass (manager, 2026-11-25).
Adoption as the crate assessment specifies (`docs/reviews/crate-assessment-2026-11.md`,
"tracing (with tracing-subscriber)").

## Paper reference
n/a for new semantics. Observes §2.2.1 (Phases 1–4; Phase 5's implement → run → judge → fix
loop; root validation Stages 1 and 2) without changing what any phase sends or accepts; the only
behaviour change is the early stop (A6), which ends a build that the stop rule has already
failed. The paper reports build cost (12–84× the source cost, §3.6) but no tries-per-function
figure or stop rule; both are ours (D66).

## Definitions (used by the criteria)
- **Try:** one Phase 5 candidate iteration of one function: one pass of the loop bounded by
  `BuilderConfig::max_function_iterations` (D39). B's format re-asks inside one iteration
  (`max_format_retries`) are not separate tries. A try's **outcome** is one of a closed set:
  `refused` (B's reply did not pass its checks after the re-asks, or the model refused: today
  this ends the function, `implement.rs` maps it through `phase_error`), one per `Stage` of the
  first problem found (`gate`, `build`, `component`, `narration`, `run`, `outputs`, `judge`), or
  `accepted`. A try cut short by anything else (A cap, a transport or host error, cancellation)
  has outcome `interrupted`.
- **Function record:** one per (attempt, planned function id) whose Phase 5 started; its
  **tries** are the iterations entered, including one that was interrupted. Outcome:
  `accepted` (at try k), `failed` (`ImplementError::Exhausted`, including the fixed-payload
  early exit, D52; or ended by a `refused` try), or `interrupted` (ended by anything else: a cost
  or pipeline cap including the wall-time cap, a model transport error, a host fault,
  cancellation). A function reused from the library is `accepted` with its tries counted like
  any other. The root accepted in Phase 5 that then fails root validation stays `accepted`;
  root validation's own result (stage, round) is reported separately in the summary and is not
  part of the rule.
- **Counted functions:** the `accepted` and `failed` records. `interrupted` ones are listed but
  excluded from the rule (they say nothing about whether B writes working code; the caps bound
  them).
- **Failing after N tries:** a counted function that `failed`, or was `accepted` at a try
  greater than N.
- **Failing share (per attempt):** the attempt's functions failing after N tries divided by the
  number of functions its Phase 4 plan has (`plan.order`, including functions not started yet).
  Planned, not started, functions are the denominator so that the share can be judged while the
  attempt runs (A6) and does not jump to 100% when the first helper fails.
- **Median tries:** over the counted functions of all attempts (each (attempt, function) is one
  sample); with an even count, the mean of the two middle values (so 3 and 4 give 3.5, which is
  > 3).

## Acceptance criteria
- [ ] **A1 Dependencies.** `tracing` is a `[workspace.dependencies]` entry with
  `default-features = false, features = ["std", "attributes"]`, a normal dependency of
  `arc-build`, `arc-llm` (and `arc-host` if A7 lands; it adds an edge but no new crate to
  `Cargo.lock`). `tracing-subscriber` is a workspace entry with
  `default-features = false, features = ["fmt", "std"]`, a normal dependency of `arc-cli` only
  (a dev-dependency elsewhere is allowed for tests). No `env-filter`, `ansi`, `json` or other
  feature; `cargo deny` passes; machete finds nothing unused.
- [ ] **A2 Subscriber off unless asked.** `arc` installs no subscriber and prints no trace
  output unless `arc build --trace <level>` is given or `ARC_TRACE=<level>` is set (the flag wins
  when both are; `ARC_TRACE` applies to every `arc` subcommand that runs a build, today only
  `build`). `<level>` is one of `error`, `warn`, `info`, `debug`, `trace` (lowercase). An
  invalid flag value is a usage error (exit 2); an invalid `ARC_TRACE` is an environment error
  naming the variable, not its value (exit 1, as D53's environment rule); an empty `ARC_TRACE`
  counts as unset. Output goes to stderr only, never stdout, without ANSI colour. Only events
  and spans whose target is one of the workspace's own crates (`arc_*`) are shown at the chosen
  level; dependencies' events (hyper, reqwest, h2, wasmtime, cranelift) are never shown at any
  level. Each span's close line carries its busy and idle time (the per-phase timing in the
  trail comes from the subscriber, not our own timing code).
- [ ] **A3 What is traced.** With tracing on at `info` or below, a build emits at least:
  one span for the whole build and one per attempt (field `attempt`); one span per Phase 1–4
  (named for the phase); one span per Phase 5 function (fields `attempt`, `function` = the
  planned function id) with one event per try (fields `try`, `outcome` from the closed set in
  "Try"); one span for root validation with Stage 1 and each Stage 2 round (field `round`)
  inside it; one span for the save; one event when the early stop (A6) ends a build. Every
  `LlmClient::complete` call (live, replay or fake) has a span with `role`, `model`,
  `structured` (bool) and, when it ends, `outcome` (`ok` or a fixed name per error variant),
  `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `retries`,
  `cost_micro_usd` and `ms`, beside the existing call log (which is unchanged). Spans that live
  across an `.await` are attached to the future, never held by an entered guard across an await.
- [ ] **A4 Build summary as data.** Every `BuildOutcome` and every `BuildFailure` carries a
  summary (always present, not optional). It holds: one function record per started (attempt,
  function) with its outcome, tries and the outcome of each try; wall time in milliseconds of the
  whole build, of each attempt, of each Phase 1–4 per attempt, of each Phase 5 function, of root
  validation (with its last stage and round reached) and of the save (a phase not reached is
  absent, not zero); and the stop-rule verdict (A5). A failure before any model call (the
  refusals before the store lock, D46 d) carries an empty summary (no records, total time, and
  the "nothing to judge" verdict). Records survive every way a build ends, including the
  wall-time cap that drops the running pipeline (the function in progress then appears as
  `interrupted` with the tries it entered). Wall times come from a monotonic clock. The summary
  holds ids, counts, enums and durations only.
- [ ] **A5 Stop rule (end of build).** `BuilderConfig` gains a stop-rule setting with three
  values: median tries limit (default 3), tries limit N for "failing" (default 5), failing share
  limit in percent (default 30). Config validation refuses a median limit of 0, an N of 0 and a
  share above 100 (a `ConfigError`, nothing sent), like the other builder settings; an N above
  `max_function_iterations` is allowed (then only `failed` functions count as failing) and
  documented. The verdict is `stop` with every tripped reason when the median tries is strictly
  above its limit, or any attempt's failing share is strictly above its limit; otherwise
  `continue`. With no counted function the verdict is `continue` with a "nothing to judge"
  note. The verdict is computed for every build (A4), live or replayed, and never changes what a
  saved build saved.
- [ ] **A6 Early stop (failure arm only; manager, 2026-11-25).** As soon as an attempt's count
  of functions failing after N tries, divided by that attempt's planned function count, is
  strictly above the failing share limit, the build ends there: no further B, J, T or primitive
  call and no candidate build is started, no further attempt starts (this check comes before
  D52 h's retry), nothing is saved, and the build returns a failure that names the stop rule
  (a distinct error, not a cap or phase error) with its summary (verdict `stop`). The median arm
  is judged only at the end of the build. A function that becomes failing because it was
  accepted at a try above N counts at that moment (the build may stop although that function was
  accepted). The early stop applies to live and replayed builds alike.
- [ ] **A7 Host spans (only if cheap).** If it fits in about 20 lines: a span per candidate
  compile (including the compile watchdog's wait) and per component run in `arc-host`, with ids,
  durations and outcome kinds only. If not, the lead records it as a follow-up; A3 still holds
  through the `arc-build` spans that wrap these calls.
- [ ] **A8 `arc build` prints the summary and exits by the verdict.** After every build that
  reached a model call, `arc build` prints the summary to stderr whether or not tracing is on:
  one line per function record (attempt, function id, outcome, tries), the phase wall times, and
  the verdict with its reasons and the limits used. When the verdict is `stop`, it also prints
  that live builds should stop and B's prompt (or the agentic-B proposal) be revisited
  (`docs/PLAN.md` roadmap item 3). Exit status, first match wins: 130 after a signal (unchanged);
  **3** for an early stop (A6); 1 for any other failure, including one whose end-of-build verdict
  is `stop` and a recording error after the save (unchanged); **3** for a saved cache whose
  verdict is `stop` (the cache stays saved, stdout's outcome line is unchanged); 0 otherwise.
  The D53 messages are otherwise unchanged.
- [ ] **A9 No secrets or model text in trace output or the summary.** At every level, neither
  contains an API key, prompt or system-prompt text, model reply text (including thinking),
  source code, a J critique, a function description, or query, transcript or golden text:
  fields are ids, counts, durations, booleans and enums only, so no field needs escaping. The
  function id is the only model-chosen string allowed, as Phase 4 validated it (`[a-z][a-z0-9_]*`,
  at most `MAX_ID_BYTES`, `validate.rs`). Model names come from the role configuration. Error
  kinds are fixed names, never an error's `Display` (which can carry model text). Event messages
  are fixed strings.
- [ ] **A10 Docs.** D66 recorded in `docs/ARCHITECTURE.md` (spans and levels, `--trace` and
  `ARC_TRACE`, the summary, the stop rule's definitions and defaults, the early stop and its
  scope, the exit statuses); the CLI usage text mentions `--trace` / `ARC_TRACE`; `docs/PLAN.md`
  is the manager's.

## Bounds
- Trace output volume: not capped by the program. Bounded by the build's own caps (D52 e: B, J
  and T call counts, candidate builds, wall time), since every event is one per call, try, phase
  or round. Off by default. Tested by A2's "no output unless asked" test.
- The summary's records: bounded by `build_attempts` (≤ 3) × `BuilderConfig::max_functions`
  (default 32) function records, each with at most `max_function_iterations` try outcomes.
  Tested by a test that the record count equals the started functions.

## Validation rules for model output
n/a: the slice parses no model output. The one model-chosen string it emits (the function id)
is already validated by Phase 4 (D37 and `validate.rs`).

## Tests to add first
Mutation-confirmed by default (`scripts/mutants`). Names are suggestions; behaviour is binding.
Span-capture tests use a scoped test-only subscriber (not a global one) on the test's own
runtime; the mechanism is the implementer's.
- `arc-build` stop rule, unit: the median (odd, even, the 3/4 → 3.5 case); the failing share at
  exactly 30% (continue) and just above (stop), with planned-but-unstarted functions in the
  denominator; `failed` (exhausted and refused) counted as failing; `accepted` at try 6 with
  N = 5 failing and at try 5 not; `interrupted` excluded; no counted functions → continue; both
  reasons reported when both trip; config validation of the three refusals.
- `arc-build` early stop, on fake clients: a plan of 3 functions with N = 1 where the first
  function is accepted at try 2 stops the build before any call for the second function (the
  fake client's call count proves it), nothing is saved, the failure names the stop rule and
  carries the summary; a 4-function plan where 1 fails (25%) runs on;
  with `build_attempts = 2` an exhausted function that trips the share starts no second attempt.
- `arc-build` build summary, on fake clients: a build where one helper is accepted at try 1 and
  the root at try 3 reports exactly those records, their try outcomes and `continue`; a cap that
  ends a function mid-loop gives `interrupted`; the wall-time cap keeps the records; a Phase 1–4
  error carries times for the phases reached only; two attempts give per-attempt records; a
  pre-lock refusal carries the empty summary.
- `arc-build` spans, with a capturing subscriber: the span tree of one fake build has the A3
  spans with their fields; the per-try events carry `try` and `outcome`.
- `arc-llm`: a `complete` span carries role, model, structured and, at the end, tokens, retries,
  cost and outcome, for a fake paid call and for a refused one.
- **Secrets (A9):** a fake paid client whose API key, prompts, replies (text and thinking) and
  J critique are distinct sentinels, captured at `trace` level over a whole fake build: no
  sentinel appears in the captured output or in the summary's `Display`.
- `arc-cli`: no `--trace` and no `ARC_TRACE` → stderr has no trace lines (replayed build);
  `--trace info` → stderr has the build and phase span close lines with their busy time, stdout
  unchanged; `ARC_TRACE=debug` alone works; `--trace` beats `ARC_TRACE`; `--trace loud` exits 2;
  `ARC_TRACE=loud` exits 1 naming `ARC_TRACE` but not `loud`; a sentinel `ANTHROPIC_API_KEY`
  and the input files' text never appear on stderr at `--trace trace`; the summary is printed on
  a replayed build; the exit status order of A8 by a unit test of the status choice (the CLI has
  no flag that changes the builder config, so a replayed e2e that trips the rule is optional).

## Platform-specific tests
none (no signals, rlimits or `/proc`; the stderr tests behave the same on Linux and macOS).

## Out of scope
- A persistent marker that refuses the next live build after a `stop` (manager, 2026-11-25:
  the manager and user decide whether to run more builds).
- Stopping early on the median arm (it can only be known at the end).
- JSON trace output, OpenTelemetry, log files: stderr text only.
- Tracing in `serve()` / IS1–IS4 (M5/08 adds those paths; it adopts the same spans).
- Changing the Q6 spike or `live-lite` reports (they keep their own per-call `ms=`).
- Any change to prompts, replies, fixture keys or what a build sends, other than sending less
  after an early stop.

## Alternatives considered
Not a one-way door, so no drafts. Choices recorded for review:
- **What "stop live builds" does.** The lead's spec proposed (a) a verdict, printed summary and
  exit status 3 only, with (b) a persistent marker and (c) a mid-build abort as alternatives.
  The manager (2026-11-25) kept (a), rejected (b), and asked for (c) on the failure arm only:
  spending on a build that can no longer pass the rule is what the rule exists to prevent. The
  median arm stays end-of-build.
- **Denominator of the failing share:** the attempt's planned functions (Phase 4), not the
  started ones: the early stop needs a denominator known from the start, and with started
  functions a first failing helper would always read 100%.
- **Interrupted functions** are excluded rather than counted as failing: a cap or transport
  error says nothing about whether B writes working code, and counting them would make the rule
  trip on infrastructure faults. A `refused` try (B's reply failing its checks) is B's failure
  and counts.

## Spec review
`docs/slices/M5/07-tracing.md` at 9ffcac4838cda7cf9d0ac7559f9755fe9de40512, `reviewer-spec`:
0 blockers, 3 majors, 8 minors (https://github.com/ofeksp/reasoning-cache/pull/180#issuecomment-7164402217).
All fixed in this revision: M1 (a refused reply ends the function and is now `failed`, the try
outcome set names every `Stage`); M2 (attempt scope, the per-attempt failing share over planned
functions, the root after `RootFailed`); M3 (the summary is always present, empty for pre-lock
refusals); minors: exit status precedence, the exit-3 test mechanism, tries of interrupted
records and the wall-time drop, fixed error-kind names, A7's premise (a new edge, no new crate),
scoped test subscribers, which subcommands read `ARC_TRACE` and field formatting, the median-0
and N-above-iterations validation. The manager's early-stop instruction (A6) was added in the
same revision.

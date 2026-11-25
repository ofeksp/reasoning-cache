# Slice 07: tracing, build summary and the stop rule (M5)

**Branch:** `m5/07-tracing` **Depends on:** none (M5/06 merged, #176; tooling/04 #175 for the
crate assessment)
**Classification:** code; paper semantics or money: yes (money: the stop rule decides whether
live builds go on; no new paid path); sandbox, generated code, network, secrets, money or
`unsafe`: yes (secrets: trace output must never carry the API key; untrusted model text must
not reach the terminal through it)
**Reviewers:** tests, rust, security, spec, codex (round 1). Spec review: `reviewer-spec`.
**Size:** about 400 production lines: the per-build summary and stop rule in `arc-build`
(about 170), spans and events in `arc-build` and `arc-llm` (about 90), `arc-host` spans (about
20, only if cheap, see A6), the subscriber, flag, environment variable, summary printing and
exit status in `arc-cli` (about 110), workspace dependencies. Tests and docs excluded.

**One-way door:** no. No WIT, on-disk or manifest format changes, no open decision, no new path
to the API. Trace output is for people and has no stability promise; the counts that programs
act on are data in the build result (A4), not parsed from log lines.

**Decision:** D66 (`docs/ARCHITECTURE.md`, Decisions), new row.

## Goal
Make a build observable before the first live B build (`docs/PLAN.md`, Post-M4 design review,
roadmap item 3): `tracing` spans per B phase, per Phase 5 function and try, per model call and
per host compile/run, shown only when asked; a per-build summary (tries per function, per-phase
wall times) as data in the build result; and a configurable stop rule (defaults: median tries
> 3, or > 30% of functions failing after 5 tries) that says "stop live builds" when it trips.
Adoption as the crate assessment specifies (`docs/reviews/crate-assessment-2026-11.md`,
"tracing (with tracing-subscriber)").

## Paper reference
n/a for new semantics. Observes §2.2.1 (Phases 1–4; Phase 5's implement → run → judge → fix
loop; root validation Stages 1 and 2) without changing what any phase sends or accepts. The
paper reports build cost (12–84× the source cost, §3.6) but no tries-per-function figure or
stop rule; both are ours (D66).

## Definitions (used by the criteria)
- **Try:** one Phase 5 candidate iteration of one function: one pass of the loop bounded by
  `BuilderConfig::max_function_iterations` (D39), whatever its outcome (reply refused after its
  format re-asks, build failed, narration check failed, run failed, judge failed, accepted). B's
  format re-asks inside one iteration (`max_format_retries`) are not separate tries.
- **Function record:** one per (attempt, planned function id) whose Phase 5 started. Outcome:
  `accepted` (at try k), `exhausted` (`ImplementError::Exhausted`, including the fixed-payload
  early exit, D52), or `interrupted` (Phase 5 for it ended by anything else: a cost or pipeline
  cap, a model, transport or host error, cancellation). A function reused from the library is
  `accepted` with its tries counted like any other.
- **Counted functions:** the `accepted` and `exhausted` records. `interrupted` ones are listed
  but excluded from the rule (they say nothing about B's code quality; the caps bound them).
- **Failing after N tries:** a counted function that was `exhausted`, or `accepted` at a try
  greater than N.
- **Median tries:** over counted functions; with an even count, the mean of the two middle
  values (so 3 and 4 give 3.5, which is > 3).

## Acceptance criteria
- [ ] **A1 Dependencies.** `tracing` is a `[workspace.dependencies]` entry with
  `default-features = false, features = ["std", "attributes"]`, used by `arc-build`, `arc-llm`
  (and `arc-host` if A6 lands). `tracing-subscriber` is a workspace entry with
  `default-features = false, features = ["fmt", "std"]`, a normal dependency of `arc-cli` only
  (a dev-dependency elsewhere is allowed for tests). No `env-filter`, `ansi`, `json` or other
  feature; `cargo deny` passes; machete finds nothing unused.
- [ ] **A2 Subscriber off unless asked.** `arc` installs no subscriber and prints no trace
  output unless `arc build --trace <level>` is given or `ARC_TRACE=<level>` is set (the flag wins
  when both are). `<level>` is one of `error`, `warn`, `info`, `debug`, `trace`
  (case-sensitive, lowercase). An invalid flag value is a usage error (exit 2); an invalid
  `ARC_TRACE` is an environment error naming the variable, not its value (exit 1, as D53's
  environment rule); an empty `ARC_TRACE` counts as unset. Output goes to stderr only, never
  stdout, without ANSI colour. Only events and spans whose target is one of the workspace's own
  crates (`arc_*`) are shown at the chosen level; dependencies' events (hyper, reqwest, h2,
  wasmtime, cranelift) are never shown at any level. Each span's close line carries its busy and
  idle time (the per-phase timing in the trail, from the subscriber, not our own timing code).
- [ ] **A3 What is traced.** With tracing on at `info` or below, a build emits at least:
  one span for the whole build and one per attempt (field `attempt`); one span per Phase 1–4
  (named for the phase); one span per Phase 5 function (fields `attempt`, `function` = the
  planned function id) with one event per try (fields `try`, `outcome` from the closed set in
  "Try" above); one span for root validation with Stage 1 and each Stage 2 round (field `round`)
  inside it; one span for the save. Every `LlmClient::complete` call (live, replay or fake)
  has a span with `role`, `model`, `structured` (bool) and, when it ends, `outcome` (ok or the
  error's kind), `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`,
  `retries`, `cost_micro_usd` and `ms`, at `info` or below, beside the existing call log (which
  is unchanged). Spans that live across an `.await` are attached to the future, never held by an
  entered guard across an await.
- [ ] **A4 Build summary as data.** `BuildOutcome` and `BuildFailure` both carry a summary
  with: one function record per started (attempt, function) with its outcome and tries; wall
  time in milliseconds of the whole build, of each attempt, of each Phase 1–4 per attempt, of
  each Phase 5 function, of root validation and of the save (a phase not reached is absent, not
  zero); and the stop-rule verdict (A5). It is filled for every failure that happens after the
  store directory is locked (the same set of failures that carry `usage` today), including a cap,
  a phase error and `RootFailed`. Wall times come from a monotonic clock. The summary holds ids,
  counts, enums and durations only.
- [ ] **A5 Stop rule.** `BuilderConfig` gains a stop-rule setting with three values: median
  tries limit (default 3), tries limit for "failing" (default 5), failing share limit in percent
  (default 30). Config validation refuses a tries limit of 0 for "failing" and a share above 100
  (a `ConfigError`, nothing sent), like the other builder settings. The verdict is `stop` with
  every tripped reason when median tries is strictly above its limit, or the share of counted
  functions failing after N tries is strictly above its limit; otherwise `continue`. With no
  counted function the verdict is `continue` with a note that there was nothing to judge. The
  verdict is computed for every build that carries a summary (A4), live or replayed. The rule
  never stops or changes a build in progress and never changes what is saved.
- [ ] **A6 Host spans (only if cheap).** If `arc-host` can take `tracing` without a new crate
  in its tree (the assessment says it is already there) and in about 20 lines: a span per
  candidate compile (including the compile watchdog's wait) and per component run, with ids,
  durations and outcome kinds only. If not cheap, the lead records it as a follow-up; A3 still
  holds through the `arc-build` spans that wrap these calls.
- [ ] **A7 `arc build` prints the summary.** After every build that has a summary, `arc build`
  prints it to stderr whether or not tracing is on: one line per function record (attempt,
  function id, outcome, tries), the phase wall times, and the verdict with its reasons and the
  limits used. When the verdict is `stop`, it also prints that live builds should stop and B's
  prompt (or the agentic-B proposal) be revisited (`docs/PLAN.md` roadmap item 3). A build that
  saved its cache and tripped the rule exits with status **3** (new; the cache stays saved and
  stdout's outcome line is unchanged); a failed build keeps its current status (1, or 130 after
  a signal) whatever the verdict. The existing stdout outcome line and the D53 messages are
  otherwise unchanged.
- [ ] **A8 No secrets or model text in trace output.** At every level, trace output and the
  summary contain no API key, no prompt or system-prompt text, no model reply text (including
  thinking), no source code, no J critique and no function description or query, transcript or
  golden text: fields are ids, counts, durations, booleans and enums only. Function ids are
  Phase 4's validated ids (`[a-z][a-z0-9_]*`, D37/validate.rs), the only model-chosen strings
  allowed in a field. Model names come from the role configuration. Error kinds are fixed
  names, never an error's `Display` (which can carry model text).
- [ ] **A9 Docs.** D66 recorded in `docs/ARCHITECTURE.md` (spans and levels, `--trace` and
  `ARC_TRACE`, the summary, the stop rule's definitions and defaults, exit status 3, why the
  rule never stops a build in progress); `CLAUDE.md` or the CLI usage text mentions `--trace` /
  `ARC_TRACE`; `docs/PLAN.md` is the manager's.

## Bounds
- Trace output volume: not capped by the program. Bounded by the build's own caps (D52 e: B, J
  and T call counts, candidate builds, wall time), since every event is one per call, try, phase
  or round. Off by default. Tested by A2's "no output unless asked" test.
- The summary's function records: bounded by `build_attempts` (≤ 3) × the plan's function count
  (`BuilderConfig::max_functions`, default 32). Tested by a test that the record count equals the
  started functions.

## Validation rules for model output
n/a: the slice parses no model output. The one model-chosen string it emits (the function id)
is already validated by Phase 4 (D37 and `validate.rs`, `[a-z][a-z0-9_]*`, at most
`MAX_ID_BYTES`).

## Tests to add first
Mutation-confirmed by default (`scripts/mutants`). Names are suggestions; behaviour is binding.
- `arc-build` stop rule, unit: the median (odd, even, the 3/4 → 3.5 case), the failing share at
  exactly 30% (continue) and just above (stop), `exhausted` counted as failing, `accepted` at
  try 6 with limit 5 counted as failing and at try 5 not, `interrupted` excluded, no counted
  functions → continue, both reasons reported when both trip, config validation of 0 and >100.
- `arc-build` build summary, on fake clients: a build where one helper is accepted at try 1 and
  the root at try 3 reports exactly those records and `continue`; a build whose function
  exhausts carries the records and the verdict on its `BuildFailure`; a cap that ends a
  function mid-loop gives `interrupted`; a phase-1–4 error carries phase times for the phases
  reached only; two attempts give per-attempt records.
- `arc-build` spans, with a capturing subscriber (test-only): the span tree of one fake build
  has the A3 spans with their fields; the per-try events carry `try` and `outcome`.
- `arc-llm`: a `complete` span carries role, model, structured and, at the end, tokens, retries,
  cost and outcome, for a fake paid call and for a refused one.
- **Secrets (A8):** a fake paid client whose API key, prompts, replies (text and thinking) and
  J critique are distinct sentinels, captured at `trace` level over a whole fake build: no
  sentinel appears anywhere in the captured output or in the printed summary.
- `arc-cli`: no `--trace` and no `ARC_TRACE` → stderr has no trace lines (replayed build);
  `--trace info` → stderr has the build and phase span close lines with `time.busy`, stdout
  unchanged; `ARC_TRACE=debug` alone works; `--trace` beats `ARC_TRACE`; `--trace loud` exits 2;
  `ARC_TRACE=loud` exits 1 naming `ARC_TRACE` but not `loud`; a sentinel `ANTHROPIC_API_KEY`
  and the input files' text never appear on stderr at `--trace trace`; the summary is printed on
  a replayed build; a replayed build that trips the rule (test config or fixture with enough
  tries, implementer's choice of mechanism) exits 3 with the cache saved.

## Platform-specific tests
none (no signals, rlimits or `/proc`; the stderr tests behave the same on Linux and macOS).

## Out of scope
- Stopping a build in progress when the rule trips (the D43 cost cap and D52 caps bound a
  running build), and a persistent marker that refuses the next live build after a `stop`
  (see Alternatives; the manager and user decide each live build today).
- JSON trace output, OpenTelemetry, log files: stderr text only.
- Tracing in `serve()` / IS1–IS4 (M5/08 adds those paths; it adopts the same spans).
- Changing the Q6 spike or `live-lite` reports (they keep their own per-call `ms=`).
- Any change to prompts, replies, fixture keys or what a build sends.

## Alternatives considered
Not a one-way door, so no drafts. Choices the lead made, recorded for review:
- **What "stop live builds" does.** (a) Chosen: a verdict in the build result, printed, and exit
  status 3 for a saved cache that tripped it; the person or manager who started the live build
  stops. (b) A persistent marker in the state directory that makes the next live `arc build`
  refuse until removed: stronger, but a new on-disk state and a new refusal path; worth it only
  if live builds start running unattended. (c) Abort the running build as soon as the rule is
  sure to trip: saves at most one build's remaining spend, already capped by D43 ($10) and the
  D52 caps, and makes the rule change the build's outcome. (b) and (c) are left to the manager
  to request.
- **Interrupted functions** are excluded rather than counted as failing: a cap or transport
  error says nothing about whether B writes working code, and counting them would make the rule
  trip on infrastructure faults.

## Spec review
<filled after the reviewer-spec run>

# Slice 11: Phase 5 prompt fixes from the first live builds (M5)

**Branch:** `m5/11-phase5-prompt` **Depends on:** none (main at 9d16a93)
**Classification:** code; paper semantics or money: yes (B's prompt for §2.2.1 Phase 5; what B's
requests pay for prompt caching); sandbox, generated code, network, secrets, money or `unsafe`:
no (the prompt shapes generated code, but no gate, host limit or budget rule changes)
**Reviewers:** spec, tests, rust, codex (manager's brief)
**Size:** about 150-250 production lines (one prompt section and its source of truth, a request
layout change, a feedback filter); the tests are larger. Fits one implementer.

**One-way door:** no

## Goal
Make B's first Phase 5 try on a root function compile and pass the narration check, and stop
paying the cache-write premium on B's requests for bytes that are never read back.

## Evidence (manager's live runs, 2026-11-27)
Three live `arc build`s on main (Q6 "Maya apples" seed, Opus 5.5 B), logs and recorded fixtures
in `/private/tmp/claude-501/live-maya-{1,2,3}/` (not committed; scanned: nothing key-shaped).
All passed root validation on attempt 1 for $0.31-0.40; leaf functions passed in one try; the
root (the one that calls the others) took 3-4 tries every time.
- **Compile errors (all on reading a callee's outputs).** `Outputs::get` is the raw WIT binding:
  `Result<Option<String>, HostError>`, where the `String` is JSON text. B wrote
  `.get(d).ok_or_else(..)` (E0599, treating the `Result` as an `Option`),
  `.get(d)?` (E0277: no `From<HostError> for String`), and
  `let v: Option<Value> = .get(d).map_err(..)?` (E0308: JSON text, not a `Value`). The prompt
  today says only "returns its Outputs (outputs.get(description) or outputs.load(query))", and
  `docs/caches/README.md` lists `get(description)` without types.
- **Build feedback noise.** Each build-failure feedback message (2.6-4.1 KB) starts with about 33
  `Compiling <crate> vX` lines before the first diagnostic.
- **The narration failure is the static check, not J.** All three root narration failures are
  `{stage: "narration"}` from `narration::check` (D38 c), e.g. "3 narrate call(s) for 6 decision
  points; at least 4 needed". Every J verdict on the roots was a pass. The prompt today says
  "at least one narrate call, more for branches and loops"; the real rule (D38 c) is
  `sites ≥ 1 + decision_points / branches_per_narration` (default 2), where each `if`, `else if`,
  `while`, `for`, `loop` and each `match` arm beyond the first is a decision point and each
  `narrate` call site counts once (a call inside a loop is one site).
- **Prompt caching.** B's role config sets the request's top-level `cache_control` (automatic
  caching, `arc-llm` `RoleConfig::cache_ttl`), which puts the breakpoint on the last block: the
  whole request, including the function-specific data message, is written to the cache
  (`input_tokens=4`, `cache_write_tokens` 1.6k-6.6k per Phase 5 call, 0.7k-2.7k per Phase 1-4
  call) and never read (`cache_read_tokens=0` on every call). Every Phase 5 try is a fresh
  single-message request (`previous` and `feedback` are in the data), so only the system prompt
  is shared across tries and functions. Phase 5's system prompt is 3,528 characters today (about
  800 tokens), over Opus 5.5's 512-token cache minimum; Phases 1-4 each send a different system
  prompt once per build attempt, so nothing they write can be read back (the open Follow-up row
  "B's prompt cache in analysis Phases 1-4" reached the same conclusion).

## Paper reference
§2.2.1 Phase 5 (implementation with the guest SDK, narration "commensurate with the function's
control-flow complexity"); §2.1 primitives (`load`, `store`, `do`, `narrate`). D38 c (narration
rule), D39 (Phase 5 loop and feedback), D26 (guest SDK, JSON text across the boundary).

## Acceptance criteria
- [ ] **A1 API reference.** B's Phase 5 system prompt contains an `arc_guest` reference that
  gives, as Rust signatures with their exact types: `load`, `store`, `narrate`, `call`; the
  fields of `Entry`; the methods of `Outputs` (`get`, `load`, `to_json`) with their real return
  types, saying that their `String`s are JSON text to parse with `serde_json`; the fields of
  `Loaded`; `Error` and `HostError`; and which error types `?` converts into `run`'s `String`
  error (the helpers' `Error` does; a bare `HostError` from an `Outputs` method does not, and the
  reference says how to convert it). The model- and tool-backed `host::` primitives stay out of
  it (the prompt does not offer them today; unchanged).
- [ ] **A2 The reference cannot drift.** A test fails when any signature or type the reference
  states differs from `guests/arc-guest/src/lib.rs` or the `outputs` resource and `loaded`
  record in `wit/arc-cache.wit`. The reference is committed text, and the test reads the
  signatures from both sources (owning the WIT-to-Rust type mapping for `outputs`, `loaded` and
  `host-error`) and compares, so a hand-made mutant of one signature in either source, with the
  reference unchanged, fails it (spec review: a reference generated at build time would change
  with the mutant and prove nothing).
- [ ] **A3 A worked example.** The reference includes one short, complete root-style function
  that calls a callee, reads one output with `get` (handling both the missing output and a host
  error), parses it, narrates and stores a result. A test builds that exact text as a candidate
  with the same source gate and guest build Phase 5 uses, finds it passes the narration check
  under the default config, and runs it under the host with a callee, getting the stored value.
- [ ] **A4 Narration rule stated exactly.** The Phase 5 prompt states the narration rule D38 c
  enforces, with the configured `branches_per_narration` value (what a decision point is, that
  each call site counts once, that only `run` and the functions it reaches count, that
  `narrate("")` does not count, the formula). A test fails if the stated number differs from the
  config the build uses. The prompt for a given config is the same bytes for every function and
  try (A5 depends on it).
- [ ] **A5 Cache layout.** For every B Phase 5 request of a build: the system prompt (preamble,
  task, reference) is byte-identical across tries and functions, and is the only content with a
  cache breakpoint; the data message and re-ask turns carry none, and the request asks for no
  automatic (top-level) caching. The breakpoint's TTL is B's configured `cache_ttl` (default 5
  minutes); with `cache_ttl` unset, no B request carries any breakpoint. B's Phase 1-4 requests
  ask for no caching at all. Tests on the serialized requests (fake or recording transport) show
  all three. J, T and S requests are unchanged. `crates/arc-llm/src/client.rs`'s module doc on
  caching (line 10) goes stale; it is a #245 file, so the lead fixes it after #245 merges or
  records a follow-up, and the implementer leaves it alone.
- [ ] **A6 Estimated from the recorded usage.** The PR states, from the three live runs' logged
  usage, the expected per-build change in B's input cost under A5 (writes before and after,
  reads after, at the `arc-llm` pricing table's Opus 5.5 rates), and states the system prompt's
  size in tokens as counted offline or estimated with the method named (no paid call). It is an
  estimate: the reads are confirmed only by the manager's live comparison after the merge.
- [ ] **A7 Build feedback without progress lines.** A `{stage: "build"}` feedback message drops
  cargo's status lines: a line that, after leading whitespace and an optional leading `…` (the
  truncation mark the guest build puts before a log tail), starts with one of `Compiling`,
  `Checking`, `Downloading`, `Downloaded`, `Updating`, `Locking`, `Adding`, `Blocking`, `Fresh`
  or `Finished` followed by a space (closed list). Every other line (`error`, `warning`, `-->`,
  the source excerpt, `= note`/`help`) is kept, in order; the message stays within the existing
  feedback cap. Tested on a captured cargo output of the live runs' shape, including one whose
  first line is a `…`-prefixed status line.
- [ ] **A8 Docs.** `docs/caches/README.md`'s SDK table matches the reference (exact types of
  `call`'s result and the `Outputs` methods). One new decision row **D70** in
  `docs/ARCHITECTURE.md`: the reference and its source of truth, the stated narration rule, the
  B cache layout (A5) and the feedback filter.
- [ ] **A9 Fixtures.** Every committed replay fixture whose recorded request changes is either
  regenerated (scripted fixtures, with the documented free commands) or, for real recordings,
  deleted so its test skips, as 08b did (D65 pattern). The PR and handoff list each affected
  fixture set and give the manager the exact re-record commands and caps. Known from the spec
  review: removing B's top-level `cache_control` changes every B request, so the scripted
  `crates/arc-cli/tests/fixtures/build` set and the real `crates/arc-build/tests/fixtures/q6_spike`
  recording are both affected. Regenerating the `arc-cli` set must not edit the #245 files
  (`crates/arc-cli/tests/e2e_build_cli.rs` and the other `arc-cli` sources); if it needs to, the
  implementer stops and tells the lead.

## Bounds
- The reference adds to every Phase 5 request: bounded by being a fixed text (A2's test keeps it
  equal to the source; no size grows with input). The PR states its size in characters.

## Validation rules for model output
n/a: no new parsing of model output. B's replies go through the existing Phase 5 checks.

## Tests to add first
Names are indicative; the implementer picks the modules.
- `arc_build::prompts::tests::api_reference_matches_guest_sdk` (A2): mutation-confirmed.
- `arc_build::implement::tests::reference_example_builds_narrates_and_runs` (A3).
- `arc_build::prompts::tests::narration_rule_states_configured_ratio` (A4).
- `arc_build::implement::tests::phase5_system_prompt_is_cached_and_stable` and
  `arc_build::phases::tests::analysis_requests_ask_for_no_cache` (A5).
- `arc_build::implement::tests::build_feedback_drops_progress_lines` (A7).

## Platform-specific tests
none (the guest build in A3 uses the existing local toolchain path the other `arc-build` guest
tests use).

## Out of scope
- New `arc_guest` helpers (e.g. a `get` that returns a parsed `Value` with the SDK `Error`).
  It would remove the error class at the source, but the brief limits `guests/arc-guest` to
  generating the reference; reported to the manager as an option.
- Changing the narration rule or its default, J's prompt, Phases 1-4 prompts, `arc-llm`'s
  default `RoleConfig` beyond what A5 needs, and any re-recording (paid; the manager's).
- Files PR #245 touches (`crates/arc-build/src/driver.rs`, `driver/tests*`,
  `crates/arc-llm/src/client.rs`, `scan.rs`, `crates/arc-cli/**` sources and tests): if A5 or A9
  needs one of them, stop and tell the lead.
- Hardening (freeze, 2026-11-27): findings go to "After MVP (hardening freeze)".

## Alternatives considered
n/a (not a one-way door). Considered for A5: keeping automatic caching and adding an explicit
system breakpoint (the automatic one would still write each try's unique data, which no later
request reads); a 1-hour TTL (a build's Phase 5 calls are seconds apart, so 5 minutes suffices
at the lower write price).

## Spec review
`reviewer-spec` on `docs/slices/M5/11-phase5-prompt.md` at
97f4407ef690c4544aa83159198e35db0a6f5b40: 0 blockers, 1 major, 6 minors
(https://github.com/ofeksp/reasoning-cache/pull/246#issuecomment-7216199927); Evidence section
confirmed against the code. Changed: A2 now requires committed reference text compared with
both sources (major); A5 names the breakpoint's TTL source and the stale `client.rs` doc; A7's
status-line list is closed and covers the `…` mark; A4 adds reachability and `narrate("")`; A6
is an estimate; A9 names both affected fixture sets. No Codex spec review (not a one-way door).

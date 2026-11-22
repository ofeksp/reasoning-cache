# Slice 03b: Phase 5 completion: J in the loop, reuse search, registration (M4)

**Branch:** `m4/03b-judge-reuse-register` **Depends on:** 03a (main at fbe8774)
**Classification:** code; paper semantics: yes (§2.2.1 Phase 5); sandbox, generated code,
network, secrets, money or `unsafe`: yes (model-written source and J's critiques are fed back to
the paid B; an existing component is re-dispatched; new paid J calls in the loop)
**Reviewers:** tests, rust, security, spec
**Size:** about 400 production lines, excluding tests and docs (prompt text counts). The
README's 03b is split again: **03b** (this: J verdict in the loop, registry reuse search,
registration of the accepted function) and **03c** (per-build cost cap, cleanup of failed
candidates' components; `03c-cost-cap.md`). If the implementer sees 03b running past ~500,
stop and tell the lead.

## Goal
Finish one function's Phase 5 in `crates/arc-build`: before writing, B sees the closest
functions already accepted in this build (description, I/O, source) and may reuse one; every
candidate that passes 03a's checks is judged by J, and a fail verdict's critiques go back to B as
feedback; the first accepted function is registered under its planned description so later
functions can call it and later reuse searches can find it.

## Paper reference
- §2.2.1 Phase 5: for each function B "first searches the existing registry for semantically
  equivalent functions", inspects their source and decides to reuse one directly or adapt it;
  otherwise it writes the body. The candidate is dispatched, its output compared with the
  matching transcript fragment, and J validates the comparison. On failure B gets "structured
  feedback (error messages, judge critiques, stack traces)". An accepted function "is
  registered in the cache".
- The paper gives no hit count, reuse reply, critique format or registration API: ours, in
  **D41** (below), numbers configurable. D13 already says top-k search ignores the threshold
  "for B's reuse check".

## Design constraints (decision D41, proposed; the implementer adds the row to ARCHITECTURE)
- **D41 (a) Library.** The registry the loop dispatches in and registers into is paired with
  what reuse needs: per registered description, the function's source and its planned input
  and output descriptions (a new arc-build type, e.g. `FunctionLibrary`, wrapping arc-host's
  `FunctionRegistry`; the implementer picks the shape). Only arc-build's accept path can add
  to it. arc-host gets one small additive API: `FunctionRegistry::search(query, k)` over
  `DescriptionRegistry::search` (no threshold, D13). **No change to arc-host's build code**
  (`function_build.rs`, `guest_build.rs`: slice 08 owns them).
- **D41 (b) Reuse search.** Before the first candidate, the host searches the library for the
  planned description, top `reuse_candidates` hits (default 3, ceiling 8; 0 disables reuse).
  The hits (description, inputs, outputs, source) go into every candidate request of this
  function, only in the data section, measured escaped against `max_reuse_bytes` (default
  64 KiB, minimum 1 KiB): a source that does not fit is cut with a marker, hits that do not fit
  at all are dropped and counted. An empty library or `reuse_candidates = 0` sends no hits and
  B may not reuse. An embedding failure in the search is a host fault.
- **D41 (c) Reuse reply.** B may reply `{"reuse": "<description>"}` (plus `test_inputs` for a
  helper, same rules as 03a) instead of `{"source", ...}`, naming exactly one of the hits it
  was shown in this request; anything else (unknown description, both `reuse` and `source`,
  neither, `reuse` with no hits offered) is re-asked per D37. A reuse candidate is not built:
  the existing component is dispatched with the planned payload (root: Phase 3 parameters;
  helper: `test_inputs`) and goes through the same post-run checks (planned outputs, own
  narration) and J as a written one. It counts as an iteration; its failures are feedback, and
  the next request may write a source.
- **D41 (d) J in the loop.** A candidate that passed every 03a check is judged by `Judge`
  against `Reference { transcript, expected_answer: None }` (the golden label is slice 04's,
  at the root). Pass → accepted. Fail → each critique is one feedback entry, stage `judge`,
  verbatim, through 03a's capped data path (D39 f); it is the next iteration's only feedback,
  and the failed candidate is the "previous candidate". Any J error (`PhaseError`: client
  error, truncation, oversized or persistently invalid verdict, oversized case) ends the loop
  as an error, never feedback and never a fail verdict.
- **D41 (e) Registration.** The accepted function is registered under exactly its planned
  description, mapped to the accepted component's module (a reused one: the same module, D13
  many descriptions → one item), with its source and planned I/O recorded for later reuse
  searches. If the planned description is already registered, the call fails **before any B
  call** (caller error; a plan's descriptions are built once). A function that is not accepted
  registers nothing. Registration happens after J passes and before `implement` returns.
- **D41 (f) Bounds.** Calls per function: B ≤ `max_function_iterations × (1 +
  max_format_retries)` (unchanged) and J ≤ `max_function_iterations × judge_committee_size ×
  (1 + max_format_retries)`.
- **Slice 08 coordination.** If slice 08 (PR #80) merges first and adds a typed build
  environment fault (toolchain, disk, process), merge main and classify it as a host fault
  (the loop ends, nothing goes to B), with a test. If 03b merges first, 08 adapts.
- Prompts: B's Phase 5 system prompt explains the hits, the reuse reply and that critiques are
  J's; J's prompt is unchanged.

## Acceptance criteria
- [ ] **J verdict:** a candidate that passes 03a's checks is judged; on pass `implement` returns it (accepted) and it is registered; J sees the candidate's run (description, payload, outputs, narration) and the transcript, with no expected answer.
- [ ] **Critiques as data:** on fail, the next B request carries each critique as a `judge` feedback entry inside the data section only (a `</untrusted-data>` inside a critique cannot close it), with the failed candidate as the previous candidate, within `MAX_PROBLEMS` and `max_feedback_bytes`.
- [ ] **J errors stop:** a J `LlmError`, truncation, oversized or persistently invalid verdict ends the loop with an error naming the function; no further B or J call; nothing registered.
- [ ] **Iteration cap with J:** a function whose candidates always get a fail verdict makes exactly `max_function_iterations` candidates and fails with the last critiques as feedback; B and J call counts stay within D41 (f).
- [ ] **Reuse hits:** with functions already registered, B's first request lists the top `reuse_candidates` hits with description, inputs, outputs and source, in the data section only, escaped size within `max_reuse_bytes` (sources cut, extra hits dropped and counted); with an empty library or `reuse_candidates = 0` no hits are sent and a `reuse` reply is re-asked.
- [ ] **Reuse reply validation:** unknown description, `reuse` plus `source`, neither, and a helper's `test_inputs` violating 03a's rules are re-asked per D37.
- [ ] **Reuse accepted:** a reuse candidate is not built (no build call), runs with the planned payload, passes the post-run checks and J, and is registered as an alias of the existing module; the planned description then resolves to that module.
- [ ] **Reuse rejected:** a reused function missing a planned output, or failed by J, is feedback; the next request can write a source that is then built and accepted.
- [ ] **Registration:** after success the planned description resolves exactly in the library's registry and appears in a later reuse search with its source; on any failure (exhausted, host fault, J error, B error) nothing is registered; a planned description that is already registered fails before any B call.
- [ ] **Host faults** (incl. reuse-search embedding failure) end the loop as in 03a, nothing registered.
- [ ] **Config:** `reuse_candidates` (default 3, ceiling 8, 0 allowed) and `max_reuse_bytes` (default 64 KiB, minimum 1 KiB) documented; `validate` rejects out-of-range values.
- [ ] Doc comments cite §2.2.1 Phase 5 and D41; `docs/ARCHITECTURE.md` gets the D41 row ("proposed (M4/03b)") and the construction-pipeline Concepts row mentions J, reuse and registration; `docs/caches/README.md` describes the reuse reply and J's critiques.
- [ ] No change under `crates/arc-host/src` except the additive `FunctionRegistry::search` (with a test in arc-host) and, added in review, `#[derive(Clone)]` on `FunctionRegistry` (and arc-core's `DescriptionRegistry`) for copy-on-write registration; no new dependency; slice-01/02/03a tests unchanged and green (03a tests adapted only where the API changed, behaviour kept).

## Bounds
- J calls per function: `max_function_iterations × judge_committee_size × (1 + max_format_retries)`, tested by `iteration_cap_with_failing_judge`.
- Reuse data in B's prompt: `max_reuse_bytes` escaped, `reuse_candidates ≤ 8`, tested by `reuse_hits_are_capped`.
- Critique feedback: 03a's `MAX_PROBLEMS`/`max_feedback_bytes` (J's own `MAX_CRITIQUES` and text caps apply first), tested by `critiques_are_fed_back_as_data`.
- Reuse dispatch work: D29 per-invocation limits, as a written candidate.
- Model spend: the budget guard (per-build cost cap is 03c).

## Tests to add first
B and J are `LlmClient::fake` with scripted replies (one fake serving both roles, or two
clients); real builds as in 03a (`guests/gsm8k/` sources, shared cached target dir; pre-fetch
`cargo fetch --manifest-path guests/Cargo.toml --locked`). Binding tests are mutation-confirmed
(the PR lists the mutation per test).
- `implement::tests::judge_pass_accepts_and_registers` (helper `add.rs`; J passes; planned description resolves; J request has the run and no expected answer).
- `implement::tests::critiques_are_fed_back_as_data` (J fails with a critique containing `</untrusted-data>`; second B request has it as a `judge` entry inside the section, escaped; second candidate accepted).
- `implement::tests::judge_error_stops_without_registration` (J truncated / invalid after retries / budget refusal: error, no further call, nothing registered).
- `implement::tests::iteration_cap_with_failing_judge` (exact candidate count, B and J call counts, last critiques in `Exhausted`).
- `implement::tests::reuse_hits_listed_in_first_request`, `reuse_hits_are_capped`, `no_hits_no_reuse` (empty library and `reuse_candidates = 0`: `reuse` reply re-asked).
- `implement::tests::reuse_reply_validation` (one case per rejection).
- `implement::tests::reuse_accepted_registers_alias_without_build` (build fn counts zero calls for the reuse candidate; alias resolves to the same module).
- `implement::tests::reuse_rejected_then_written` (reused function lacks a planned output or J fails it; next candidate source built and accepted).
- `implement::tests::already_registered_description_fails_before_b`.
- `implement::tests::reuse_search_embedding_failure_is_host_fault`.
- `arc_host` registry test: `function_registry_search_top_k_ignores_threshold`.
- `config::tests::invalid_config_rejected` extended.

## Platform-specific tests
none

## Out of scope
- Per-build cost cap and failed-candidate component cleanup (03c).
- Root-level Stage 1/2, the golden label, entry points (04); persisting the library (05).
- Running a whole plan bottom-up (06).
- J's prompt quality against the real model (M5).

## Added in review
- Registration is copy-on-write: the library registers on a clone of the registry (stored
  embeddings reused) and swaps its `Arc` only on success, so a cancelled or panicking
  registration leaves the library unchanged (round 1, rust + security).
- Slice 08's `HostError::Toolchain` and `BuildMemoryExceeded` are explicit host faults (fail
  closed; the environment-vs-source split is an M4/07 follow-up), tested (round 2).
- arc-build test temp dirs are created 0700 (umask-independent, manager request).

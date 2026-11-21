# Slice 01: `arc-build` crate, B's analysis phases 1–4 (M4)

**Branch:** `m4/01-builder-phases` **Depends on:** none (main at af6c0ce)
**Classification:** code; paper semantics: yes (§2.2.1 Phases 1–4); sandbox, generated code,
network, secrets, money or `unsafe`: yes (a new caller of the paid client; model output parsed
into artifacts that later drive code generation)
**Reviewers:** tests, rust, security, spec
**Size:** about 400 production lines, excluding tests and docs (prompt text counts)

## Goal
A new library crate `crates/arc-build` in which B (`Role::Builder`) runs the four analysis
phases of §2.2.1 over `arc_llm::LlmClient` and returns typed, host-validated artifacts:
isolation, decomposition, parameters with the template, and the structural plan. Later
slices (Phase 5, validation, registration) consume these artifacts.

## Paper reference
§2.2.1 Phase 1 (input–output isolation), Phase 2 (decomposition), Phase 3 (parameter
recognition), Phase 4 (planning, granularity fine/medium/coarse). D8 (granularity default is
configurable), D9 (B's thinking settings via `RoleConfig`), D20 (the transcript is S's visible
solution).

## Design constraints (decision D37, proposed; the implementer adds it to ARCHITECTURE)
- **D37.** `arc-build` is a new library crate depending on `arc-core`, `arc-llm` (no
  `arc-host` in this slice). The pipeline is **async** (tokio) over `Arc<LlmClient>`; later
  slices call the sync host (`build_function`, `Executor`) via `spawn_blocking` (D25 stays
  sync). B's phase artifacts are **strict JSON** in B's visible reply (our wire types have no
  tool use or structured-output mode, D22), parsed with unknown fields rejected and then
  validated by the host. An unparsable or invalid reply is re-asked with the previous reply and
  the list of problems appended to the conversation, at most `max_format_retries` times
  (default 2) per phase. Template slots are written `{{1}}` … `{{n}}` (ASCII; the paper's
  `•1…•n`). The granularity default is `medium`. Errors use `thiserror`.
- Inputs to B are data, not instructions: the query and the transcript are placed in the user
  message clearly delimited and labelled as untrusted content; the system prompt says so.
- Requests are built from the `Builder` role's `RoleConfig` (model, effort, max tokens).

## Artifacts (shape; names may differ, behaviour may not)
- **Phase 1 `Isolation`:** the user input and the expected output (final answer) separated
  from the transcript; the expected output is the Phase 5 correctness reference.
- **Phase 2 `Decomposition`:** a hierarchical list of imperative operations, each with an id,
  an imperative description, the basic inputs it consumes, children, and a flag for reusable
  sub-computations.
- **Phase 3 `Parameters`:** the template `q({{1}}, …, {{n}})`, and for each slot a parameter
  with a description, its concrete value (`arc_core::Value`), a format example and a
  valid-range note. Collections stay single parameters.
- **Phase 4 `Plan`:** functions with id, natural-language description (the future registry
  key), the input descriptions they load, the output descriptions they store and the ids they
  call; a bottom-up implementation order; the root id; the granularity it was planned at.
  Phase 4 also receives the source model's tool descriptions (empty in the demo).

## Acceptance criteria
- [ ] Each phase sends its request with `Role::Builder` and that role's config, and returns
      its artifact when B's reply holds one valid JSON artifact (as a fenced ```json block or
      as the whole reply).
- [ ] The query and the transcript reach B only inside the delimited data section of the user
      message; the system prompt tells B to treat it as data. Each later phase receives the
      earlier artifacts it needs (Phase 3: input + decomposition; Phase 4: transcript,
      decomposition, parameters, tools, granularity).
- [ ] Replies with unknown fields, missing fields, wrong types, no JSON, or more than one
      JSON block are rejected as invalid.
- [ ] Validation rejects, with a problem message naming the offending id/slot/description:
      - Phase 1: empty input or expected output.
      - Phase 2: no operations, duplicate operation ids, nesting deeper than a configurable
        cap, more operations than a configurable cap.
      - Phase 3: a slot index missing from the template, a slot outside `1..=n`, a malformed
        or stray `{{`/`}}`, zero parameters, duplicate parameter descriptions, an empty
        description or format example.
      - Phase 4: duplicate function ids or descriptions, an unknown callee, a call cycle
        (including self-calls), a root that is missing or is called by another function, a
        function not reachable from the root, an order that is not a permutation of the ids,
        has a callee after its caller, or does not end with the root; more functions than a
        configurable cap; a function description containing a parameter's concrete value as
        a standalone token (the plan must not depend on the specific values, §2.2.1 Phase 4;
        scalar values only, rendered the way they appear in the input).
- [ ] An invalid reply is re-asked: the next request carries B's previous reply and every
      problem found. A phase makes at most `1 + max_format_retries` B calls; when all are
      invalid it fails with an error that names the phase and carries the last problems.
- [ ] `LlmError`s are not retried by the phase (the client already retries transport
      errors): a budget refusal or `RunStopped` fails the phase at once, with no further B
      call.
- [ ] A reply cut off at `max_tokens` fails the phase with a distinct "truncated" error and
      is not re-asked.
- [ ] A query or transcript over its configurable byte cap, or a B reply over its byte cap,
      fails before (respectively without) parsing; an oversized input makes no B call.
- [ ] `BuilderConfig` holds the granularity (default `medium`), `max_format_retries`
      (default 2) and the caps, with documented defaults; invalid configs are rejected.
- [ ] Doc comments cite §2.2.1 (phase by phase), D8, D20 and D37; `docs/ARCHITECTURE.md`
      gets the D37 row ("proposed (M4/01)") and the Concepts table points the construction
      pipeline at `arc-build`.
- [ ] The crate passes `cargo deny`; any new dependency is in `[workspace.dependencies]`.

### Added in review (PR #77, rounds 1–2; recorded in D37)
These rules were added on top of the list above during review, mostly from the security review. Later slices may rely on them.
- [x] Ids of operations and functions match `[a-z][a-z0-9_]*`, at most 64 bytes (`validate::MAX_ID_BYTES`). That makes each one a valid Rust identifier and file stem.
- [x] Descriptions, input/output descriptions, format examples and valid-range notes:
      - must not be blank (a blank valid range counts as empty and is allowed);
      - are at most `BuilderConfig::max_text_bytes` (default 1 KiB, zero rejected);
      - contain no control character, no Unicode format character (Cf) and no U+2028/U+2029.

      The isolated input/output and the template are the user's own text and are exempt.
- [x] A plan function lists each callee at most once.
- [x] Every artifact struct must be a JSON object, at the top level and inside `operations`, `children`, `parameters` and `functions`. serde would otherwise accept a positional array.
- [x] JSON extraction:
      - The whole reply counts when it is one JSON object. A reply starting with `{` that does not parse gets its own parse error back.
      - Otherwise the reply's only fence counts, tagged `json` or untagged. The end of the block is found by parsing, so ```` ``` ```` inside a string is kept.
      - A second block or JSON value of any shape next to the block is "more than one JSON block". Prose that looks like JSON (`{"`, `{}`, `["`) is a false rejection and costs a re-ask; this was accepted.
- [x] Numeric values in the value-independence check match by value however they are written (`2.50`, `$2.50`, `.5`, `1,000`, `1000.0`, `-3`). `2` still does not match `12`, and `n-3` reads as 3.
- [x] The problem list is capped:
      - in the re-ask and in `PhaseError::{Invalid, InvalidInput}`;
      - at `MAX_PROBLEMS` (20) problems;
      - at `max_reply_bytes` as listed, including the line counting the rest.
- [x] A reply with no text is echoed back as `(empty reply)`, because an empty assistant turn is not a valid request.

## Bounds
- B calls per phase: bounded by `1 + max_format_retries`, tested by the retry tests below.
- Model spend: bounded by `LlmClient`'s budget guard (no new path around it), tested by
  `budget_refusal_fails_phase_without_call`.
- Prompt size: bounded by the query/transcript caps plus the artifact caps (operations,
  functions), tested by the oversized-input tests.
- Reply size: bounded by the reply byte cap, tested by `oversized_reply_is_invalid`.

## Tests to add first
All tests use `LlmClient::fake` (or `fake_paid` with a refusing guard) with scripted replies;
binding tests are mutation-confirmed.
- `phases::tests::isolation_parses_valid_reply`, `decomposition_parses_valid_reply`,
  `parameters_parse_valid_reply`, `plan_parses_valid_reply`: happy paths, fenced and bare JSON.
- `phases::tests::request_uses_builder_role`: model/effort/max tokens come from the Builder
  config; the transcript appears only inside the delimited data section.
- `phases::tests::later_phases_receive_earlier_artifacts`: Phase 3/4 requests contain the
  earlier artifacts and the granularity.
- `validate::tests::*`: one test per rejection listed in the criteria (decomposition depth
  and count caps, each template slot error, each plan graph error, value-in-description,
  including a non-match such as value `2` vs `"compute 12 sums"`).
- `phases::tests::unknown_field_is_invalid`, `two_json_blocks_are_invalid`,
  `no_json_is_invalid`.
- `phases::tests::invalid_reply_is_reasked_with_problems`: first reply invalid, second valid
  → 2 calls; the second request holds the first reply and the problem text.
- `phases::tests::retries_are_bounded`: always invalid → exactly `1 + max_format_retries`
  calls, error names the phase.
- `phases::tests::budget_refusal_fails_phase_without_call`: paid fake with a guard that
  refuses → phase error, zero transport calls.
- `phases::tests::truncated_reply_fails_without_retry`: `stop_reason: max_tokens` → truncated
  error, 1 call.
- `phases::tests::oversized_transcript_makes_no_call`, `oversized_reply_is_invalid`.
- `config::tests::invalid_config_rejected`.

## Platform-specific tests
none

## Out of scope
- Phase 5 (implementation loop), J, T, root-level validation, registration, persistence, CLI
  (slices 02–06).
- Prompt quality against the real model and recorded fixtures: needs a live run and the
  user's OK (M5). Prompts here are first drafts, kept in one module so they are easy to tune.
- Pipeline-wide caps across phases (slice 07).

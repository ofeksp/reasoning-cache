# Slice 03: schema-enforced replies (M5)

**Branch:** `m5/03-schema-replies` (PR a, with this spec), then `m5/03b-schema-call-sites`
(PR b) **Depends on:** M4/15b (merged)
**Classification:** code; paper semantics or money: yes (the budget estimate of every structured
request; the reply contract of B, J and T); sandbox, generated code, network, secrets, money or
`unsafe`: yes (B's replies are a trust boundary: they become cache code inputs, registry
descriptions and entry-point templates; money: the max-cost bound)
**Reviewers:** spec, tests, rust, security, codex (round 1). Spec review: `reviewer-spec` and
`scripts/codex-review spec`.
**Size:** PR a about 250 production lines (`arc-llm` only); PR b about 400 (`arc-build`, plus
the regenerated `arc-cli` build fixtures and their scripted replies).

**One-way door:** yes: trust boundary (how model output is accepted) and on-disk format (the
committed replay fixtures). Brief `docs/slices/M5/03-schema-replies-brief.md` at `f1071d6`.

## Goal
T, J and B Phases 1–4 get their replies through the Messages API's structured outputs
(`output_config.format`). A reply that does not match its schema is an error, not a free-text
re-ask (user, 2026-11-24, `docs/PLAN.md`, Post-M4 design review). Decision **D61** records it and
amends D37 (and D38 b, D44 e/f, D57 a/b where they reuse D37's parsing). No tools, no agent loop.

## Paper reference
§2.2.1 Phases 1–4 (B's artifacts: isolation, hierarchical decomposition, parameters and
template, plan), §2.2.1 Phase 5 / §3.4 (J's verdict), §2.2.2 IS2 and the end of Phase 5 (T's
parameter extraction). The paper gives no wire format for any of them; the artifacts keep their
meaning, only the encoding on the wire changes.

## API facts this spec relies on (official docs, read 2026-11-24, no API call made)
Sources: platform.claude.com `build-with-claude/structured-outputs`, the `claude-api` skill.
- **Request:** `"output_config": {"effort": "...", "format": {"type": "json_schema", "schema":
  {...}}}`. GA: no beta header (the older `output_format` + beta `structured-outputs-2025-11-13`
  is deprecated and not used). Strict tools (`"strict": true` on a tool) are not needed: this
  slice sends no tools.
- **Models:** supported on `claude-opus-5-5` (S/B/G/J default, D4) and `claude-haiku-5-5` (T
  default, and every role in `live-lite`), among others. Not available for Fable/Mythos in a CMEK
  organisation (not our models).
- **Reply:** the JSON is in the response's `text` content block. The grammar constrains only the
  final output, not thinking: adaptive thinking (D9; it cannot be disabled on Opus 5.5) is
  unaffected.
- **Schema subset:** object, array, string, integer, number, boolean, null; `enum`, `const`,
  `anyOf`, `allOf` (limited), `$ref`/`$defs`, `required`; every object must carry
  `additionalProperties: false`; arrays allow only `minItems` 0 or 1. **Rejected with 400:**
  recursive schemas, `oneOf`, `not`, `minimum`/`maximum`/`multipleOf`, `minLength`/`maxLength`,
  other array constraints, external `$ref`, `anyOf` next to `type`/`properties` in one object.
- **Limits per request:** 20 strict tools; 24 optional properties (not in `required`, summed over
  all schemas); 16 properties with union types (`anyOf` or type arrays); then an internal
  grammar-size limit ("Schema is too complex for compilation", 400) and a 180 s compile timeout.
  A new schema has a one-off compile latency; compiled grammars are cached for 24 h.
- **Not guaranteed:** on `stop_reason: "refusal"` or `"max_tokens"` the text may not match the
  schema; string `enum`/`const` values may differ in capitalisation.
- **Order:** the model writes required properties first, each group in schema order.
- **Cost and caching:** structured outputs inject an extra system prompt (billed input tokens,
  size undocumented). Changing `output_config.format` invalidates the prompt cache from that
  point. Incompatible with citations and prefill (we use neither).

## Design (D61)
- **(a) Wire.** `output_config` gains an optional `format` holding a JSON schema; a request
  without a format serialises byte for byte as today (so S's and Phase 5's requests and the
  `arc-llm` replay fixtures keep their keys). The schema is attached **per request** (B alone uses
  four schemas through one role), through a request-building path that every structured call
  uses. Property order in the sent schema is the order this spec lists (the workspace's
  `serde_json` sorts map keys, so a schema held as a `Value` would send `critiques` before `pass`
  and `children` before `id`; the order steers what the model writes first).
- **(b) Supported subset, checked offline.** Every schema we send uses only the supported subset
  and stays within the limits above: no recursion, no unsupported keyword, `additionalProperties:
  false` and every property required on every object (zero optional properties), at most 16
  union properties, `minItems` only 0 or 1, `$ref` only to the schema's own `$defs`, and a cap
  on the serialised schema size (16 KiB; the largest schema here, Phase 2 at depth 8, is far
  below it). The check runs inside the request-building path, so no structured request can carry
  a schema that fails it. Our schemas use no `enum`/`const` (booleans are JSON literals), so the
  capitalisation caveat cannot arise.
- **(c) Model check.** A structured request whose model, or any D17 fallback model, is not known
  to support structured outputs is refused before any reservation or send, with a typed
  configuration error naming the model (not a silent fallback to free text: one reply format per
  call site, and `live-lite` tests the one we keep). The known set is `claude-opus-5-5` and
  `claude-haiku-5-5`, kept as data next to the model's price entry or as one list; adding a model
  is a one-line change with its docs citation. The check runs when the request is built, so it
  precedes both the build budget's reservation (D43) and the client's ledger reservation (D18).
  With D17 fallbacks configured (off by default) a successful reply may carry the API's fallback
  metadata block next to its text block; that is accepted, as today.
- **(d) Budget bound.** The max-cost estimate (D14, D24, D48) of a request with a format adds
  `structured_output_tokens` prompt tokens (a `config/prices.toml` setting, like
  `opaque_block_tokens`; default **4096**, uncalibrated) at the dearest prompt rate, per model in
  the fallback chain, on top of the formatted request's own serialised bytes (which include the
  schema).
  A request without a format is estimated exactly as today. If the real injection is larger, D48's
  settle-time check (actual above estimate) stops the run after that one call, as it does for
  every other estimate; `live-lite` logs the measured overshoot room so the default can be
  calibrated (a follow-up, not this slice).
- **(e) Six reply schemas** (all properties required, in this order):
  - Phase 1 `Isolation`: `{input: string, expected_output: string}`.
  - Phase 2 `Decomposition`: `{operations: [Op1]}`, where `OpK` is `{id: string, description:
    string, inputs: [string], reusable: boolean, children: [OpK+1]}` for K < D and `OpD` is the
    same without `children` (no `maxItems` in the subset, so the deepest level has no such
    property; the host reads it as no children), D = `BuilderConfig::max_depth`. **The tree is
    unrolled** (one non-recursive node schema per level; how the levels are written is the
    implementer's choice), so the grammar enforces the depth cap and B writes the same nested tree
    as today. `max_depth` gains a ceiling of **8** (`ConfigError` above it) so the grammar stays
    small.
  - Phase 3 `Parameters`: `{template: string, parameters: [{description: string, value: V,
    format_example: string, valid_range: string}]}` (no `minItems`: an empty list stays the
    host's semantic rule, re-asked as today).
  - Phase 4 `Plan`: `{functions: [{id: string, description: string, inputs: [string], outputs:
    [string], calls: [string]}], order: [string], root: string}`; `granularity` stays host-set.
  - J's verdict: `{pass: boolean, critiques: [string]}`.
  - T's reply: `{values: [V]}`, one value per parameter **in slot order** (D44 e already sends the
    parameter specs in slot order). The host maps `values[k-1]` to the k-th parameter's
    description; the downstream `{description: value}` map (`Outputs`) is unchanged.
  - `V` (a parameter value): a scalar (string, number, boolean, null), a list of scalars, or a
    list of lists of scalars (a table, which §2.2.1 Phase 3 keeps as one parameter). Three union
    properties in all, well under 16. This **narrows** D37's Phase 3 `value` and D44 f's "values
    any JSON": an object value or a list nested three deep is no longer expressible (Open point 2).
- **(f) What happens to a reply** (B Phases 1–4, J, T), in order. The reply bytes are untrusted
  whoever wrote them: the model, or anyone who can write the replay fixture directory an operator
  points at (replay checks the request, then returns the stored response). Live, fake and replayed
  replies go through the same checks.
  1. Unchanged before parsing: `LlmError` (refusal included), `stop_reason: max_tokens`
     (`Truncated`), reply over `max_reply_bytes` (`ReplyTooLarge`), the build budget charge.
  2. **Structural problems are a new error, no re-ask** (no further model request after the
     reply is received, whatever `max_format_retries` says; the client's own transport retries
     before a reply arrives are unchanged): anything that violates the schema as sent, which
     takes precedence over the host rules in 3. In particular: a stop reason other than `end_turn`; content other than exactly
     one non-empty `text` block besides thinking blocks (and D17 fallback metadata); text that is not exactly one JSON object
     (surrounding whitespace allowed; no fence, no prose, no trailing data); a member name
     repeated in any object (D57 b, kept: the docs do not promise it, and it is free inside the
     single parse); unknown or missing fields, wrong types, an array where an object is expected;
     nesting deeper than the schema allows. The error names the phase (and
     J's member, T's round) and the bounded, display-safe problems. For T it is a model error
     (`RootError::Model`), never a failed round, so it does not trigger D46 c's whole-build retry
     as a root-validation failure would. For B Phases 1–4 it ends the build (the driver propagates
     analysis errors, as for `PhaseError::Invalid` today). For J it is an error that stops the committee (as today).
  3. **Semantic problems keep D37's bounded re-ask** (D57 c envelope, `max_format_retries`,
     same schema on the re-ask so the prompt cache survives): everything the host validators
     check and no schema can say: id pattern and length, non-blank and capped text, control and
     format characters, unique ids, template slots and Phase 3 rules (D57 f–h), value
     independence, plan reachability and bottom-up order, J's pass/critique consistency and its
     1..=8 critiques, T's `values` length (no schema in the subset can state an array's length,
     so a miscount is re-asked, not fatal), T's per-value checks. Still invalid after the retries: as today
     (`PhaseError::Invalid`; T's round fails with `ExtractionInvalid`). This reads the user's
     decision as "schema mismatch is an error", not "every validation problem is an error"; it is
     the main point the manager is asked to confirm (Open points 1).
- **(g) Phase 5 is out of scope** and keeps D37/D39 a/D57 a unchanged (fenced or bare JSON, free
  `test_inputs`, format re-asks). Reasons: the decision names Phases 1–4; `test_inputs` is keyed by
  per-function descriptions; `source`|`reuse` is an exactly-one choice; and B-as-agent may redesign
  Phase 5 after the M5 live run. J inside the Phase 5 loop is structured like every J call. The
  prompts follow the contract: B's shared preamble is split (Phases 1–4 "reply with the JSON
  object only", Phase 5 keeps its fenced-block wording); J's and T's prompts no longer mention
  fences; T's describes the positional `values` in slot order; Phase 2's states the depth limit.
- **(h) Replay fixtures.** Every B 1–4, J and T request changes, so its replay key changes: the
  committed `crates/arc-cli/tests/fixtures/build/` fixtures are regenerated with the existing
  ignored generator `build::tests::fixtures::regenerate_the_committed_build_fixtures` and its
  scripted fake transport (no paid call), after updating the scripted replies (T's to `{"values":
  [...]}`, B 1–4's to bare JSON). The `arc-llm` fixtures (`tests/fixtures/{wire,replay}`) are
  unformatted requests and must not change. The replay key of a formatted request must depend on
  the schema's property order (the canonical key sorts object keys, so two schemas that differ
  only in order would collide); unformatted requests keep today's keys.

## Acceptance criteria

### PR a: `arc-llm`
- [ ] **A1** A request built with a format serialises `output_config` as `{"effort": ...,
  "format": {"type": "json_schema", "schema": ...}}` with the schema's properties in the order
  they were built (golden test on the bytes). A request without a format serialises byte for byte
  as before this slice (golden test on a request equal to one that a committed `arc-llm` fixture
  holds; the committed `arc-llm` fixtures are unchanged in the diff).
- [ ] **A2** Every schema passes an offline check in the request-building path before it can be
  sent (binding; a schema type that cannot express some of these is welcome but does not replace
  the check), which refuses: a recursive reference, a `$ref` outside the schema's own `$defs`, an
  object without `additionalProperties: false` or with a property not in `required`, more than 16
  union properties, `minItems` other than 0 or 1, an unsupported keyword, a serialised schema over
  16 KiB. Each refusal has a test through the request-building path.
- [ ] **A3** A structured request for a model outside the supported set, or with such a fallback
  model, fails with a typed error naming the model before any budget reservation or transport
  call (fake transport records zero calls, ledger records zero reservations; PR b repeats this
  through a builder phase: the build budget's counters are unchanged too). Opus 5.5 and Haiku
  5.5 pass, including Haiku for every role (the `live-lite` shape).
- [ ] **A4** The max-cost estimate of a request with a format prices the formatted request's own
  serialised bytes (schema included) plus `structured_output_tokens` as prompt tokens at the
  dearest prompt rate, for each model in the fallback chain (test: two schemas of different size
  give estimates that differ by their byte difference, and the allowance is added once per model);
  without a format the estimate is unchanged.
  `structured_output_tokens` is read from `config/prices.toml` (default 4096, at most
  1,000,000), and a zero, oversized or malformed value is refused like the other settings there.
- [ ] **A5** The replay key of a request with a format differs from the same request without it,
  from the same request with a different schema, and from the same request whose schema lists the
  same properties in another order; a request without a format keeps its existing key (the
  committed `arc-llm` replay fixtures still replay).

### PR b: `arc-build` call sites (files named before the implementer starts)
- [ ] **B1** Phases 1–4, every J member (Phase 5's loop and root validation included) and every T
  round send their schema from (e) (test: the fake transport captures the request; Isolation,
  Parameters, Plan, verdict and T schemas equal a golden value; Phase 2's schema accepts a legal
  tree at depth `max_depth` and refuses a child below it, checked with an offline schema
  validator or the host's structural check). B's Phase 5 request sends no format. The captured
  prompts of structured calls contain no fenced-block instruction, T's describes `values` in slot
  order, and Phase 2's states the depth limit.
- [ ] **B2** Each structural problem in (f) 2 ends the call with the new error and no further
  model request after the malformed reply, even with `max_format_retries` at its ceiling and a
  valid reply queued that must stay unconsumed (one test per problem class: fence, prose,
  trailing data, second text block, duplicate name, unknown field, missing field, wrong type,
  positional array, a `V` outside its shape, `stop_reason` other than `end_turn`), naming phase,
  member or round. A transport retry (e.g. 529) before the malformed reply does not count as a
  re-ask. A replayed fixture whose stored reply is malformed fails the same way.
- [ ] **B3** A semantic problem (e.g. duplicate operation id, missing template slot, J pass with
  critiques, value-independence breach) is re-asked with the D57 c envelope and the same schema,
  at most `max_format_retries` times, then `PhaseError::Invalid` as before.
- [ ] **B4** T: `values` maps to the parameter descriptions in slot order; a structural T error is
  `RootError::Model` (no `RootFailure`), a semantic one after retries (a wrong `values` length
  included) is `RootFailReason::ExtractionInvalid`.
- [ ] **B5** `max_depth` above 8 is a `ConfigError`; a Phase 2 reply nested deeper than
  `max_depth` is a structural error (it cannot match the schema).
- [ ] **B6** B's Phase 5 replies (fenced, bare, re-asked, free `test_inputs`) behave exactly as
  before: the existing tests of B's Phase 5 reply pass unchanged. Tests that relied on J
  re-asks inside the loop (e.g. `judge_error_stops_without_registration`,
  `iteration_cap_with_failing_judge`) are updated to the one-call J failure or to a schema-valid
  but inconsistent verdict, and the change is listed in the PR.
- [ ] **B6a** A structured request whose role model or fallback is unsupported fails in a builder
  phase before the build budget reserves (A3 through `arc-build`).
- [ ] **B7** The regenerated `arc-cli` build fixtures replay `e2e_build_cli`; a committed-fixture
  test checks that every B 1–4, J and T request in that directory carries
  `output_config.format.type == "json_schema"` and that its recorded reply text is one bare JSON
  object.
- [ ] **B8** `docs/ARCHITECTURE.md`: a D61 row with (a)–(h), and "amended by M5/03, D61" notes in
  D37, D38 b, D44 e/f and D57 a/b where the parse rules no longer apply to those roles. D61
  records the three resolutions below (Resolved points), with who decided and why.
- [ ] **B9** Record values (Resolved point 2): if a record branch of `V` fits in about 40
  production lines and the request limits, `V` also admits a record, written on the wire as a
  list of `{name: string, value: scalar}` pairs (fixed depth: scalar values only) and turned by
  the host into a JSON object `{name: value}`. A repeated name in one record is a semantic
  problem (re-asked). Tests: a record round-trips from B's Phase 3 reply and from T's `values`
  into the same JSON object; the union and optional-property counts of every schema stay within
  16 and 24 (offline check). If it does not fit, D61 records the record branch as the planned
  extension with the measured reason, and the PR says so.
- [ ] **B10** A structured-request refusal built outside the client (`RoleConfig::
  structured_request` refusing a model) is never logged, displayed or stored by `arc-build` with
  the client's API key in it (security round-2 info on PR #151): it is redacted, or the model
  string is not echoed (test with a dummy key in the model name).

## Bounds
- The injected structured-output system prompt: not measurable offline; bounded in the estimate
  by `structured_output_tokens` and, if larger, by D48's settle-time stop after one call
  (tested by A4 and the existing D48 tests).
- Schema size: bounded by construction (fixed schemas; Phase 2 linear in `max_depth` ≤ 8),
  tested by A2 and B1/B5. The provider's grammar-size limit and 180 s compile timeout cannot be
  checked offline; `live-lite` (M5/04) is the first run that compiles them.
- Reply size: unchanged (`max_reply_bytes`, checked before parsing).

## Validation rules for model output
All replies of B Phases 1–4, J and T (Phase 5 unchanged, D39 a):
- Stop reason must be `end_turn` (refusal and `max_tokens` keep their existing errors); other:
  structural error.
- Exactly one non-empty `text` block; thinking blocks (and D17 fallback metadata) allowed and
  ignored; any other block type
  or a second text block: structural error (do not read through a helper that concatenates text
  blocks).
- The text is exactly one JSON object, surrounding JSON whitespace allowed; anything else:
  structural error.
- No member name repeated in any object at any depth, compared after unescaping (D57 b):
  structural error naming the first repeat.
- Exactly the schema's fields, with their types, no array in place of an object: structural
  error. Values of type `V` are a scalar, a list of scalars or a list of lists of scalars:
  anything else is a structural error.
- T: `values` length equals the number of parameters: semantic (re-asked) otherwise.
- Phase 2: nesting deeper than `max_depth`: structural error.
- Every existing host validation (D37 text rules and ids, D57 f–k, D38 b critique count and
  consistency, D44 f/T value checks): semantic, re-asked as (f) 3.
- Structural error messages quote model text only through the existing display-safe path
  (`validate::quote` / `display_safe`), bounded as D57 c bounds problems.

## Tests to add first
- `arc_llm::wire::tests::format_serialises_in_built_order` (A1), `..::no_format_is_byte_identical`
  (A1).
- `arc_llm::...::schema_check_refuses_*` one per refusal (A2).
- `arc_llm::...::structured_request_refused_for_unsupported_model_and_fallback` with zero sends
  and zero reservations (A3).
- `arc_llm::pricing::tests::max_cost_adds_structured_output_tokens` and
  `..::max_cost_without_format_unchanged` (A4).
- `arc_llm::replay::tests::key_depends_on_format` (A5).
- PR b: one test per B-criterion; `structural_error_is_one_call` parameterised over the problem
  classes of B2; the committed-fixture test of B7.
Binding tests are mutation-confirmed (`scripts/mutants`).

## Platform-specific tests
none.

## Out of scope
- Phase 5 replies (g); tools, strict tools, tool use blocks, any multi-turn agent loop (the
  B-as-agent proposal, decided after the M5 live run).
- Any paid call; calibrating `structured_output_tokens` (`live-lite` measures it, a follow-up
  sets the default).
- The `lm`/`extract`/`smart-convert` host primitives (D36, `arc-host` adapter): their replies are
  free text by design; S and G.
- Typed Phase 3 parameters (the M5 "explicit type per parameter" hook) beyond `V`; it belongs to
  the IS1–IS4 slice.

## Resolved points (2026-11-24, relayed by the manager)
1. **Re-ask scope:** the user was unsure and asked that the lead decide. Decision (lead, manager
   agreeing, at the user's request): schema violations are errors with no re-ask; content checks
   no schema can express keep the existing bounded re-ask, as (f) says. Reason: one bad value must
   not end a whole build, and the user's rule targets format failures.
2. **Narrower values:** accepted by the user for now, who asked whether a schema should allow
   records. PR b checks a fixed-depth record branch of `V` and includes it if it costs about 40
   lines or less (B9); otherwise D61 records it as the planned extension with the reason.
3. **Budget allowance:** `structured_output_tokens` default 4096, calibrated on the first
   `live-lite` run (a `docs/PLAN.md` follow-up, noted in the handoff).

## Open points for the manager (and the user where marked) (as written before the resolutions)
1. **(user's decision, interpretation)** (f) 3 keeps a bounded re-ask for semantic validation
   problems; only schema mismatches are errors. Alternative (Codex draft): every problem on these
   paths is one-call fatal (simpler; a semantic slip then ends the build for B Phases 1–4,
   since the driver propagates analysis errors, and fails the round for T). Recommendation: keep
   the semantic re-ask: one cheap re-ask instead of a lost build.
2. **(cross-milestone: amends M4's D44 f and D37's Phase 3 `value`)** `V` narrows parameter values (B's
   Phase 3 `value` and T's values) to scalars, lists and tables of scalars (no objects), and T's
   reply becomes positional `values`. Recommendation: accept (covers §2.2.1 Phase 3's examples
   and D57 g's prompt; no planned MVP problem needs object values). Alternative (Codex draft):
   each value as a JSON-encoded string, which keeps "any JSON" at the cost of escaping.
3. **(money rule)** `structured_output_tokens` default 4096 is a guess bounded by D48's
   one-call overshoot stop. Codex (draft and spec review, blocker) holds that a guess cannot
   enforce the cap: if the injection is larger and the response is lost after send, the ledger
   keeps the underestimate (D48 documents this exposure for every estimate). Scale: each 1,000
   tokens of underestimate costs $0.004 per Opus 5.5 call, $0.0001 per Haiku 5.5 call. Options:
   (a) the configured allowance, calibrated by the first `live-lite` run (recommended; the same
   footing as `opaque_block_tokens` and `server_default_bound`); (b) a larger default (e.g.
   16,384) until calibrated; (c) refuse every paid structured call until a documented bound
   exists, which blocks `live-lite` and every later paid run.

## Alternatives considered
Drafts from brief `docs/slices/M5/03-schema-replies-brief.md` at `f1071d6`: Codex
(`gpt-6.2-astra`, `~/.cache/reasoning-cache/codex-review/draft-03-schema-replies-brief-f1071d664741-cafab29b9b4081c6.md`)
and a Claude general-purpose agent. Base: the Claude draft; folded in from Codex: inspect the
single text block directly (no concatenation), require `end_turn`, T's structural errors are
model errors (not D46 retries), refuse before any reservation, the stale-fixture test.
- Phase 2 tree: **unrolled `$defs` to `max_depth`** (Claude; chosen: same nested shape B writes
  today, grammar enforces the depth cap, small at ≤ 8) vs a preorder list with `depth` per row
  (Codex: no depth in the grammar, host rebuilds the tree; rejected: B must count depths, and the
  host needs a second tree builder) vs a flat list with `parent` ids (rejected for the same
  reason) vs `children` as a JSON string (rejected).
- Free values: **`V` = scalar or flat list** (Claude; chosen) vs `value_json` strings parsed by
  the host (Codex: keeps "any JSON"; rejected: JSON-in-a-string costs escaping accuracy, mostly
  on Haiku, and adds a second parse).
- T's reply: **positional `values`** (Claude; chosen: fewest output tokens on the hot path, one
  static grammar) vs rows `{description, value_json}` matched exactly (Codex: robust to order;
  rejected: the model must copy up to 1 KiB descriptions verbatim) vs a per-request schema keyed
  by descriptions (both drafts rejected: untrusted text shapes the grammar, a new compile per
  template, and the union limit at 16 parameters).
- Semantic re-ask: kept (Claude) vs one-call fatal (Codex): Open point 1.
- Injected-prompt bound: configured allowance (Claude) vs refuse until documented (Codex): Open
  point 3.
- Model check: refuse (both) vs fall back to free text (rejected: two formats per call site).

## Spec review
Reviewed `docs/slices/M5/03-schema-replies.md` at `8c8324077d89b2079e5156c6826277458ae1ae0e`.
- `reviewer-spec`: 0 blockers, 1 major, 4 minor
  (https://github.com/ofeksp/reasoning-cache/pull/151#issuecomment-7136225554). Fixed: T's
  `values` length moved from structural to semantic (no subset schema can state a length);
  A2 made binding; A4 wording (schema bytes counted); `structured_output_tokens` capped at
  1,000,000; Open point 2 names the Phase 3 narrowing too.
- Codex `spec` (`~/.cache/reasoning-cache/codex-review/spec-03-schema-replies-8c8324077d89-46389478a92982e9.md`):
  2 blockers, 10 majors, 3 minors. Fixed: A4 prices the formatted request's bytes (blocker 2);
  `V` admits tables (major 3, still Open point 2); model check before the build budget too (4,
  B6a); `minItems` dropped from Phase 3, schema violations take precedence (6); fallback metadata
  accepted (7); replay key order-sensitive for formatted requests (8, A5); B6 limited to B's
  Phase 5 reply, J tests updated (9); A2 adds `$ref`, `minItems` and a 16 KiB size cap (10);
  prompts must match the contract (11, B1); "no further model request after the reply" instead
  of "one transport call" (12, B2); build-ending cost text corrected (13); Phase 2 criterion made
  behavioural (14); replay fixture writers named in the trust boundary (15). Escalated, not
  fixed: blocker 1 (the injected-prompt bound) is Open point 3. Major 5 (B4 unreachable) is moot
  once the length check is semantic.

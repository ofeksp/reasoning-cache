# Brief: M5 slice 03, schema-enforced replies (for independent design drafts)

Read `CLAUDE.md`, `docs/ARCHITECTURE.md` rows D9, D14, D24, D37, D38 (b), D39 (a), D44 (e, f),
D48, D57 (a-d), `docs/PLAN.md` "Post-M4 design review" (Schema-enforced replies) and
`docs/proposals/2026-11-24-agentic-roles.md`. Code: `crates/arc-llm/src/{wire,config,pricing,
client,replay}.rs`, `crates/arc-build/src/{phases,artifacts,judge,root,implement,prompts}.rs`,
`crates/arc-cli/src/build/tests/fixtures.rs` (the scripted fixture generator).

## User decision (2026-11-24, binding)
"T, J and B phases 1–4 get schema-valid replies through the Messages API's structured outputs
(`output_config.format`, and strict tools if needed). A reply that does not match is an error,
not a free-text re-ask." Amends D37 (and D38 b, D39 a, D44 e/f where they reuse it). No agent
loop, no tool use loop in this slice. Comes before `live-lite` (all roles on Haiku 5.5), so the
paid runs test the format we keep.

## API facts (official docs, structured-outputs page, read 2026-11-24; no API call made)
- Request: `"output_config": {"effort": ..., "format": {"type": "json_schema", "schema": {...}}}`.
  GA, no beta header (the old `output_format` + beta `structured-outputs-2025-11-13` is
  deprecated). Strict tools: `"strict": true` on a tool definition; not needed without tools.
- Supported models include `claude-opus-5-5` (S/B/G/J default, D4) and `claude-haiku-5-5`
  (T default, and every role in `live-lite`). Not available for Fable/Mythos in CMEK orgs.
- The reply is JSON in the response's `text` content block. Grammar applies only to the final
  output, not to thinking (adaptive thinking stays on: Opus 5.5 cannot disable it).
- Schema subset: object, array, string, integer, number, boolean, null; `enum`, `const`,
  `anyOf`, `allOf` (limited), `$ref`/`$defs`, `required`, `additionalProperties: false` (required
  on every object, nothing else allowed), `minItems` 0 or 1 only, limited `pattern`, some string
  formats. **Not supported (400):** recursive schemas, `oneOf`, `not`, `minimum`/`maximum`/
  `multipleOf`, `minLength`/`maxLength`, other array constraints, external `$ref`, `anyOf` next
  to `type`/`properties` in one object.
- Limits per request: 20 strict tools, 24 optional parameters (any property not in `required`,
  summed over all schemas), 16 parameters with union types (`anyOf` or type arrays); beyond that
  an internal grammar-size limit ("Schema is too complex for compilation", 400) and a 180 s
  compile timeout. A new schema has one-off compile latency; grammars are cached 24 h.
- Not guaranteed: on `stop_reason: "refusal"` or `"max_tokens"` the output may not match the
  schema; string `enum`/`const` values may come back with different capitalisation.
- Required properties are emitted first, then optional ones, each in schema order.
- Changing `output_config.format` invalidates the prompt cache for that conversation;
  structured outputs inject an extra system prompt (more input tokens, size undocumented).
- Incompatible with citations and assistant prefill (we use neither).

## Facts about our code
- `wire::OutputConfig` has only `effort`; `MessagesRequest` has no `tools`.
- Every reply of B phases 1–5, J and T goes through `arc_build::phases::Asker::ask`: extract
  JSON from free text (D37), duplicate-name check (D57 b), positional-artifact check, typed
  deserialise, then the caller's `check` (host validation); any problem from any step is
  re-asked up to `max_format_retries` (default 2) with the echoed reply and a `{"problems"}`
  data section (D57 c).
- `Operation.children: Vec<Operation>` (Phase 2) is recursive (depth cap 6). `Parameter.value`
  (Phase 3) and T's `parameters` values are free JSON. T's `parameters` is an object keyed by
  parameter descriptions (free text up to 1 KiB). Phase 5's `test_inputs` is free JSON.
- The budget guard's max-cost estimate counts prompt tokens as the request's byte length (D14);
  it does not know about an injected system prompt.
- Replay fixtures are keyed by SHA-256 of the canonical request JSON; a request change is a
  replay miss until the committed fixtures are regenerated (arc-cli has an ignored generator
  test that uses fakes, no paid call).
- Crates: `arc-llm` first (PR a); `arc-build` call sites (PR b) are shared with a parallel slice,
  so PR b must name its files up front. `arc-embed` is out of bounds.

## Questions for the draft
1. Wire and request building in `arc-llm`: types, where the schema is attached (per role config
   or per request), and how the budget estimate stays an upper bound with the injected system
   prompt.
2. A schema per artifact (Isolation, Decomposition, Parameters, Plan, J's verdict, T's reply)
   within the supported subset and limits. In particular: the recursive `children` tree, free
   JSON values (`Parameter.value`, T's parameter values), T's description-keyed object (property
   names from model text), optional fields, enums.
3. What remains of D37's parse/re-ask loop: which problems become errors (no re-ask) and which,
   if any, keep a re-ask (host semantic validation such as value independence, id patterns,
   `test_inputs` keys). Which of D37's extraction rules, D57 b's duplicate check and the
   positional check still apply, and why.
4. Defence in depth: what the host still validates because the API guarantee is not absolute
   (refusal, truncation, enum casing, an older model, a replayed fixture recorded before).
5. Model support check: refuse or fall back when a role's model is not known to support
   structured outputs? (Roles are overridable via env, D4.)
6. Phase 5 (B's candidate, `source` + free `test_inputs`): in or out of this slice, and why.
7. Record/replay: which committed fixtures change and how they are regenerated without a paid
   call; anything that keeps old fixtures from silently passing.
8. Split into PR a (`arc-llm`) and PR b (`arc-build` + fixtures) with about 400 production
   lines each at most; acceptance criteria stated as behaviour, each testable offline.
9. Anything here that is an "open" decision or needs the user (cross-milestone design, spend).

Answer in at most ~150 lines. Give alternatives with a recommendation where there is a choice.

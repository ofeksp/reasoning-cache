# Slice 04: LLM and tool primitives behind a host trait (M3)

**Branch:** `m3/04-llm-primitives` **Depends on:** 02 (parallel with 03; whichever merges second
merges `main` in)
**Reviewers:** spec, rust, tests, security

## Goal
Wire `lm`, `extract`, `convert`, `smart-convert` and `invoke-tool` to a host-side trait so the
LLM-backed ones can later go through `arc-llm`'s guarded client (slice 06) and tests use a fake.
Model output entering the host is treated as untrusted and validated.

## Paper reference
§2.1 lists `lm`, `extract`, `convert`/`smart_convert` and `invoke_tool` as primitives. The repo
does not yet quote their exact semantics; the reading below is ours and goes into D26. The
`reviewer-spec` checks it against the paper and reports any mismatch as a finding.
- `lm(prompt) -> text`: one model call (T by default, configurable).
- `extract(text, description) -> json`: the model pulls one value matching `description` out of
  `text` and returns it as JSON.
- `convert(value, target)`: **deterministic** conversion, no model (`"integer"`, `"number"`,
  `"string"`, `"boolean"`; numeric strings like `"1,234.5"`, `"50%"` → number).
- `smart-convert(value, target)`: try `convert`; only if that fails, ask the model.
- `invoke-tool(name, args) -> json`: dispatch to a host-registered tool; none are registered by
  default.

## Design (binding)
- `pub trait Primitives: Send + Sync + Debug` (sync, D25) with `lm`, `extract`,
  `smart_convert_fallback`, and `invoke_tool` methods returning `Result<_, PrimitiveError>`.
  `PrimitiveError` → WIT `llm(msg)` / `unsupported(msg)` / `invalid-json(msg)`; a budget refusal
  from the guard (slice 06) maps to `llm("budget")`, not a trap, so a cache can degrade.
- `convert` lives in the host, not behind the trait (pure, testable).
- `NoPrimitives` (default): everything `unsupported`. `FakePrimitives`: scripted responses
  queued per method, records calls (for tests and M4/M5 fakes).
- The `Executor` takes `Arc<dyn Primitives>`.
- Validation of model output before it reaches the guest: `extract` and `smart-convert` results
  must parse as JSON within `max_json_bytes`/`max_json_depth`, else `invalid-json`; `lm` text is
  truncated to `max_text_bytes` (configurable `max_lm_bytes` if a separate cap is needed).
  Prompts the guest sends are size-capped too.
- Time spent inside these imports counts as host time (slice 02's guest-time budget excludes it).
- Narration is not added automatically; the guest narrates.

### Manager's binding criteria (refined by the lead, M3/04)
- **Fakes only, no paid path.** This slice ships no real model implementation: only
  `NoPrimitives` and `FakePrimitives`. The only future real implementation is slice 06's adapter
  over `arc_llm::LlmClient` (which goes through the budget guard), so the `Primitives` trait is
  the single path from a guest to a model. Nothing in this slice constructs an HTTP client,
  reads an API key or depends on `arc-llm`/`reqwest`.
- **Refusals (D17, fallbacks off).** `PrimitiveError` has distinct variants `Refused` (model
  refusal) and `Budget` (guard refusal) besides `Llm(msg)`, `Unsupported(msg)` and
  `InvalidJson(msg)`; they map to WIT `llm("refused")`, `llm("budget")`, `llm(msg)`,
  `unsupported(msg)`, `invalid-json(msg)`. The host never retries a primitive and has no
  fallback logic (a refusal is returned once, as is). Doc comment on `Refused` cites D17 and says
  slice 06 must build its client with fallbacks off. Messages from the implementation are cut to
  `max_text_bytes` before reaching the guest.
- **Bounded host-side LLM time.** Primitive time is excluded from the guest-time budget, so it
  gets its own per-invocation caps, shared by the whole `do` tree like the other counters:
  `max_primitive_calls` (default 64; every `lm`, `extract`, `invoke-tool` and every
  `smart-convert` that reaches the model counts; deterministic `convert` does not) and
  `max_primitive_time` (default 120 s: cumulative wall-clock time spent inside `Primitives`
  methods). Both are checked **before** each call; once either is exhausted, further calls return
  `host-error::limit` without calling the implementation. A single in-flight call cannot be
  pre-empted (sync trait); document that the implementation must bound its own call (slice 06:
  the client's timeouts), so the worst case is `max_primitive_time` + one call. Zero values are
  rejected by `HostConfig::validate`. Add both to the D29 row as **uncalibrated**.
- **Input caps.** Guest-supplied `prompt`, `text`, `description`, tool `name` and `target` are
  checked against `max_text_bytes` (→ `limit`) and JSON args/values against the existing JSON caps
  **before** any call to the implementation; model output parsed by the host counts against
  `max_parsed_json_bytes`.
- **API shape.** Keep existing `Executor` constructors working (they use `NoPrimitives`); add a
  way to supply `Arc<dyn Primitives>` (e.g. `Executor::with_primitives`). Do not change the
  component cache, instantiation or `do` payload handling (handoff M3-03 Next §3 stays for slice
  05).

## Acceptance criteria
- [ ] With `NoPrimitives`, each primitive returns `unsupported` to the guest (no trap).
- [ ] With `FakePrimitives`, `lm`/`extract`/`smart-convert`/`invoke-tool` round-trip and the fake
      records the exact prompt/args.
- [ ] `convert` table test (ints, floats, thousands separators, percent, bool words, failures).
- [ ] `smart-convert` calls the model **only** when `convert` fails (fake call count).
- [ ] Oversized or invalid model output → `invalid-json`/truncation; deeply nested model JSON is
      rejected; nothing panics.
- [ ] A fake that sleeps longer than `guest_time_budget` does not time the guest out.
- [ ] No dependency on `arc-llm` in this slice; no code path that can reach a network or API key.
- [ ] `Refused`/`Budget` reach the guest as `llm("refused")`/`llm("budget")` (no trap), called
      exactly once (fake call count: no retry).
- [ ] `max_primitive_calls` and `max_primitive_time` return `limit` once exhausted, without
      calling the implementation; shared across a nested `do`; zeros rejected by `validate`;
      D29 updated (uncalibrated).
- [ ] Oversized guest inputs (prompt, text, description, name, target) → `limit`, fake not called.
- [ ] Doc comments cite §2.1 and D26 (primitive semantics).

## Tests to add first
Guest `use-primitives` exercising all five. `arc-host::tests::primitives_*` per criterion
(including `primitives_refused_*`, `primitives_call_cap_*`, `primitives_time_cap_*`,
`primitives_caps_shared_across_do`, `primitives_input_caps_*`); `arc-host::convert::tests::table`.

## Out of scope
- The `arc-llm` adapter (slice 06). Real tools. Choosing prompts for `extract`/`smart-convert`
  beyond a minimal template (M4/M5 tune them).

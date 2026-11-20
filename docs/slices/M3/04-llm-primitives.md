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

## Acceptance criteria
- [ ] With `NoPrimitives`, each primitive returns `unsupported` to the guest (no trap).
- [ ] With `FakePrimitives`, `lm`/`extract`/`smart-convert`/`invoke-tool` round-trip and the fake
      records the exact prompt/args.
- [ ] `convert` table test (ints, floats, thousands separators, percent, bool words, failures).
- [ ] `smart-convert` calls the model **only** when `convert` fails (fake call count).
- [ ] Oversized or invalid model output → `invalid-json`/truncation; deeply nested model JSON is
      rejected; nothing panics.
- [ ] A fake that sleeps longer than `guest_time_budget` does not time the guest out.
- [ ] No dependency on `arc-llm` in this slice.
- [ ] Doc comments cite §2.1 and D26 (primitive semantics).

## Tests to add first
Guest `use-primitives` exercising all five. `arc-host::tests::primitives_*` per criterion;
`arc-host::convert::tests::table`.

## Out of scope
- The `arc-llm` adapter (slice 06). Real tools. Choosing prompts for `extract`/`smart-convert`
  beyond a minimal template (M4/M5 tune them).

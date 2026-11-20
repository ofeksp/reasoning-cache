# Slice 06: `arc-llm` adapter for the primitives (M3)

**Branch:** `m3/06-arc-llm-adapter` **Depends on:** 04, **M2 slice 04 (`LlmClient`) merged**
**Reviewers:** spec, rust, tests, security

## Goal
`LlmPrimitives`: an implementation of `arc_host::Primitives` over `arc_llm::LlmClient`, so `lm`,
`extract` and `smart-convert`'s fallback can only reach the paid API through the budget guard.

## Paper reference
§2.1 (`lm`, `extract`, `smart_convert`); §3.4 (T is the small model). D4, D9, D26.

## Design (binding; revisit when M2/04's final API is on `main`)
- Lives in `arc-host` behind a cargo feature `llm` (default off) so `arc-host` stays usable
  without `arc-llm`, or in `arc-llm`; the lead picks based on the dependency direction once
  M2/04 lands and records it in D25.
- Constructed only from an existing `LlmClient` (no API key, no transport construction here, so
  no path around the guard). Role: T by default, per-primitive role configurable.
- The executor is sync (D25): the adapter holds a `tokio::runtime::Handle` and calls
  `handle.block_on(client.complete(…))` from the blocking executor thread; document that `invoke`
  must not run on a runtime worker thread, and test that misuse returns an error, not a deadlock
  or panic.
- Refusals (`LlmError::Refused`), budget refusals and transport errors → `PrimitiveError` → WIT
  `llm(...)`; messages never contain the API key or full prompt.
- Minimal prompt templates for `extract` and `smart-convert`, as `const`s, with the expected JSON
  reply shape; replies validated as in slice 04.

## Acceptance criteria
- [ ] With `LlmClient` over `FakeTransport`: `lm`, `extract`, `smart-convert` produce the expected
      requests (model, role effort, prompt contains the inputs) and map replies.
- [ ] Budget refusal → `llm("budget…")` to the guest; zero transport calls (fake call count).
- [ ] Refusal and API error → `llm(...)`; no key in any error/Debug output.
- [ ] No live calls, no new fixtures recorded.

## Tests to add first
`arc-host::llm::tests::*` per criterion, using `FakeTransport`/`LlmClient::fake`.

## Out of scope
- Recording replay fixtures (needs a live run and the user's OK).

# Handoff: M5 / 03b schema-enforced replies at the call sites (2026-11-24)

**Done:** M5/03 complete. PR a #151 (`arc-llm`, merged) and PR b #152 (`arc-build` call sites,
regenerated `arc-cli` build fixtures; merged with this handoff). Decisions: D61 (a)–(h) and the
three resolutions (re-ask scope decided by lead and manager at the user's request; narrower `V`
with a record branch; `structured_output_tokens` 4096 until calibrated).

## In flight
- none.

## Next
1. M5/04 `live-lite`: the first paid structured calls. It checks what offline tests cannot: the
   provider compiles every schema (grammar-size limit, 180 s timeout; Phase 2 unrolled to
   `max_depth`), Haiku 5.5 follows positional T `values`, and the injected-prompt size.
2. **PLAN follow-up (manager to record):** calibrate `structured_output_tokens` (D61 d,
   `config/prices.toml`, default 4096) from the first `live-lite` run: compare `usage.input_tokens`
   with the request's byte count on structured calls, then set the default with margin.
3. Follow-ups noted in PR #152 (not fixed, minor/info): `PhaseError::Request` can echo a model
   string for a fallback-unsupported error on a caller that skips the driver's model check; record
   names carry no text rules (objects with any keys were already allowed; sinks escape); a fallback
   content block is accepted when no fallbacks are configured (ignored). Target: next `arc-build`
   slice.

## Gotchas
- Phase 5 (B's candidate) is still free text with D37's extraction and re-asks; the structured
  path lives in `crates/arc-build/src/reply.rs`, selected per `Asker` mode.
- The decomposition handed to Phases 3–4 omits empty `children`, so a test that scripts a stored
  decomposition as B's reply must add `children: []` back (driver test helper does).
- Regenerate build fixtures only with the ignored
  `build::tests::fixtures::regenerate_the_committed_build_fixtures`; the committed-fixture test
  checks every B 1–4, J and T reply against its schema's fields.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build -p arc-cli
```

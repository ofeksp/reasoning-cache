# Handoff: M5 / 03a schema-enforced replies, `arc-llm` part (2026-11-24)

**Done:** M5/03 PR a (`arc-llm` wire types, schema subset check, model check, budget allowance,
replay key), PR #151 (merged with this handoff). Decisions: D61 (a)–(d) and the replay-key part
of (h); PR b appends the rest.

## In flight
- **PR b (`arc-build` call sites, `arc-cli` build fixtures):** spec
  `docs/slices/M5/03-schema-replies.md`, criteria B1–B8 and B6a. Not started: waits for (1) the
  manager to sequence its files with M5/02 (container, also `arc-build`): `crates/arc-build/src/
  {phases,prompts,judge,root,error,config,artifacts,lib}.rs`, a new schema module,
  `implement/tests.rs`, `crates/arc-cli/src/build/tests.rs`, `crates/arc-cli/tests/fixtures/build/*`,
  `docs/ARCHITECTURE.md`; (2) the user's answers to the spec's Open points 1 (semantic re-ask kept)
  and 2 (narrowed `V`, positional T `values`). Branch suggestion `m5/03b-schema-call-sites`.
- **Open point 3** (the injected-prompt allowance, `structured_output_tokens`, default 4096 in
  `config/prices.toml`): with the user. Codex rated it a blocker twice (spec and PR round 1); it is
  a number in config, so the answer changes no code unless the user picks "refuse until
  documented".

## Next
1. PR b as above. Build every schema once with `JsonSchema::checked` before the first paid call
   and pass `&JsonSchema` to `RoleConfig::structured_request` (no schema error can surface
   mid-build). Def names must match `[A-Za-z0-9_-]{1,64}`; `$ref` only `#/$defs/<name>`.
2. M5/04 `live-lite`: log `usage.input_tokens` against the request's byte count for structured
   calls, to calibrate `structured_output_tokens` (follow-up of this slice).

## Gotchas
- The workspace `serde_json` sorts object keys (no `preserve_order`, D6), so schemas are a
  hand-written ordered value; replay keys still come from the sorted canonical JSON. Property
  order reaches the key only because the check requires `required` to list properties in order;
  `$defs`/keyword order does not (accepted, D61 h).
- The implementer's first stop came before its background `gate test` finished; resume it.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm
```

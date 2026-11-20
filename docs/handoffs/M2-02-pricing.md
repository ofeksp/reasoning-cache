# Handoff: M2 / 02-pricing (2026-11-20)

**From:** M2 lead (app session, worktree `m2-model-clients-c62161`) **To:** next lead (via manager)

## Done
- 01-wire-types: PR #7. 05-record-replay: PR #19. See their handoffs.
- 02-pricing: `PriceTable`, `CallCost`, `MicroUsd` in `crates/arc-llm/src/pricing.rs`, and `config/prices.toml`
  (PR #18, merged, manager-approved). Round 1: spec, rust, tests reviews plus the manager's two blockers.
  Round 2: an adversarial upper-bound review.

## In flight
- 03-budget-guard: implementer running, branch `m2/03-budget-guard`.
- 06-onnx-embedder: PR #14, applying the final round-2 security fixes.

## Next
1. `03-budget-guard.md`, then `04-http-client.md`.

## Public API added (`arc_llm::pricing`)
- `PriceTable::bundled()` (compiled-in `config/prices.toml`), `from_env()` (`ARC_PRICES_PATH` overrides),
  `load(path)`, `from_toml_str`.
- `max_cost(&MessagesRequest) -> Result<MicroUsd, PricingError>` is a true upper bound by construction (D14):
  - UTF-8 request bytes, plus `max(max_tokens, opaque_block_tokens = 16000)` per thinking or redacted-thinking
    block (D24), priced at the max prompt rate over all tiers and components;
  - plus `max_tokens` × the max output rate;
  - summed over the fallback chain, × `server_default_bound` (1.1, the US-geo workspace default), rounded up;
  - an unknown model anywhere in the chain gives `UnknownModel` before anything is priced.
- `cost(&Usage, served_model) -> CallCost` never errors on unknown or non-standard input:
  - each attempt in `iterations` is priced at its own model and tier (D15/D16);
  - an unknown model is priced at the dearest rates and listed in `unknown_models()`;
  - a response `inference_geo` / `service_tier` / `speed` that isn't the default applies 1.1 / 2.0 / fallback ≥2.0
    and is listed in `nonstandard()`;
  - rounding is up, once per attempt.
- `CallCost::{total, by_model, unknown_models, nonstandard}` and `Display`. `MicroUsd` supports `Add`, `Sum`,
  `saturating_sub`, `checked_sub` and `Display` (dollars).

## Decisions made (and why)
- D14/D15 updated; D24 (opaque-block allowance) proposed. Recorded? yes.
- Rates verified on https://platform.claude.com/docs/en/about-claude/pricing (2026-11-20): US-geo 1.1× on all
  categories; Opus 5.5 fast $8/$40; Haiku's prompt length counts cache reads and writes.

## Watch item (manager)
- **Snapshot IDs.** An unexpected served model ID is priced at the dearest rate and flagged, and the guard then stops
  the run. Per the claude-api skill (`shared/models.md`), Opus 5.5 and Haiku 5.5 have no dated full ID, and
  `claude-haiku-5-5` is "a fixed ID with no date suffix and no separate alias", so responses echo the undated
  ID. Docs, not a live call, show the server-side fallback `to.model` is "the resolved ID".
  - Before enabling fallbacks (D17), add their targets (e.g. `claude-opus-5`) to `prices.toml`.
  - If a live run ever shows a dated ID, add an explicit alias list to `prices.toml`, not a prefix match.
- **Priority Tier** is unsupported on Opus 5.5 and Haiku 5.5, so `service_tier: "priority"` can't occur for the
  table's models.

## Gotchas
- `opaque_block_tokens` must be ≥ every role's `max_tokens`, including `ARC_MAX_TOKENS_<ROLE>` overrides. Raise it
  in `prices.toml` if a role is configured higher than 16000.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm pricing
```

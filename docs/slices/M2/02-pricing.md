# Slice 02: pricing (M2)

**Branch:** `m2/02-pricing` **Depends on:** 01
**Reviewers:** spec, rust, tests

## Goal
A price table loaded from config (not code), the actual cost of a response from its
`usage` (per attempt, per serving model), and a conservative **maximum** cost estimate
for a request before it is sent.

## Paper reference
Build× / Savings× cost reporting (§3.4, evaluation). Budget guard design in
`docs/ARCHITECTURE.md#budget-guard-m2`.

## Design
`crates/arc-llm/src/pricing.rs`. Table file: `config/prices.toml` (committed), compiled in
as `PriceTable::bundled()`; `PriceTable::from_env(lookup)` loads the file named by
`ARC_PRICES_PATH` instead when set; `PriceTable::load(path)` / `from_toml_str` for tests.
Money as integer **micro-dollars** (`u64`, newtype `MicroUsd` with saturating `Add`, `Sum`,
`saturating_sub`, `checked_sub`, `Display` in dollars via `f.pad`).

**Exact prices.** Every price and multiplier is read from its TOML literal text (via the
value's span), not an `f64`: a plain decimal `[0-9_]+(.[0-9_]+)?`, < 1e6, at most six
decimals, stored as integer micro-dollars per MTok (multipliers in millionths). `4.0000004`,
`0.1250001`, signs, exponents, `inf`/`nan` and strings are load errors. Each attempt's cost
is summed exactly in `u128` and rounded **up** once (recorded under D15).

Schema (prices in USD per MTok; tiers sorted by threshold; the committed file uses the
`[[models."…".tiers]]` array-of-tables form of the same data):
```toml
opaque_block_tokens = 16000   # optional, top level, D24; default 16000; >= every role's max_tokens

[modifiers]                   # optional; key `<field>_<value>`, field in
inference_geo_us = 1.1        #   service_tier | inference_geo | speed; each >= 1
speed_fast = 2.0
server_default_bound = 1.1   # max_cost factor (default 1.1), >= 1 and >= inference_geo_us
# fallback_multiplier = 2.0   # for any other non-standard value; default
                              #   max(2.0, largest above); must be >= both

[models."claude-opus-5-5"]
tiers = [ { max_prompt_tokens = "inf", input = 4.00, output = 20.00,
            cache_read = 0.20, cache_write_5m = 5.00, cache_write_1h = 8.00 } ]

[models."claude-haiku-5-5"]
tiers = [
  { max_prompt_tokens = 100000, input = 0.10, output = 0.50,
    cache_read = 0.01, cache_write_5m = 0.125, cache_write_1h = 0.20 },
  { max_prompt_tokens = "inf",  input = 0.50, output = 2.50,
    cache_read = 0.05, cache_write_5m = 0.625, cache_write_1h = 1.00 },
]
```
Source (header comment, cited on the modifiers):
<https://platform.claude.com/docs/en/about-claude/pricing>, read 2026-11-20. US-only
inference is 1.1x on all token categories (Claude 4.6+, both Haiku tiers); Opus 5.5 fast
mode is $8/$40 = 2x.

Rules:
- **Tier selection** (D15): prompt tokens = `input_tokens + cache_creation_input_tokens +
  cache_read_input_tokens`; pick the first tier whose `max_prompt_tokens >= prompt`. The
  whole attempt is billed at that tier; each iteration selects its own tier.
- **Actual cost** `PriceTable::cost(&Usage, served_model) -> CallCost` (infallible): if
  `usage.iterations` is present and non-empty, sum each iteration priced at **its own
  `model`** (D16) and ignore the top-level counts; otherwise price top-level usage at
  `served_model` (the response's `model`). Cache tokens are read **only** through the
  slice-01 accessors `cache_read_tokens()` and `cache_write_split() -> (5m, 1h)`; the split
  already counts a missing breakdown, or any remainder, as 1h.
  `CallCost` has private fields and accessors `total()`, `by_model()`, `unknown_models()`,
  `nonstandard()`, plus `Display` in dollars.
- **Unknown model at settle time**: never an error, never zero. Priced at the table's
  **dearest** rates (component-wise max over every model and tier) and listed in
  `unknown_models()`. Slice 03 records that cost, then raises an error.
- **Non-standard pricing at settle time**: `service_tier` (standard `"standard"`),
  `inference_geo` (`"global"`) and `speed` (`"standard"`) are read from the response
  usage's `extra`, the iteration's own value first, then the top-level one; compared
  case-insensitively. A non-standard value multiplies the whole attempt cost (all token
  categories, after tier selection) by `[modifiers]."<field>_<value>"`, or by
  `fallback_multiplier` if not listed (non-string values included), and is listed in
  `nonstandard()` as `field=value`. Slice 03 records the cost, then raises an error. A
  workspace default can apply these even when the request omits them.
- **Refusals** (D16): a refused attempt is priced like any other attempt (docs: some
  pre-output refusal categories are not billed; we count them anyway, conservative).
- **Max-cost estimate** `PriceTable::max_cost(&MessagesRequest) -> Result<MicroUsd, PricingError>` (D14):
  - every model (requested + fallbacks) is looked up first: any unknown one ->
    `PricingError::UnknownModel` before anything is priced,
  - prompt-token upper bound = UTF-8 byte length of the serialised request JSON (counted
    with a byte-counting writer; a token is never shorter than one byte), plus per opaque
    `thinking` / `redacted_thinking` input block `max(max_tokens, opaque_block_tokens)`
    (default 16000, the largest default role `max_tokens`, D19; D24), since those blocks are
    billed for content their bytes do not carry and may come from another role's turn,
  - every prompt token at `max(input, cache_read, cache_write_5m, cache_write_1h)` taken
    over **all** of the model's tiers; output = `max_tokens x` the max output rate over all
    tiers, so the bound holds by construction even for non-monotonic tables,
  - each model's bound is multiplied by `[modifiers] server_default_bound` (default 1.1,
    the US-only inference multiplier: the largest a workspace default can apply without
    the request asking; fast mode is a request parameter), rounded up,
  - with `fallbacks`, summed over the requested model and every fallback model.
    `FallbackEntry { model }` has no `max_tokens`, so every attempt uses the request's.
  - `MessagesRequest` cannot express `service_tier` / `inference_geo` / `speed`.
    `service_tier: "priority"` cannot come back for any model in the table: Priority Tier is
    not supported on Opus 5.5 or Haiku 5.5 (a Priority Tier request naming them fails
    validation). Any other unexpected non-standard value is priced with
    `fallback_multiplier`, flagged, and stops the run after that one call, so the overshoot
    is bounded to one call.
- **Model IDs** match exactly. Opus 5.5 and Haiku 5.5 IDs have no date suffix; an
  unexpected served ID (e.g. a dated snapshot) is priced at the dearest rates and flagged,
  which stops the run after that one call.
- Validation on load: at least one model; tiers non-empty, strictly ascending thresholds,
  exactly the last tier `"inf"`; exact prices as above; no unknown fields; modifier keys
  `<field>_<value>` with a known field, multipliers >= 1, `fallback_multiplier` >= 2 and >=
  every other multiplier, `server_default_bound` ≥ `inference_geo_us` when present. Load errors: `PricingError::Read { path }` (I/O error as
  `source`), `Parse { origin, source }`, `Invalid { origin, reason }`; `origin` is the file
  path when loaded from a file.

Deps: `toml` (+ `serde`).

## Acceptance criteria
- [ ] `config/prices.toml` contains Opus 5.5 and Haiku 5.5 (both tiers) and the
      `inference_geo_us` / `speed_fast` modifiers with the rates above, source URL and date.
- [ ] Haiku at 100 000 prompt tokens uses tier 1; at 100 001 uses tier 2 (whole call);
      iterations on either side of the boundary each get their own tier; tier-1 5m writes
      priced (100 000 -> 12 500 µ$).
- [ ] Cache read/write tokens priced at their rates; 1h vs 5m split honoured; missing
      breakdown -> 1h rate.
- [ ] A fallback response with `iterations` is priced per iteration at each iteration's
      model; the refused attempt is included.
- [ ] `max_cost` >= the actual cost of every hand-written fixture response for the same
      request (property-style test over the fixture set + random usage within bounds).
- [ ] `max_cost` uses the max over components and tiers (exact values for a `cache_read`-
      dearest, a `cache_write_5m`-dearest and a non-monotonic table).
- [ ] `max_cost` counts each opaque thinking block as `max(max_tokens, opaque_block_tokens)`
      prompt tokens (default 16000: `max_tokens` 64 + one block → 16 000).
- [ ] `max_cost` with fallbacks = sum over the chain.
- [ ] `max_cost` includes the `server_default_bound` factor (1.1), and bounds a response
      reporting `inference_geo: "us"` for a request that omitted it.
- [ ] Unknown model -> `max_cost` error (requested or any fallback); `cost` prices it at the
      dearest rates and flags it (top-level and iteration).
- [ ] Non-standard `inference_geo` / `service_tier` / `speed` in response usage -> priced with
      its multiplier (or the fallback), flagged; case-insensitive.
- [ ] Bad TOML (descending tiers, negative price, no `inf` tier, inexact price such as
      `4.0000004`, bad modifiers) -> load error naming the file.

## Tests to add first
- `arc_llm::pricing::tests::committed_table_has_documented_rates`
- `arc_llm::pricing::tests::haiku_tier_boundary_is_inclusive_100k`
- `arc_llm::pricing::tests::iterations_each_select_their_own_tier`
- `arc_llm::pricing::tests::cache_rates_and_ttl_split`
- `arc_llm::pricing::tests::fallback_iterations_priced_per_serving_model`
- `arc_llm::pricing::tests::refusal_attempt_is_counted`
- `arc_llm::pricing::tests::max_cost_upper_bounds_actual`
- `arc_llm::pricing::tests::max_cost_sums_fallback_chain`
- `arc_llm::pricing::tests::max_cost_takes_the_max_over_components_and_tiers`
- `arc_llm::pricing::tests::max_cost_counts_opaque_thinking_blocks`
- `arc_llm::pricing::tests::opaque_block_from_another_role_counts_the_default_allowance`
- `arc_llm::pricing::tests::max_cost_includes_the_server_default_bound`
- `arc_llm::pricing::tests::max_cost_rejects_any_unknown_model_up_front`
- `arc_llm::pricing::tests::unknown_model_is_priced_at_the_dearest_rates_and_flagged`
- `arc_llm::pricing::tests::nonstandard_usage_is_priced_with_multipliers_and_flagged`
- `arc_llm::pricing::tests::rejects_invalid_tables`
- `arc_llm::pricing::tests::load_errors_name_the_file_and_env_overrides_bundled`
- `arc_llm::pricing::tests::money_api`

## Out of scope
- Batch API discount (a batch `service_tier` is priced with the fallback multiplier and
  flagged), `count_tokens` (tighter estimates are a follow-up).

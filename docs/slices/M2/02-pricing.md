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
`crates/arc-llm/src/pricing.rs`. Table file: `config/prices.toml` (committed), loaded via
`PriceTable::from_toml_str` / `PriceTable::load(path)`. Path override: `ARC_PRICES_PATH`.
Money as integer **micro-dollars** (`u64`, newtype `Usd`/`MicroUsd`) to avoid float drift;
display as dollars.

Schema (one entry per model, prices in USD per MTok; tiers sorted by threshold):
```toml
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
(Source: Claude API docs, 2026-11: Opus 5.5 $4/$20, cache reads $0.20; Haiku 5.5 two rate
cards by prompt length, cache reads 0.1×, 5-min writes 1.25×, 1-hour writes 2× input.
Put the source and date in a comment at the top of the file.)

Rules:
- **Tier selection** (D15): prompt tokens = `input_tokens + cache_creation_input_tokens +
  cache_read_input_tokens`; pick the first tier whose `max_prompt_tokens >= prompt`. The
  whole call is billed at that tier.
- **Actual cost** `PriceTable::cost(&Usage, requested_model) -> Result<CallCost, PricingError>`:
  if `usage.iterations` is present, sum each iteration priced at **its own `model`** (D16);
  otherwise price top-level usage at the response's `model`. Cache writes use
  `cache_creation.ephemeral_1h_input_tokens` at the 1h rate and the rest at the 5m rate;
  if the breakdown is absent, price all writes at the 1h rate (conservative).
  `CallCost` keeps a per-model breakdown.
- **Refusals** (D16): a refused attempt is priced like any other attempt (docs: some
  pre-output refusal categories are not billed; we count them anyway, conservative).
- **Max-cost estimate** `PriceTable::max_cost(&MessagesRequest) -> Result<MicroUsd, PricingError>` (D14):
  - prompt-token upper bound = UTF-8 byte length of the serialised request JSON
    (a token is never shorter than one byte; conservative, no network call),
  - priced at the **highest** tier of the model for every component, input at
    `max(input, cache_write_1h)` per token, output = `max_tokens × output`,
  - with `fallbacks`, sum the estimate over the requested model and every fallback model
    (each attempt can be billed; a fallback entry's own `max_tokens` override if present).
- Unknown model anywhere (request, fallback, iteration) → `PricingError::UnknownModel`.
  Never default to zero.
- Validation on load: tiers non-empty, ascending thresholds, last tier `"inf"`,
  non-negative finite prices.

Deps: `toml` (+ `serde`).

## Acceptance criteria
- [ ] `config/prices.toml` contains Opus 5.5 and Haiku 5.5 (both tiers) with the rates above.
- [ ] Haiku at 100 000 prompt tokens uses tier 1; at 100 001 uses tier 2 (whole call).
- [ ] Cache read/write tokens priced at their rates; 1h vs 5m split honoured; missing
      breakdown → 1h rate.
- [ ] A fallback response with `iterations` is priced per iteration at each iteration's
      model; the refused attempt is included.
- [ ] `max_cost` ≥ the actual cost of every hand-written fixture response for the same
      request (property-style test over the fixture set + random usage within bounds).
- [ ] `max_cost` with fallbacks = sum over the chain.
- [ ] Unknown model → error, in `cost` and in `max_cost`.
- [ ] Bad TOML (descending tiers, negative price, no `inf` tier) → load error.

## Tests to add first
- `arc_llm::pricing::tests::haiku_tier_boundary_is_inclusive_100k`
- `arc_llm::pricing::tests::cache_rates_and_ttl_split`
- `arc_llm::pricing::tests::fallback_iterations_priced_per_serving_model`
- `arc_llm::pricing::tests::refusal_attempt_is_counted`
- `arc_llm::pricing::tests::max_cost_upper_bounds_actual`
- `arc_llm::pricing::tests::max_cost_sums_fallback_chain`
- `arc_llm::pricing::tests::unknown_model_is_an_error`
- `arc_llm::pricing::tests::rejects_invalid_tables`

## Out of scope
- Batch API discount, fast-mode pricing, `count_tokens` (tighter estimates are a follow-up).

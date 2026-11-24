use super::*;
use crate::wire::{
    ContentBlock, FallbackEntry, InputBlock, Message, MessageRole, MessagesResponse,
};
use crate::{Role, RoleConfig};
use serde_json::{Value, json};
use std::num::NonZeroU32;

const COMMITTED: &str = include_str!("../../../../config/prices.toml");
const OPUS: &str = "claude-opus-5-5";
const HAIKU: &str = "claude-haiku-5-5";
const SONNET: &str = "claude-sonnet-5";

/// Made-up Sonnet rates, only so the fallback fixture (Opus → Sonnet) can be priced.
const TEST_SONNET: &str = r#"
[[models."claude-sonnet-5".tiers]]
max_prompt_tokens = "inf"
input = 3.0
output = 15.0
cache_read = 0.30
cache_write_5m = 3.75
cache_write_1h = 6.0
"#;

fn committed() -> PriceTable {
    PriceTable::bundled().unwrap()
}

fn with_sonnet() -> PriceTable {
    PriceTable::from_toml_str(&format!("{COMMITTED}\n{TEST_SONNET}")).unwrap()
}

/// A one-model table `m` from `(max_prompt_tokens, input, output, read, w5m, w1h)` tiers.
fn table(tiers: &[(&str, &str, &str, &str, &str, &str)]) -> PriceTable {
    let mut s = String::new();
    #[allow(clippy::format_push_string)]
    for (max, i, o, r, w5, w1) in tiers {
        s += &format!(
            "[[models.m.tiers]]\nmax_prompt_tokens = {max}\ninput = {i}\noutput = {o}\n\
             cache_read = {r}\ncache_write_5m = {w5}\ncache_write_1h = {w1}\n"
        );
    }
    PriceTable::from_toml_str(&s).unwrap()
}

fn fixture(name: &str) -> MessagesResponse {
    let body = match name {
        "text" => include_str!("../../tests/fixtures/wire/text.json"),
        "thinking_text" => include_str!("../../tests/fixtures/wire/thinking_text.json"),
        "refusal" => include_str!("../../tests/fixtures/wire/refusal.json"),
        "fallback" => include_str!("../../tests/fixtures/wire/fallback.json"),
        "unknown_block" => include_str!("../../tests/fixtures/wire/unknown_block.json"),
        "unknown_stop_reason" => {
            include_str!("../../tests/fixtures/wire/unknown_stop_reason.json")
        }
        _ => unreachable!("no fixture {name}"),
    };
    serde_json::from_str(body).unwrap()
}

const FIXTURES: [&str; 6] = [
    "text",
    "thinking_text",
    "refusal",
    "fallback",
    "unknown_block",
    "unknown_stop_reason",
];

fn usage(v: Value) -> Usage {
    serde_json::from_value(v).unwrap()
}

fn cost(table: &PriceTable, model: &str, u: Value) -> u64 {
    table.cost(&usage(u), model).total().0
}

fn request(model: &str, prompt: &str, max_tokens: u32, fallbacks: &[&str]) -> MessagesRequest {
    let mut cfg = RoleConfig::default_for(Role::Source);
    cfg.model = model.to_owned();
    cfg.max_tokens = NonZeroU32::new(max_tokens).unwrap();
    let mut req = cfg.request(vec![], vec![Message::user(prompt)]).unwrap();
    req.fallbacks = (!fallbacks.is_empty()).then(|| {
        fallbacks
            .iter()
            .map(|m| FallbackEntry {
                model: (*m).to_owned(),
            })
            .collect()
    });
    req
}

/// A per-model bound of `v` µ$ times the default `server_default_bound` 1.1, rounded up.
fn x11(v: u64) -> u64 {
    (v * 11).div_ceil(10)
}

fn bytes(req: &MessagesRequest) -> u64 {
    u64::try_from(serde_json::to_vec(req).unwrap().len()).unwrap()
}

#[test]
fn committed_table_has_documented_rates() {
    let t = committed();
    // 1 MTok of each component, priced alone, is the per-MTok rate in micro-dollars.
    let mtok = 1_000_000;
    let opus = |k: &str| {
        cost(
            &t,
            OPUS,
            json!({"input_tokens": 0, "output_tokens": 0, k: mtok}),
        )
    };
    assert_eq!(opus("input_tokens"), 4_000_000);
    assert_eq!(opus("output_tokens"), 20_000_000);
    assert_eq!(opus("cache_read_input_tokens"), 200_000);
    assert_eq!(opus("cache_creation_input_tokens"), 8_000_000);
    // Haiku tier 2 (1 MTok > 100K); tier 1 checked in the boundary test.
    let haiku = |k: &str| {
        cost(
            &t,
            HAIKU,
            json!({"input_tokens": 0, "output_tokens": 0, k: mtok}),
        )
    };
    assert_eq!(haiku("input_tokens"), 500_000);
    assert_eq!(haiku("cache_read_input_tokens"), 50_000);
    assert_eq!(haiku("cache_creation_input_tokens"), 1_000_000);
    let w5 = json!({"input_tokens": 0, "output_tokens": 0, "cache_creation_input_tokens": mtok,
        "cache_creation": {"ephemeral_5m_input_tokens": mtok, "ephemeral_1h_input_tokens": 0}});
    assert_eq!(cost(&t, HAIKU, w5.clone()), 625_000);
    assert_eq!(cost(&t, OPUS, w5), 5_000_000);
    // Output alone keeps the prompt at 0 tokens: tier 1.
    assert_eq!(haiku("output_tokens"), 500_000);
    // Modifiers: US-only inference 1.1x, fast 2x, fallback defaults to max(2.0, largest).
    assert_eq!(t.multipliers["inference_geo_us"], 1_100_000);
    assert_eq!(t.multipliers["speed_fast"], 2_000_000);
    assert_eq!(t.multipliers.len(), 2);
    assert_eq!(t.fallback_multiplier, 2_000_000);
    assert_eq!(t.opaque_block_tokens, 16_000);
    assert_eq!(t.server_default_bound, 1_100_000);

    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config/prices.toml");
    assert_eq!(PriceTable::load(path).unwrap(), t);
    assert_eq!(PriceTable::from_toml_str(COMMITTED).unwrap(), t);
}

#[test]
fn haiku_tier_boundary_is_inclusive_100k() {
    let t = committed();
    // Prompt = input + cache writes + cache reads = 100 000: tier 1 for every component.
    let at = json!({"input_tokens": 50_000, "output_tokens": 1_000,
        "cache_read_input_tokens": 30_000, "cache_creation_input_tokens": 20_000});
    // 50k×0.10 + 30k×0.01 + 20k×0.20 (no breakdown → 1h) + 1k×0.50, in µ$.
    assert_eq!(cost(&t, HAIKU, at), 5_000 + 300 + 4_000 + 500);

    // One more input token: the whole call moves to tier 2, cache and output included.
    let over = json!({"input_tokens": 50_001, "output_tokens": 1_000,
        "cache_read_input_tokens": 30_000, "cache_creation_input_tokens": 20_000});
    // 25 000.5 + 1 500 + 20 000 + 2 500 = 49 000.5, rounded up.
    assert_eq!(cost(&t, HAIKU, over), 49_001);

    // Same boundary reached through a single component.
    let only = |n: u64| cost(&t, HAIKU, json!({"input_tokens": n, "output_tokens": 0}));
    assert_eq!(only(100_000), 10_000);
    assert_eq!(only(100_001), 50_001); // 50 000.5 rounded up

    // Tier-1 5-minute writes: 100 000 × $0.125/MTok.
    let w5 = json!({"input_tokens": 0, "output_tokens": 0,
        "cache_creation_input_tokens": 100_000,
        "cache_creation": {"ephemeral_5m_input_tokens": 100_000, "ephemeral_1h_input_tokens": 0}});
    assert_eq!(cost(&t, HAIKU, w5), 12_500);
}

#[test]
fn iterations_each_select_their_own_tier() {
    let t = committed();
    let u = json!({"input_tokens": 0, "output_tokens": 0, "iterations": [
        {"type": "message", "model": HAIKU, "input_tokens": 100_000, "output_tokens": 0},
        {"type": "message", "model": HAIKU, "input_tokens": 100_001, "output_tokens": 0}]});
    // Tier 1: 10 000. Tier 2: 50 000.5 → 50 001 (rounded per attempt).
    assert_eq!(cost(&t, HAIKU, u), 10_000 + 50_001);
}

#[test]
fn cache_rates_and_ttl_split() {
    let t = committed();
    let split = json!({"input_tokens": 0, "output_tokens": 0,
        "cache_read_input_tokens": 1_000_000, "cache_creation_input_tokens": 1_000_000,
        "cache_creation": {"ephemeral_5m_input_tokens": 600_000, "ephemeral_1h_input_tokens": 400_000}});
    // read 1M×0.20 + 600k×5 + 400k×8.
    assert_eq!(cost(&t, OPUS, split), 200_000 + 3_000_000 + 3_200_000);

    // Breakdown missing: all writes at the 1h rate.
    let missing = json!({"input_tokens": 0, "output_tokens": 0,
        "cache_creation_input_tokens": 1_000_000});
    assert_eq!(cost(&t, OPUS, missing), 8_000_000);

    // Breakdown short of the total: the remainder is priced at 1h (accessor rule).
    let short = json!({"input_tokens": 0, "output_tokens": 0,
        "cache_creation_input_tokens": 1_000_000,
        "cache_creation": {"ephemeral_5m_input_tokens": 500_000, "ephemeral_1h_input_tokens": 0}});
    assert_eq!(cost(&t, OPUS, short), 2_500_000 + 4_000_000);

    // A fixture with a real breakdown: 100×4 + 250×20 + 4096×0.20 + 2048×8 = 22 603.2 → up.
    assert_eq!(
        t.cost(&fixture("thinking_text").usage, OPUS).total(),
        MicroUsd(22_604)
    );
}

#[test]
fn fallback_iterations_priced_per_serving_model() {
    let t = with_sonnet();
    let r = fixture("fallback");
    let c = t.cost(&r.usage, &r.model);
    // Opus attempt: 40×4. Sonnet attempt: 40×3 + 30×15 + 10×0.30.
    assert_eq!(c.by_model()[OPUS], MicroUsd(160));
    assert_eq!(c.by_model()[SONNET], MicroUsd(120 + 450 + 3));
    assert_eq!(c.by_model().len(), 2);
    assert_eq!(c.total(), MicroUsd(733));
    assert!(c.unknown_models().is_empty() && c.nonstandard().is_empty());
    // With iterations present, the top-level model and totals are not priced again.
    assert_eq!(t.cost(&r.usage, HAIKU), c);

    // Two attempts on the same model are summed into one entry.
    let u = usage(
        json!({"input_tokens": 0, "output_tokens": 0, "iterations": [
        {"type": "message", "model": OPUS, "input_tokens": 10, "output_tokens": 0},
        {"type": "fallback_message", "model": OPUS, "input_tokens": 10, "output_tokens": 1}]}),
    );
    let c = t.cost(&u, OPUS);
    assert_eq!(c.by_model()[OPUS], MicroUsd(100));
    assert_eq!(c.total(), MicroUsd(100));
}

#[test]
fn refusal_attempt_is_counted() {
    let t = committed();
    let r = fixture("refusal");
    assert!(r.is_refusal());
    // 40 input tokens, no output: still billed (D16).
    assert_eq!(t.cost(&r.usage, &r.model).total(), MicroUsd(160));
    // The refused Opus attempt inside a fallback chain is counted too.
    let f = fixture("fallback");
    assert_eq!(
        with_sonnet().cost(&f.usage, &f.model).by_model()[OPUS],
        MicroUsd(160)
    );
}

/// `SplitMix64`: deterministic pseudo-random numbers for the property test.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % (n + 1)
    }
}

/// One attempt whose prompt is at most `prompt` tokens and output at most `out`.
fn random_attempt(rng: &mut Rng, model: &str, prompt: u64, out: u64) -> Value {
    let p = rng.below(prompt);
    let read = rng.below(p);
    let w5 = rng.below(p - read);
    let w1 = rng.below(p - read - w5);
    let mut a = json!({"type": "message", "model": model,
        "input_tokens": p - read - w5 - w1, "output_tokens": rng.below(out),
        "cache_read_input_tokens": read, "cache_creation_input_tokens": w5 + w1});
    if rng.below(1) == 1 {
        // US-only inference applied by a workspace default.
        a["inference_geo"] = json!("us");
    }
    if rng.below(1) == 1 {
        a["cache_creation"] =
            json!({"ephemeral_5m_input_tokens": w5, "ephemeral_1h_input_tokens": w1});
    }
    a
}

#[test]
fn max_cost_upper_bounds_actual() {
    let t = with_sonnet();
    // Hand-written fixtures: a request whose JSON is at least as long (in bytes) as the
    // fixture's prompt (in tokens), capped at the fixture's output.
    for name in FIXTURES {
        let r = fixture(name);
        let u = &r.usage.tokens;
        let prompt = u.input_tokens + u.cache_read_tokens() + u.cache_write_tokens();
        let prompt = usize::try_from(prompt).unwrap();
        let out = u32::try_from(u.output_tokens.max(1)).unwrap();
        let req = match name {
            "fallback" => request(OPUS, &"x".repeat(prompt), out, &[SONNET]),
            _ => request(&r.model, &"x".repeat(prompt), out, &[]),
        };
        let actual = t.cost(&r.usage, &r.model).total();
        assert!(t.max_cost(&req).unwrap() >= actual, "{name}");
    }

    // Random usage within the bounds, across both Haiku tiers and fallback chains.
    let mut rng = Rng(0x00C0_FFEE);
    let chains: [&[&str]; 4] = [&[OPUS], &[HAIKU], &[OPUS, SONNET], &[OPUS, HAIKU, SONNET]];
    for i in 0..500 {
        let chain = chains[i % chains.len()];
        let text = "y".repeat(usize::try_from(rng.below(250_000)).unwrap());
        let out = u32::try_from(rng.below(64_000).max(1)).unwrap();
        let req = request(chain[0], &text, out, &chain[1..]);
        let bound = bytes(&req);
        let attempts: Vec<Value> = chain
            .iter()
            .map(|m| random_attempt(&mut rng, m, bound, u64::from(out)))
            .collect();
        let u = usage(json!({"input_tokens": 0, "output_tokens": 0, "iterations": attempts}));
        let max = t.max_cost(&req).unwrap();
        let actual = t.cost(&u, chain[0]).total();
        assert!(max >= actual, "case {i}: max {max} < actual {actual}");
        // Same attempt priced alone, without iterations.
        let mut solo = attempts_first(&u);
        solo.iterations = None;
        assert!(max >= t.cost(&solo, chain[0]).total(), "case {i} solo");
    }
}

fn attempts_first(u: &Usage) -> Usage {
    let it = &u.iterations.as_ref().unwrap()[0];
    Usage {
        tokens: it.tokens,
        cache_creation: it.cache_creation,
        ..Usage::default()
    }
}

#[test]
fn max_cost_sums_fallback_chain() {
    let t = committed();
    let req = request(OPUS, "hello", 1_000, &[HAIKU]);
    let b = bytes(&req);
    // Opus: bytes × max(4, 8) + 1000 × 20. Haiku (max over tiers): bytes × 1.0 + 1000 × 2.5.
    assert_eq!(
        t.max_cost(&req).unwrap(),
        MicroUsd(x11(b * 8 + 20_000) + x11(b + 2_500))
    );

    // Without the fallback only the requested model is counted.
    let solo = request(OPUS, "hello", 1_000, &[]);
    assert_eq!(
        t.max_cost(&solo).unwrap(),
        MicroUsd(x11(bytes(&solo) * 8 + 20_000))
    );
    // Haiku is priced at its dearest tier even for a tiny prompt.
    let h = request(HAIKU, "hi", 2, &[]);
    assert_eq!(t.max_cost(&h).unwrap(), MicroUsd(x11(bytes(&h) + 5)));

    // The request type cannot ask for non-standard pricing.
    let wire = serde_json::to_value(&req).unwrap();
    for (field, _) in MODIFIER_FIELDS {
        assert!(wire.get(field).is_none(), "{field}");
    }
}

#[test]
fn max_cost_takes_the_max_over_components_and_tiers() {
    let req = |max_tokens| request("m", "hello", max_tokens, &[]);
    let b = bytes(&req(10));
    // cache_read is the dearest prompt rate.
    let t = table(&[("\"inf\"", "1", "2", "9", "3", "4")]);
    assert_eq!(t.max_cost(&req(10)).unwrap(), MicroUsd(x11(b * 9 + 20)));
    // cache_write_5m is the dearest prompt rate.
    let t = table(&[("\"inf\"", "1", "2", "3", "7", "4")]);
    assert_eq!(t.max_cost(&req(10)).unwrap(), MicroUsd(x11(b * 7 + 20)));
    // Non-monotonic: tier 1 is dearer than the "inf" tier, in prompt and output.
    let t = table(&[
        ("100", "6", "30", "1", "1", "1"),
        ("\"inf\"", "1", "2", "1", "1", "2"),
    ]);
    assert_eq!(t.max_cost(&req(10)).unwrap(), MicroUsd(x11(b * 6 + 300)));
    // Fractional rates round up once: (bytes × 0.5 + 3 × 0.5) × 1.1.
    let t = table(&[("\"inf\"", "0.5", "0.5", "0", "0", "0")]);
    assert_eq!(
        t.max_cost(&req(3)).unwrap(),
        MicroUsd(((bytes(&req(3)) + 3) * 55).div_ceil(100))
    );
}

#[test]
fn max_cost_counts_opaque_thinking_blocks() {
    let t = committed();
    let r = fixture("thinking_text");
    let mut req = request(OPUS, "q", 1_000, &[]);
    req.messages.push(Message {
        role: MessageRole::Assistant,
        content: r.content.iter().map(ContentBlock::to_input).collect(),
    });
    req.messages.push(Message::user("next"));
    let b = bytes(&req);
    // One thinking + one redacted_thinking block: 2 × max(1 000, 16 000 default) tokens.
    assert_eq!(
        t.max_cost(&req).unwrap(),
        MicroUsd(x11((b + 2 * 16_000) * 8 + 1_000 * 20))
    );
    // A smaller table value never goes below the request's own max_tokens.
    let small = PriceTable::from_toml_str(&format!("opaque_block_tokens = 50\n{COMMITTED}"));
    assert_eq!(
        small.unwrap().max_cost(&req).unwrap(),
        MicroUsd(x11((b + 2 * 1_000) * 8 + 1_000 * 20))
    );
    // A request with a larger max_tokens counts its own.
    let mut big = req.clone();
    big.max_tokens = NonZeroU32::new(20_000).unwrap();
    let bb = bytes(&big);
    assert_eq!(
        t.max_cost(&big).unwrap(),
        MicroUsd(x11((bb + 2 * 20_000) * 8 + 20_000 * 20))
    );
}

#[test]
fn opaque_block_from_another_role_counts_the_default_allowance() {
    // A small-max_tokens request (e.g. T at 64) carrying one block from a 16 000-token turn.
    let t = committed();
    let mut req = request(HAIKU, "q", 64, &[]);
    req.messages.push(Message {
        role: MessageRole::Assistant,
        content: vec![ContentBlock::RedactedThinking { data: "x".into() }.into_input()],
    });
    req.messages.push(Message::user("next"));
    let b = bytes(&req);
    // Haiku dearest prompt rate 1.00, output 2.50: (b + 16 000) × 1 + 64 × 2.5, × 1.1.
    assert_eq!(t.max_cost(&req).unwrap(), MicroUsd(x11(b + 16_000 + 160)));
}

#[test]
fn unknown_model_is_priced_at_the_dearest_rates_and_flagged() {
    // Dearest over every model, tier and component: input 5 (b), output 9 (a tier 1),
    // read 0.5 (a top), 5m 6 (b), 1h 7 (a tier 1).
    let t = PriceTable::from_toml_str(
        "[[models.a.tiers]]\nmax_prompt_tokens = 10\ninput = 1\noutput = 9\ncache_read = 0.1\n\
         cache_write_5m = 1\ncache_write_1h = 7\n\
         [[models.a.tiers]]\nmax_prompt_tokens = \"inf\"\ninput = 1\noutput = 1\n\
         cache_read = 0.5\ncache_write_5m = 1\ncache_write_1h = 1\n\
         [[models.b.tiers]]\nmax_prompt_tokens = \"inf\"\ninput = 5\noutput = 2\n\
         cache_read = 0.2\ncache_write_5m = 6\ncache_write_1h = 2\n",
    )
    .unwrap();
    let mtok = 1_000_000;
    let all = json!({"input_tokens": mtok, "output_tokens": mtok, "cache_read_input_tokens": mtok,
        "cache_creation_input_tokens": 2 * mtok,
        "cache_creation": {"ephemeral_5m_input_tokens": mtok, "ephemeral_1h_input_tokens": mtok}});
    let dearest = 5_000_000 + 9_000_000 + 500_000 + 6_000_000 + 7_000_000;

    // Unknown top-level served model.
    let c = t.cost(&usage(all.clone()), "gpt-x");
    assert_eq!(c.total(), MicroUsd(dearest));
    assert_eq!(c.unknown_models(), ["gpt-x"]);

    // Unknown iteration model next to a known one.
    let mut it = all.clone();
    it["type"] = json!("fallback_message");
    it["model"] = json!("gpt-x");
    let u = json!({"input_tokens": 0, "output_tokens": 0, "iterations": [
        {"type": "message", "model": "b", "input_tokens": 1, "output_tokens": 0}, it]});
    let c = t.cost(&usage(u), "b");
    assert_eq!(c.by_model()["gpt-x"], MicroUsd(dearest));
    assert_eq!(c.by_model()["b"], MicroUsd(5));
    assert_eq!(c.unknown_models(), ["gpt-x"]);

    // The committed fallback fixture: Sonnet is not priced, so Opus rates (dearest) apply.
    let f = fixture("fallback");
    let c = committed().cost(&f.usage, &f.model);
    assert_eq!(c.unknown_models(), [SONNET]);
    assert_eq!(c.by_model()[SONNET], MicroUsd(40 * 4 + 30 * 20 + 2)); // 10 × 0.20 read
}

#[test]
fn max_cost_rejects_any_unknown_model_up_front() {
    let t = committed();
    let unknown = |req: &MessagesRequest| match t.max_cost(req) {
        Err(PricingError::UnknownModel(m)) => m,
        other => panic!("expected UnknownModel, got {other:?}"),
    };
    assert_eq!(unknown(&request("gpt-x", "hi", 10, &[])), "gpt-x");
    assert_eq!(unknown(&request(OPUS, "hi", 10, &[SONNET])), SONNET);
    assert_eq!(unknown(&request(OPUS, "hi", 10, &[HAIKU, "x", "y"])), "x");
}

#[test]
fn nonstandard_usage_is_priced_with_multipliers_and_flagged() {
    let t = committed();
    let base = json!({"input_tokens": 1_000_000, "output_tokens": 0}); // 4 000 000 µ$
    let with = |extra: Value| {
        let mut u = base.clone();
        u.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        t.cost(&usage(u), OPUS)
    };
    // US-only inference reported by the response (the request never sets it): × 1.1.
    let c = with(json!({"inference_geo": "us"}));
    assert_eq!(c.total(), MicroUsd(4_400_000));
    assert_eq!(c.nonstandard(), ["inference_geo=us"]);
    // Unknown service tier: fallback multiplier (2.0).
    let c = with(json!({"service_tier": "priority"}));
    assert_eq!(c.total(), MicroUsd(8_000_000));
    assert_eq!(c.nonstandard(), ["service_tier=priority"]);
    // Non-string values are non-standard too.
    assert_eq!(
        with(json!({"service_tier": null})).nonstandard(),
        ["service_tier=null"]
    );
    // Fast mode, case-insensitive: × 2.0. Combined with US-only: × 2.2.
    let c = with(json!({"speed": "FAST"}));
    assert_eq!(c.total(), MicroUsd(8_000_000));
    assert_eq!(c.nonstandard(), ["speed=fast"]);
    let c = with(json!({"speed": "fast", "inference_geo": "US"}));
    assert_eq!(c.total(), MicroUsd(8_800_000));
    // Standard values (any case) and unrelated fields: no multiplier, not flagged.
    let c = with(
        json!({"service_tier": "standard", "inference_geo": "Global",
        "speed": "standard", "other": 1}),
    );
    assert_eq!(c.total(), MicroUsd(4_000_000));
    assert_eq!(c.nonstandard(), [] as [String; 0]);
    // Per iteration, falling back to the top-level value; rounded up once per attempt.
    let u = json!({"input_tokens": 0, "output_tokens": 0, "inference_geo": "us", "iterations": [
        {"type": "message", "model": OPUS, "input_tokens": 1, "output_tokens": 0},
        {"type": "message", "model": OPUS, "input_tokens": 1, "output_tokens": 0,
         "inference_geo": "global"}]});
    assert_eq!(cost(&t, OPUS, u), 5 + 4); // 4.4 → 5, then 4
    // Configured multipliers and an explicit fallback.
    let t = PriceTable::from_toml_str(&format!(
        "[modifiers]\nservice_tier_batch = 1.5\nfallback_multiplier = 3\n\n{TEST_SONNET}"
    ))
    .unwrap();
    let c = |tier: &str| {
        let u = json!({"input_tokens": 1_000_000, "output_tokens": 0, "service_tier": tier});
        cost(&t, SONNET, u)
    };
    assert_eq!(c("batch"), 4_500_000);
    assert_eq!(c("flex"), 9_000_000);
}

#[test]
fn rejects_invalid_tables() {
    let tier = |max: &str, input: &str| {
        format!(
            "[[models.m.tiers]]\nmax_prompt_tokens = {max}\ninput = {input}\noutput = 1.0\n\
             cache_read = 0.1\ncache_write_5m = 1.25\ncache_write_1h = 2.0\n"
        )
    };
    let invalid = |s: &str| {
        assert!(
            PriceTable::from_toml_str(s).is_err(),
            "accepted invalid table:\n{s}"
        );
    };
    assert!(PriceTable::from_toml_str(&tier("\"inf\"", "1.0")).is_ok());
    assert!(PriceTable::from_toml_str(&tier("\"inf\"", "4")).is_ok());
    assert!(PriceTable::from_toml_str(&tier("\"inf\"", "1_000.000_001")).is_ok());
    // Descending and equal thresholds.
    invalid(&(tier("200", "1.0") + &tier("100", "1.0") + &tier("\"inf\"", "1.0")));
    invalid(&(tier("100", "1.0") + &tier("100", "1.0") + &tier("\"inf\"", "1.0")));
    // Negative, NaN, infinite, exponent, string, too large and sub-micro-dollar prices.
    for bad in [
        "-1.0",
        "nan",
        "inf",
        "1e3",
        "\"4.0\"",
        "1000000.0",
        "0.0000001",
        "4.0000004",
        "0.1250001",
    ] {
        invalid(&tier("\"inf\"", bad));
    }
    // No "inf" tier, "inf" not last, wrong spelling, no tiers, no models at all.
    invalid(&tier("100", "1.0"));
    invalid(&(tier("\"inf\"", "1.0") + &tier("100", "1.0")));
    invalid(&tier("\"infinity\"", "1.0"));
    invalid("[models.m]\ntiers = []\n");
    invalid("");
    // Unknown and missing fields, malformed TOML.
    invalid(&(tier("\"inf\"", "1.0") + "batch = 0.5\n"));
    invalid("[[models.m.tiers]]\nmax_prompt_tokens = \"inf\"\ninput = 1.0\n");
    invalid("[[models.m.tiers]");
    // Modifiers: below 1, unknown field, fallback below 2 or below another multiplier.
    let m = |mods: &str| format!("[modifiers]\n{mods}\n{}", tier("\"inf\"", "1.0"));
    assert!(PriceTable::from_toml_str(&m("speed_fast = 2.5\nfallback_multiplier = 2.5")).is_ok());
    invalid(&m("speed_fast = 0.5"));
    invalid(&m("color_red = 1.5"));
    invalid(&m("speed_ = 1.5"));
    invalid(&m("server_default_bound = 0.9"));
    invalid(&m("inference_geo_us = 1.1\nserver_default_bound = 1.0"));
    assert!(
        PriceTable::from_toml_str(&m("inference_geo_us = 1.1\nserver_default_bound = 1.1")).is_ok()
    );
    invalid(&m("fallback_multiplier = 1.5"));
    invalid(&m("speed_fast = 3.0\nfallback_multiplier = 2.5"));
}

#[test]
fn load_errors_name_the_file_and_env_overrides_bundled() {
    let missing = "/nonexistent/arc/prices.toml";
    let err = PriceTable::load(missing).unwrap_err();
    assert!(matches!(err, PricingError::Read { .. }));
    assert!(err.to_string().contains(missing), "{err}");

    let dir = std::env::temp_dir().join(format!("arc-pricing-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (bad_toml, bad_rule) = (dir.join("syntax.toml"), dir.join("rule.toml"));
    std::fs::write(&bad_toml, "[[models").unwrap();
    std::fs::write(&bad_rule, "[[models.m.tiers]]\nmax_prompt_tokens = 1\ninput = 1\noutput = 1\ncache_read = 1\ncache_write_5m = 1\ncache_write_1h = 1\n").unwrap();
    for path in [&bad_toml, &bad_rule] {
        let err = PriceTable::load(path).unwrap_err();
        assert!(
            err.to_string().contains(&path.display().to_string()),
            "{err}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();

    assert_eq!(PriceTable::from_env(|_| None).unwrap(), committed());
    assert_eq!(
        PriceTable::from_env(|_| Some(" ".into())).unwrap(),
        committed()
    );
    let set = |k: &str| (k == "ARC_PRICES_PATH").then(|| missing.to_owned());
    assert!(matches!(
        PriceTable::from_env(set),
        Err(PricingError::Read { .. })
    ));
}

#[test]
fn money_api() {
    assert_eq!(MicroUsd(0).to_string(), "$0.000000");
    assert_eq!(MicroUsd(733).to_string(), "$0.000733");
    assert_eq!(MicroUsd(12_345_678).to_string(), "$12.345678");
    assert_eq!(format!("{:>12}|", MicroUsd(1)), "   $0.000001|");
    assert_eq!(MicroUsd(5) + MicroUsd(u64::MAX), MicroUsd(u64::MAX));
    assert_eq!(MicroUsd(3).saturating_sub(MicroUsd(5)), MicroUsd::ZERO);
    assert_eq!(MicroUsd(5).checked_sub(MicroUsd(3)), Some(MicroUsd(2)));
    assert_eq!(MicroUsd(3).checked_sub(MicroUsd(5)), None);
    assert_eq!(
        [MicroUsd(1), MicroUsd(2)].into_iter().sum::<MicroUsd>(),
        MicroUsd(3)
    );
    let c = committed().cost(&usage(json!({"input_tokens": 1, "output_tokens": 0})), OPUS);
    assert_eq!(c.to_string(), "$0.000004");
}

#[test]
fn max_cost_includes_the_server_default_bound() {
    let t = committed();
    let req = request(OPUS, "hello", 1_000, &[]);
    let b = bytes(&req);
    assert_eq!(t.max_cost(&req).unwrap(), MicroUsd(x11(b * 8 + 20_000)));
    // Extremal response for the same request: every prompt token a 1h write, full output,
    // US-only inference from a workspace default (the request omitted it). Equal, not over.
    let worst = json!({"input_tokens": 0, "output_tokens": 1_000,
        "cache_creation_input_tokens": b, "inference_geo": "us"});
    let c = t.cost(&usage(worst), OPUS);
    assert_eq!(c.nonstandard(), ["inference_geo=us"]);
    assert_eq!(c.total(), t.max_cost(&req).unwrap());
    // Without `inference_geo_us`, a bound of 1.0 is allowed and removes the factor.
    let t = PriceTable::from_toml_str(&format!(
        "[modifiers]\nserver_default_bound = 1.0\n\n{TEST_SONNET}"
    ))
    .unwrap();
    let req = request(SONNET, "hello", 1_000, &[]);
    assert_eq!(
        t.max_cost(&req).unwrap(),
        MicroUsd(bytes(&req) * 6 + 15_000)
    );
}

/// A request on `model` whose second message carries `block` (an assistant turn).
fn echoing(model: &str, max_tokens: u32, block: InputBlock) -> MessagesRequest {
    let mut req = request(model, "q", max_tokens, &[]);
    req.messages.push(Message {
        role: MessageRole::Assistant,
        content: vec![block],
    });
    req.messages.push(Message::user("next"));
    req
}

/// Every way to build an opaque block whose wire JSON is the same (D48, A1).
fn opaque_variants() -> Vec<(&'static str, Vec<InputBlock>)> {
    let thinking = json!({"type": "thinking", "thinking": "", "signature": "sig=="});
    let redacted = json!({"type": "redacted_thinking", "data": "opaque=="});
    vec![
        (
            "thinking",
            vec![
                InputBlock::Thinking {
                    thinking: Some(String::new()),
                    signature: "sig==".into(),
                },
                InputBlock::Raw(ContentBlock::Thinking {
                    thinking: Some(String::new()),
                    signature: "sig==".into(),
                }),
                InputBlock::Raw(ContentBlock::Unknown(thinking)),
            ],
        ),
        (
            "redacted_thinking",
            vec![
                InputBlock::RedactedThinking {
                    data: "opaque==".into(),
                },
                InputBlock::Raw(ContentBlock::RedactedThinking {
                    data: "opaque==".into(),
                }),
                InputBlock::Raw(ContentBlock::Unknown(redacted)),
            ],
        ),
    ]
}

#[test]
fn equal_wire_equal_estimate() {
    let t = committed();
    for (kind, variants) in opaque_variants() {
        let reqs: Vec<MessagesRequest> = variants
            .into_iter()
            .map(|b| echoing(HAIKU, 64, b))
            .collect();
        let wire = serde_json::to_vec(&reqs[0]).unwrap();
        let typed = t.max_cost(&reqs[0]).unwrap();
        // Haiku dearest prompt 1.00: at least the allowance alone, × 1.1.
        assert!(typed >= MicroUsd(x11(16_000)), "{kind}: {typed}");
        // Typed and `Raw(ContentBlock::..)` serialise to identical bytes.
        assert_eq!(serde_json::to_vec(&reqs[1]).unwrap(), wire, "{kind}");
        for (i, r) in reqs.iter().enumerate() {
            // `Raw(Unknown(Value))` sorts its keys: the same JSON and length, other order.
            let bytes = serde_json::to_vec(r).unwrap();
            assert_eq!(bytes.len(), wire.len(), "{kind} variant {i}");
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(v, serde_json::from_slice::<Value>(&wire).unwrap());
            assert_eq!(t.max_cost(r).unwrap(), typed, "{kind} variant {i}");
        }
    }
}

#[test]
fn max_cost_stays_total_for_free_callers() {
    // arc-build's BuildBudget meters free clients through `max_cost` (D43 e): an
    // unboundable block type or a large max_tokens still gets an estimate here; the paid
    // refusal lives in the budget guard (D48).
    let t = committed();
    let image = json!({"type": "image", "source": {"type": "base64", "data": "AAAA"}});
    let req = echoing(HAIKU, 64, InputBlock::Raw(ContentBlock::Unknown(image)));
    assert_eq!(t.max_cost(&req).unwrap(), MicroUsd(x11(bytes(&req) + 160)));
    let big = request(OPUS, "q", 32_000, &[]);
    assert!(t.max_cost(&big).is_ok());
}

#[test]
fn unknown_top_level_model_with_known_iterations_is_flagged() {
    let t = committed();
    let u = usage(
        json!({"input_tokens": 0, "output_tokens": 0, "iterations": [
            {"type": "message", "model": OPUS, "input_tokens": 100, "output_tokens": 10},
            {"type": "fallback_message", "model": HAIKU, "input_tokens": 100, "output_tokens": 10},
        ]}),
    );
    let opus = cost(&t, OPUS, json!({"input_tokens": 100, "output_tokens": 10}));
    let haiku = cost(&t, HAIKU, json!({"input_tokens": 100, "output_tokens": 10}));
    let c = t.cost(&u, "claude-mystery-1");
    assert_eq!(c.unknown_models(), ["claude-mystery-1"]);
    assert_eq!(c.total().0, opus + haiku, "each iteration priced once");
    assert!(!c.by_model().contains_key("claude-mystery-1"));
    // A served model in the table adds no flag.
    assert_eq!(t.cost(&u, HAIKU).unknown_models(), [""; 0]);
}

/// Rebuild a stored replay request as a `MessagesRequest` (blocks as `Raw`, which
/// serialise verbatim); the caller checks that it serialises back to the stored JSON.
fn stored_request(v: &Value) -> MessagesRequest {
    use crate::wire::{Effort, OutputConfig, SystemBlock, Thinking, ThinkingDisplay};
    let text = |b: &Value| b["text"].as_str().unwrap().to_owned();
    let messages = v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| Message {
            role: serde_json::from_value(m["role"].clone()).unwrap(),
            content: m["content"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| InputBlock::Raw(serde_json::from_value(b.clone()).unwrap()))
                .collect(),
        })
        .collect();
    let display: ThinkingDisplay =
        serde_json::from_value(v["thinking"]["display"].clone()).unwrap();
    let effort: Effort = serde_json::from_value(v["output_config"]["effort"].clone()).unwrap();
    let max_tokens = u32::try_from(v["max_tokens"].as_u64().unwrap()).unwrap();
    MessagesRequest {
        model: v["model"].as_str().unwrap().to_owned(),
        max_tokens: NonZeroU32::new(max_tokens).unwrap(),
        messages,
        system: v["system"]
            .as_array()
            .map(|s| s.iter().map(|b| SystemBlock::text(text(b))).collect()),
        thinking: Some(Thinking::Adaptive { display }),
        output_config: Some(OutputConfig::effort(effort)),
        cache_control: None,
        fallbacks: v["fallbacks"].as_array().map(|f| {
            f.iter()
                .map(|e| FallbackEntry {
                    model: e["model"].as_str().unwrap().to_owned(),
                })
                .collect()
        }),
    }
}

#[test]
fn fixtures_price_bound() {
    // Regression guard on recorded pairs: the estimate of each stored request bounds the
    // cost of its stored response. Every model a fixture names must be priced; the fallback
    // fixture's `claude-opus-5` gets made-up rates (it is not in the committed table, D17).
    let opus5 = TEST_SONNET.replace("claude-sonnet-5", "claude-opus-5");
    let t = PriceTable::from_toml_str(&format!("{COMMITTED}\n{opus5}")).unwrap();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/replay");
    let mut checked = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let fixture: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        if fixture["status"] != 200 {
            continue;
        }
        let req = stored_request(&fixture["request"]);
        assert_eq!(
            serde_json::to_value(&req).unwrap(),
            fixture["request"],
            "{path:?}"
        );
        let resp: MessagesResponse =
            serde_json::from_str(fixture["body"].as_str().unwrap()).unwrap();
        let actual = t.cost(&resp.usage, &resp.model);
        assert_eq!(actual.unknown_models(), [""; 0], "{path:?}");
        let max = t.max_cost(&req).unwrap();
        assert!(
            max >= actual.total(),
            "{path:?}: {max} < {}",
            actual.total()
        );
        checked += 1;
    }
    assert!(checked >= 4, "{checked} fixtures");
}

#[test]
fn cross_role_echo_bound() {
    // Two producer turns at the allowance (max_tokens 16 000 each, all of it hidden
    // thinking), each leaving one opaque block, echoed into a request with a small
    // max_tokens (64). Opus has one tier, so its dearest rates are the billed ones. The echo call is billed, independently of how the request was
    // built: a fixed visible prompt plus `opaque_block_tokens` hidden prompt tokens per
    // echoed block, and its full output, all at the dearest rates. An estimator that counts only the last turn's
    // block, or prices blocks by Rust variant, falls short.
    const VISIBLE: u64 = 300;
    let t = committed();
    assert_eq!(t.opaque_block_tokens, 16_000);
    // Extremal billing (as in `max_cost_includes_the_server_default_bound`): every prompt
    // token a 1h cache write, US-only inference from a workspace default.
    let billed = usage(json!({"input_tokens": 0, "output_tokens": 64,
        "cache_creation_input_tokens": VISIBLE + 2 * 16_000, "inference_geo": "us"}));
    let actual = t.cost(&billed, OPUS).total();
    for (kind, variants) in opaque_variants() {
        for (i, block) in variants.into_iter().enumerate() {
            let mut req = echoing(OPUS, 64, block.clone());
            req.messages.push(Message {
                role: MessageRole::Assistant,
                content: vec![block],
            });
            req.messages.push(Message::user("again"));
            // The fixed figure is a plausible bill: a token is at least one byte.
            assert!(
                bytes(&req) >= VISIBLE,
                "{kind} variant {i}: {}",
                bytes(&req)
            );
            let max = t.max_cost(&req).unwrap();
            assert!(max >= actual, "{kind} variant {i}: {max} < {actual}");
        }
    }
}

/// quality/07 item 4: [`json_len`] is the length `serde_json::to_vec` gives, in bytes (not
/// characters), without a buffer.
#[test]
fn json_len_is_the_serialised_byte_length() {
    let req = request(OPUS, "héllo ✓ \"quoted\" <tag>", 1_000, &[HAIKU]);
    assert_eq!(json_len(&req).unwrap(), bytes(&req));
    let text = json!(["é", {"k": "✓"}]);
    assert_eq!(json_len(&text).unwrap(), 18);
    assert_eq!(
        json_len(&text).unwrap(),
        serde_json::to_vec(&text).unwrap().len() as u64
    );
    assert_eq!(json_len("").unwrap(), 2);
}

/// quality/07 item 4: [`PriceTable::max_cost_counted`] counts the request once and prices it
/// with that count: the count is there even when pricing fails, and the estimate is
/// [`PriceTable::max_cost`]'s.
#[test]
fn max_cost_counted_counts_independently_of_pricing() {
    let t = committed();
    let req = request(OPUS, "hello ✓", 1_000, &[HAIKU]);
    let (count, estimate) = t.max_cost_counted(&req);
    assert_eq!(count, Some(bytes(&req)));
    assert_eq!(estimate.unwrap(), t.max_cost(&req).unwrap());
    let unknown = request("no-such-model", "hello ✓", 1_000, &[]);
    let (count, estimate) = t.max_cost_counted(&unknown);
    assert_eq!(count, Some(bytes(&unknown)));
    assert!(
        matches!(estimate, Err(PricingError::UnknownModel(ref m)) if m == "no-such-model"),
        "{estimate:?}"
    );
    assert!(matches!(
        t.max_cost(&unknown),
        Err(PricingError::UnknownModel(_))
    ));
}

/// quality/07 round 2: pricing looks every model up before it counts the request's bytes, so
/// [`PriceTable::max_cost`] does not serialise a request it refuses for an unknown model.
#[test]
fn models_are_looked_up_before_the_bytes_are_counted() {
    let t = with_sonnet();
    for req in [
        request("no-such-model", "hello", 10, &[]),
        request(OPUS, "hello", 10, &["no-such-fallback"]),
    ] {
        let r = t.bound(&req, || panic!("counted before the model lookup"));
        assert!(matches!(r, Err(PricingError::UnknownModel(_))), "{r:?}");
    }
    let req = request(OPUS, "hello", 10, &[SONNET]);
    assert_eq!(
        t.bound(&req, || json_len(&req)).unwrap(),
        t.max_cost(&req).unwrap()
    );
}

// M5/03 (D61 d): the structured-output allowance in the max-cost estimate.

/// Opus at exactly 1 and Haiku at exactly 3 micro-dollars per prompt token, nothing per
/// output token, no server-default multiplier: `max_cost` in micro-dollars is then the
/// prompt-token bound times each model's rate, summed over the chain.
fn unit_table(structured: Option<&str>) -> String {
    let tier = |m: &str, rate: &str| {
        format!(
            "[[models.\"{m}\".tiers]]\nmax_prompt_tokens = \"inf\"\ninput = {rate}\noutput = 0\n\
             cache_read = 0\ncache_write_5m = 0\ncache_write_1h = 0\n"
        )
    };
    let head = structured.map_or_else(String::new, |n| format!("structured_output_tokens = {n}\n"));
    format!(
        "{head}[modifiers]\nserver_default_bound = 1.0\n{}{}",
        tier(OPUS, "1.0"),
        tier(HAIKU, "3.0")
    )
}

fn structured(fallbacks: &[&str], schema: &crate::SchemaValue) -> MessagesRequest {
    let mut cfg = RoleConfig::default_for(Role::Judge);
    cfg.fallbacks = fallbacks.iter().map(|m| (*m).to_owned()).collect();
    cfg.structured_request(
        vec![],
        vec![Message::user("judge this")],
        &crate::JsonSchema::checked(schema).unwrap(),
    )
    .unwrap()
}

fn small_schema() -> crate::SchemaValue {
    crate::SchemaValue::object([("pass", crate::SchemaValue::boolean())])
}

fn large_schema() -> crate::SchemaValue {
    use crate::SchemaValue;
    SchemaValue::object([
        ("pass", SchemaValue::boolean()),
        ("critiques", SchemaValue::array(SchemaValue::string())),
    ])
}

#[test]
fn max_cost_adds_structured_output_tokens() {
    let t = PriceTable::from_toml_str(&unit_table(None)).unwrap();
    assert_eq!(t.structured_output_tokens(), 4096, "default");
    let (small, large) = (
        structured(&[], &small_schema()),
        structured(&[], &large_schema()),
    );
    let bytes = |r: &MessagesRequest| json_len(r).unwrap();
    // The formatted request's own bytes (schema included) plus the allowance.
    assert_eq!(t.max_cost(&small).unwrap().0, bytes(&small) + 4096);
    assert_eq!(t.max_cost(&large).unwrap().0, bytes(&large) + 4096);
    // Two schemas of different size differ by their byte difference.
    assert!(bytes(&large) > bytes(&small));
    assert_eq!(
        t.max_cost(&large).unwrap().0 - t.max_cost(&small).unwrap().0,
        bytes(&large) - bytes(&small)
    );
    // Once per model in the fallback chain, each at its own dearest prompt rate.
    let chain = structured(&[HAIKU], &small_schema());
    let per_model = bytes(&chain) + 4096;
    assert_eq!(t.max_cost(&chain).unwrap().0, per_model + 3 * per_model);
    assert_eq!(
        t.max_cost_counted(&chain).1.unwrap(),
        t.max_cost(&chain).unwrap()
    );
    // The configured value is used.
    let t = PriceTable::from_toml_str(&unit_table(Some("10"))).unwrap();
    assert_eq!(t.max_cost(&small).unwrap().0, bytes(&small) + 10);
    // On the bundled table: priced at Opus's dearest prompt rate ($8/MTok, 1h cache write)
    // times the server-default bound 1.1, each estimate rounded up once.
    let bundled = committed();
    assert_eq!(bundled.structured_output_tokens(), 4096);
    let mut plain = small.clone();
    plain.output_config = Some(crate::wire::OutputConfig::effort(crate::wire::Effort::High));
    let delta = bundled.max_cost(&small).unwrap().0 - bundled.max_cost(&plain).unwrap().0;
    let extra = bytes(&small) - bytes(&plain) + 4096;
    let at_dearest = |tokens: u64| (tokens * 88).div_ceil(10);
    assert!(
        (at_dearest(extra) - 1..=at_dearest(extra) + 1).contains(&delta),
        "{delta} vs {}",
        at_dearest(extra)
    );
}

#[test]
fn max_cost_without_format_unchanged() {
    let t = PriceTable::from_toml_str(&unit_table(Some("777"))).unwrap();
    let plain = RoleConfig::default_for(Role::Judge)
        .request(vec![], vec![Message::user("judge this")])
        .unwrap();
    assert_eq!(plain.format(), None);
    assert_eq!(t.max_cost(&plain).unwrap().0, json_len(&plain).unwrap());
    let mut cfg = RoleConfig::default_for(Role::Judge);
    cfg.fallbacks = vec![HAIKU.to_owned()];
    let chain = cfg
        .request(vec![], vec![Message::user("judge this")])
        .unwrap();
    assert_eq!(t.max_cost(&chain).unwrap().0, 4 * json_len(&chain).unwrap());
}

#[test]
fn structured_output_tokens_setting_is_validated() {
    for ok in ["1", "4096", "1000000", "1_000"] {
        let t = PriceTable::from_toml_str(&unit_table(Some(ok))).unwrap();
        assert_eq!(
            t.structured_output_tokens(),
            ok.replace('_', "").parse::<u64>().unwrap()
        );
    }
    for bad in ["0", "1000001", "9223372036854775807"] {
        let err = PriceTable::from_toml_str(&unit_table(Some(bad))).unwrap_err();
        assert!(
            matches!(&err, PricingError::Invalid { reason, .. } if reason.contains("structured_output_tokens")),
            "{bad}: {err:?}"
        );
    }
    for malformed in [
        "-1",
        "4096.5",
        "\"4096\"",
        "inf",
        "true",
        "18446744073709551616",
    ] {
        let err = PriceTable::from_toml_str(&unit_table(Some(malformed))).unwrap_err();
        assert!(
            matches!(err, PricingError::Parse { .. }),
            "{malformed}: {err:?}"
        );
    }
    // The committed file sets it explicitly.
    assert!(COMMITTED.contains("\nstructured_output_tokens = 4096\n"));
}

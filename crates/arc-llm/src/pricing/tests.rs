use super::*;
use crate::wire::{FallbackEntry, Message, MessagesResponse};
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
    PriceTable::from_toml_str(COMMITTED).unwrap()
}

fn with_sonnet() -> PriceTable {
    PriceTable::from_toml_str(&format!("{COMMITTED}\n{TEST_SONNET}")).unwrap()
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
    table.cost(&usage(u), model).unwrap().total.0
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

    let from_file = PriceTable::load(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../config/prices.toml"
    ))
    .unwrap();
    assert_eq!(from_file, t);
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
        t.cost(&fixture("thinking_text").usage, OPUS).unwrap().total,
        MicroUsd(22_604)
    );
}

#[test]
fn fallback_iterations_priced_per_serving_model() {
    let t = with_sonnet();
    let r = fixture("fallback");
    let c = t.cost(&r.usage, &r.model).unwrap();
    // Opus attempt: 40×4. Sonnet attempt: 40×3 + 30×15 + 10×0.30.
    assert_eq!(c.by_model[OPUS], MicroUsd(160));
    assert_eq!(c.by_model[SONNET], MicroUsd(120 + 450 + 3));
    assert_eq!(c.by_model.len(), 2);
    assert_eq!(c.total, MicroUsd(733));
    // With iterations present, the top-level model and totals are not priced again.
    assert_eq!(t.cost(&r.usage, HAIKU).unwrap(), c);

    // Two attempts on the same model are summed into one entry.
    let u = usage(
        json!({"input_tokens": 0, "output_tokens": 0, "iterations": [
        {"type": "message", "model": OPUS, "input_tokens": 10, "output_tokens": 0},
        {"type": "fallback_message", "model": OPUS, "input_tokens": 10, "output_tokens": 1}]}),
    );
    let c = t.cost(&u, OPUS).unwrap();
    assert_eq!(c.by_model[OPUS], MicroUsd(100));
    assert_eq!(c.total, MicroUsd(100));
}

#[test]
fn refusal_attempt_is_counted() {
    let t = committed();
    let r = fixture("refusal");
    assert!(r.is_refusal());
    // 40 input tokens, no output: still billed (D16).
    assert_eq!(t.cost(&r.usage, &r.model).unwrap().total, MicroUsd(160));
    // The refused Opus attempt inside a fallback chain is counted too.
    let f = fixture("fallback");
    assert_eq!(
        with_sonnet().cost(&f.usage, &f.model).unwrap().by_model[OPUS],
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
        let u = &r.usage;
        let prompt = u.input_tokens + u.cache_read_tokens() + u.cache_write_tokens();
        let prompt = usize::try_from(prompt).unwrap();
        let out = u32::try_from(u.output_tokens.max(1)).unwrap();
        let req = match name {
            "fallback" => request(OPUS, &"x".repeat(prompt), out, &[SONNET]),
            _ => request(&r.model, &"x".repeat(prompt), out, &[]),
        };
        let actual = t.cost(u, &r.model).unwrap().total;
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
        let bound = u64::try_from(serde_json::to_vec(&req).unwrap().len()).unwrap();
        let attempts: Vec<Value> = chain
            .iter()
            .map(|m| random_attempt(&mut rng, m, bound, u64::from(out)))
            .collect();
        let u = usage(json!({"input_tokens": 0, "output_tokens": 0, "iterations": attempts}));
        let max = t.max_cost(&req).unwrap();
        let actual = t.cost(&u, chain[0]).unwrap().total;
        assert!(max >= actual, "case {i}: max {max} < actual {actual}");
        // Same attempt priced alone, without iterations.
        let mut solo = attempts_first(&u);
        solo.iterations = None;
        assert!(
            max >= t.cost(&solo, chain[0]).unwrap().total,
            "case {i} solo"
        );
    }
}

fn attempts_first(u: &Usage) -> Usage {
    let it = &u.iterations.as_ref().unwrap()[0];
    Usage {
        input_tokens: it.input_tokens,
        output_tokens: it.output_tokens,
        cache_creation_input_tokens: it.cache_creation_input_tokens,
        cache_read_input_tokens: it.cache_read_input_tokens,
        cache_creation: it.cache_creation,
        ..Usage::default()
    }
}

#[test]
fn max_cost_sums_fallback_chain() {
    let t = committed();
    let req = request(OPUS, "hello", 1_000, &[HAIKU]);
    let bytes = u64::try_from(serde_json::to_vec(&req).unwrap().len()).unwrap();
    // Opus: bytes × max(4, 8) + 1000 × 20. Haiku top tier: bytes × max(0.5, 1.0) + 1000 × 2.5.
    let expected = bytes * 8 + 20_000 + bytes + 2_500;
    assert_eq!(t.max_cost(&req).unwrap(), MicroUsd(expected));

    // Without the fallback only the requested model is counted.
    let solo = request(OPUS, "hello", 1_000, &[]);
    let solo_bytes = u64::try_from(serde_json::to_vec(&solo).unwrap().len()).unwrap();
    assert_eq!(
        t.max_cost(&solo).unwrap(),
        MicroUsd(solo_bytes * 8 + 20_000)
    );
    // Haiku is priced at its highest tier even for a tiny prompt.
    let h = request(HAIKU, "hi", 2, &[]);
    let h_bytes = u64::try_from(serde_json::to_vec(&h).unwrap().len()).unwrap();
    assert_eq!(t.max_cost(&h).unwrap(), MicroUsd(h_bytes + 5));
}

#[test]
fn unknown_model_is_an_error() {
    let t = committed();
    let unknown = |e: PricingError| match e {
        PricingError::UnknownModel(m) => m,
        other => panic!("expected UnknownModel, got {other:?}"),
    };
    let u = usage(json!({"input_tokens": 1, "output_tokens": 1}));
    assert_eq!(unknown(t.cost(&u, "gpt-x").unwrap_err()), "gpt-x");
    // An iteration served by an unpriced model.
    let f = fixture("fallback");
    assert_eq!(unknown(t.cost(&f.usage, &f.model).unwrap_err()), SONNET);
    // Requested model and fallback model in max_cost.
    let req = request("gpt-x", "hi", 10, &[]);
    assert_eq!(unknown(t.max_cost(&req).unwrap_err()), "gpt-x");
    let req = request(OPUS, "hi", 10, &[SONNET]);
    assert_eq!(unknown(t.max_cost(&req).unwrap_err()), SONNET);
}

#[test]
fn price_affecting_usage_fields_are_refused() {
    let t = committed();
    let refused = |u: Value| {
        matches!(
            t.cost(&usage(u), OPUS),
            Err(PricingError::UnsupportedUsage { .. })
        )
    };
    let base = |extra: Value| {
        let mut u = json!({"input_tokens": 1, "output_tokens": 1});
        u.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        u
    };
    assert!(refused(base(json!({"service_tier": "batch"}))));
    assert!(refused(base(json!({"service_tier": "priority"}))));
    assert!(refused(base(json!({"service_tier": null}))));
    assert!(refused(base(json!({"speed": "fast"}))));
    assert!(!refused(base(json!({"service_tier": "standard"}))));
    assert!(!refused(base(
        json!({"speed": "standard", "inference_geo": "us"})
    )));
    // Inside an iteration too.
    let it = json!({"input_tokens": 0, "output_tokens": 0, "iterations": [
        {"type": "message", "model": OPUS, "input_tokens": 1, "output_tokens": 1,
         "service_tier": "batch"}]});
    assert!(refused(it));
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
    // Descending and equal thresholds.
    invalid(&(tier("200", "1.0") + &tier("100", "1.0") + &tier("\"inf\"", "1.0")));
    invalid(&(tier("100", "1.0") + &tier("100", "1.0") + &tier("\"inf\"", "1.0")));
    // Negative, NaN, infinite and sub-micro-dollar prices.
    invalid(&tier("\"inf\"", "-1.0"));
    invalid(&tier("\"inf\"", "nan"));
    invalid(&tier("\"inf\"", "inf"));
    invalid(&tier("\"inf\"", "0.0000001"));
    // No "inf" tier, "inf" not last, wrong spelling, no tiers at all.
    invalid(&tier("100", "1.0"));
    invalid(&(tier("\"inf\"", "1.0") + &tier("100", "1.0")));
    invalid(&tier("\"infinity\"", "1.0"));
    invalid("[models.m]\ntiers = []\n");
    // Unknown and missing fields, malformed TOML.
    invalid(&(tier("\"inf\"", "1.0") + "batch = 0.5\n"));
    invalid("[[models.m.tiers]]\nmax_prompt_tokens = \"inf\"\ninput = 1.0\n");
    invalid("[[models.m.tiers]");
}

#[test]
fn load_reports_the_path_and_honours_the_env_override() {
    let missing = "/nonexistent/arc/prices.toml";
    let err = PriceTable::load(missing).unwrap_err();
    assert!(err.to_string().contains(missing), "{err}");

    assert_eq!(prices_path(|_| None), PathBuf::from("config/prices.toml"));
    let set = |k: &str| (k == "ARC_PRICES_PATH").then(|| "/etc/p.toml".to_owned());
    assert_eq!(prices_path(set), PathBuf::from("/etc/p.toml"));
}

#[test]
fn micro_usd_displays_as_dollars() {
    assert_eq!(MicroUsd(0).to_string(), "$0.000000");
    assert_eq!(MicroUsd(733).to_string(), "$0.000733");
    assert_eq!(MicroUsd(12_345_678).to_string(), "$12.345678");
}

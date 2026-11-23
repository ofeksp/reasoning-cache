//! Replays every hand-written fixture through [`ReplayTransport`], building each request
//! exactly as the roles do (`RoleConfig::default_for(role).request(..)`). Runs in
//! `scripts/gate full`. No live tests here.

use arc_llm::replay::request_key;
use arc_llm::wire::{
    ContentBlock, IterationKind, Message, MessagesRequest, StopReason, SystemBlock, decode_response,
};
use arc_llm::{ReplayTransport, Role, RoleConfig, Transport, TransportError};
use pollster::block_on;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/replay");

#[test]
fn replays_all_fixtures() {
    let request = |role: Role, system: &str, user: &str, fallbacks: &[&str]| {
        let mut cfg = RoleConfig::default_for(role);
        cfg.fallbacks = fallbacks.iter().map(|m| (*m).to_owned()).collect();
        let system = if system.is_empty() {
            vec![]
        } else {
            vec![SystemBlock::text(system)]
        };
        cfg.request(system, vec![Message::user(user)]).unwrap()
    };
    let replay = ReplayTransport::new(FIXTURES);
    assert!(!replay.is_paid());
    let mut used = Vec::new();
    let mut send = |req: MessagesRequest| {
        used.push(format!("{}.json", request_key(&req).unwrap()));
        block_on(replay.send(&req))
    };

    // S solve on Opus 5.5: omitted thinking ("") then text.
    let raw = send(request(
        Role::Source,
        "You are a careful problem solver.",
        "What is 17 * 23? End with 'Answer: <n>'.",
        &[],
    ))
    .unwrap();
    let r = decode_response(&raw).unwrap();
    assert_eq!(r.model, "claude-opus-5-5");
    assert!(
        matches!(&r.content[0], ContentBlock::Thinking { thinking: Some(t), .. } if t.is_empty())
    );
    assert!(r.text().ends_with("Answer: 391"));
    // The visible text shows its working, not only the answer (m6, on the recorded text).
    assert!(r.text().contains("340 + 51"), "{}", r.text());
    assert_eq!(r.stop_reason, StopReason::EndTurn);

    // T extraction on Haiku 5.5.
    let raw = send(request(
        Role::Target,
        "",
        r#"Extract the two factors from "seventeen times twenty-three" as JSON {"a":int,"b":int}. Reply with JSON only."#,
        &[],
    ))
    .unwrap();
    let r = decode_response(&raw).unwrap();
    assert_eq!(r.model, "claude-haiku-5-5");
    let v: serde_json::Value = serde_json::from_str(&r.text()).unwrap();
    assert_eq!(v, serde_json::json!({"a": 17, "b": 23}));

    // Refusal with stop_details.
    let raw = send(request(
        Role::Source,
        "",
        "[fixture] A request that the safety classifier declines.",
        &[],
    ))
    .unwrap();
    let r = decode_response(&raw).unwrap();
    assert!(r.is_refusal());
    let d = r.stop_details.unwrap();
    assert_eq!(d.category.as_deref(), Some("cyber"));
    assert_eq!(d.recommended_model.as_deref(), Some("claude-opus-5"));

    // Server-side fallback Opus 5.5 → claude-opus-5, billed per iteration (D16, D17).
    let raw = send(request(
        Role::Source,
        "",
        "[fixture] A request served by the fallback model.",
        &["claude-opus-5"],
    ))
    .unwrap();
    let r = decode_response(&raw).unwrap();
    assert_eq!(r.model, "claude-opus-5");
    assert!(
        matches!(&r.content[0], ContentBlock::Fallback { from, to, .. } if from.model == "claude-opus-5-5" && to.model == "claude-opus-5")
    );
    let it = r.usage.iterations.unwrap();
    assert_eq!(it.len(), 2);
    assert_eq!(it[0].kind, IterationKind::Message);
    assert_eq!(it[1].kind, IterationKind::FallbackMessage);
    assert_eq!(it[1].model, "claude-opus-5");
    for i in &it {
        assert_eq!(i.tokens.cache_creation_input_tokens, Some(0));
        assert_eq!(i.tokens.cache_read_input_tokens, Some(0));
    }
    assert_eq!(r.usage.tokens.cache_read_input_tokens, Some(0));

    // 429 comes back as an API error.
    let err = send(request(
        Role::Target,
        "",
        "[fixture] A request that hits the rate limit.",
        &[],
    ))
    .unwrap_err();
    assert!(
        matches!(&err, TransportError::Api { status: 429, error_type, retry_after: None, .. } if error_type == "rate_limit_error"),
        "{err:?}"
    );

    // Every fixture on disk is exercised (no orphans).
    let mut on_disk: Vec<String> = std::fs::read_dir(FIXTURES)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    on_disk.sort();
    used.sort();
    assert_eq!(on_disk, used);
}

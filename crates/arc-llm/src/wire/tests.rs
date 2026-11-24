use super::*;
use crate::transport::{MAX_DECODE_BODY, RawReply, TransportError};
use crate::{Role, RoleConfig};
use serde_json::json;

const FIXTURES: [(&str, &str); 6] = [
    ("text", include_str!("../../tests/fixtures/wire/text.json")),
    (
        "thinking_text",
        include_str!("../../tests/fixtures/wire/thinking_text.json"),
    ),
    (
        "refusal",
        include_str!("../../tests/fixtures/wire/refusal.json"),
    ),
    (
        "fallback",
        include_str!("../../tests/fixtures/wire/fallback.json"),
    ),
    (
        "unknown_block",
        include_str!("../../tests/fixtures/wire/unknown_block.json"),
    ),
    (
        "unknown_stop_reason",
        include_str!("../../tests/fixtures/wire/unknown_stop_reason.json"),
    ),
];

fn raw(name: &str) -> &'static str {
    FIXTURES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, b)| *b)
        .unwrap()
}

fn fixture(name: &str) -> MessagesResponse {
    decode_response(&RawReply {
        body: raw(name).to_owned(),
    })
    .unwrap()
}

/// Canonical form: `Value` keeps keys sorted, so equal JSON gives equal strings.
fn canon(v: &impl Serialize) -> String {
    serde_json::to_string(&serde_json::to_value(v).unwrap()).unwrap()
}

fn s_request() -> MessagesRequest {
    RoleConfig::default_for(Role::Source)
        .request(
            vec![SystemBlock::text("You are S.")],
            vec![Message::user("What is 2+2?")],
        )
        .unwrap()
}

fn keys(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => m.iter().for_each(|(k, v)| {
            out.push(k.clone());
            keys(v, out);
        }),
        Value::Array(a) => a.iter().for_each(|v| keys(v, out)),
        _ => {}
    }
}

#[test]
fn s_request_matches_documented_shape() {
    let got = serde_json::to_value(s_request()).unwrap();
    let want = json!({
        "model": "claude-opus-5-5",
        "max_tokens": 16000,
        "system": [{"type": "text", "text": "You are S."}],
        "messages": [
            {"role": "user", "content": [{"type": "text", "text": "What is 2+2?"}]}
        ],
        "thinking": {"type": "adaptive", "display": "omitted"},
        "output_config": {"effort": "high"}
    });
    assert_eq!(got, want);
}

#[test]
fn no_sampling_or_budget_fields_ever_serialised() {
    let mut cfg = RoleConfig::default_for(Role::Builder);
    cfg.cache_ttl = Some(CacheTtl::OneHour);
    cfg.fallbacks = vec!["claude-sonnet-5".into()];
    cfg.thinking_display = ThinkingDisplay::Summarized;
    let req = cfg
        .request(
            vec![SystemBlock::text("sys").with_cache_control(CacheControl::ephemeral())],
            vec![
                Message::user("q"),
                Message {
                    role: MessageRole::Assistant,
                    content: vec![
                        InputBlock::Thinking {
                            thinking: Some("t".into()),
                            signature: "s".into(),
                        },
                        InputBlock::RedactedThinking { data: "d".into() },
                    ],
                },
            ],
        )
        .unwrap();
    let mut all = Vec::new();
    keys(&serde_json::to_value(&req).unwrap(), &mut all);
    for banned in ["temperature", "top_p", "top_k", "budget_tokens", "stream"] {
        assert!(!all.iter().any(|k| k == banned), "{banned} serialised");
    }
    let s = serde_json::to_string(&req).unwrap();
    assert!(!s.contains("null"), "absent fields must be omitted: {s}");
    assert!(!s.contains("disabled"));
    assert!(s.contains(r#""fallbacks":[{"model":"claude-sonnet-5"}]"#));
}

#[test]
fn empty_system_is_omitted() {
    let req = RoleConfig::default_for(Role::Judge)
        .request(vec![], vec![Message::user("x")])
        .unwrap();
    let v = serde_json::to_value(req).unwrap();
    assert!(v.get("system").is_none(), "{v}");
}

#[test]
fn effort_and_display_wire_spellings() {
    for (e, s) in [
        (Effort::Low, "low"),
        (Effort::Medium, "medium"),
        (Effort::High, "high"),
        (Effort::XHigh, "xhigh"),
        (Effort::Max, "max"),
    ] {
        assert_eq!(serde_json::to_value(e).unwrap(), json!(s));
        assert_eq!(Effort::parse(s), Some(e));
    }
    for (d, s) in [
        (ThinkingDisplay::Summarized, "summarized"),
        (ThinkingDisplay::Omitted, "omitted"),
    ] {
        let t = serde_json::to_value(Thinking::Adaptive { display: d }).unwrap();
        assert_eq!(t, json!({"type": "adaptive", "display": s}));
    }
}

#[test]
fn cache_control_shapes() {
    let five = json!({"type": "ephemeral"});
    let hour = json!({"type": "ephemeral", "ttl": "1h"});
    assert_eq!(
        serde_json::to_value(CacheControl::ephemeral()).unwrap(),
        five
    );
    assert_eq!(
        serde_json::to_value(CacheControl::ephemeral_1h()).unwrap(),
        hour
    );

    for (ttl, want) in [(CacheTtl::FiveMinutes, &five), (CacheTtl::OneHour, &hour)] {
        let mut cfg = RoleConfig::default_for(Role::Source);
        cfg.cache_ttl = Some(ttl);
        let block = SystemBlock::text("sys").with_cache_control(ttl.into());
        let req = serde_json::to_value(cfg.request(vec![block], vec![]).unwrap()).unwrap();
        assert_eq!(&req["cache_control"], want, "top-level");
        assert_eq!(&req["system"][0]["cache_control"], want, "system block");
    }

    let none = serde_json::to_value(s_request()).unwrap();
    assert!(none.get("cache_control").is_none());
}

#[test]
fn parses_plain_text_and_thinking() {
    let r = fixture("text");
    assert_eq!(r.text(), "Hello, world.");
    assert_eq!(r.stop_reason, StopReason::EndTurn);
    assert_eq!(r.usage.tokens.cache_read_input_tokens, None);
    assert_eq!(r.usage.tokens.cache_read_tokens(), 0);
    assert_eq!(r.usage.tokens.cache_write_tokens(), 0);
    assert!(!r.is_refusal());

    let r = fixture("thinking_text");
    assert_eq!(r.text(), "The answer is 42.");
    assert!(matches!(r.content[0], ContentBlock::Thinking { .. }));
    assert!(matches!(
        r.content[1],
        ContentBlock::RedactedThinking { .. }
    ));
    assert_eq!(r.usage.tokens.cache_write_tokens(), 2048);
    assert_eq!(r.usage.tokens.cache_read_tokens(), 4096);
    let cc = r.usage.cache_creation.unwrap();
    assert_eq!(
        (cc.ephemeral_5m_input_tokens, cc.ephemeral_1h_input_tokens),
        (0, 2048)
    );
}

#[test]
fn parses_refusal_with_stop_details() {
    let r = fixture("refusal");
    assert!(r.is_refusal());
    assert_eq!(r.text(), "");
    let d = r.stop_details.unwrap();
    assert_eq!(d.kind, "refusal");
    assert_eq!(d.category.as_deref(), Some("cyber"));
    assert!(d.explanation.is_some());
    assert_eq!(d.recommended_model.as_deref(), Some("claude-sonnet-5"));
}

#[test]
fn is_refusal_is_exactly_the_stop_reason() {
    let mut v: Value = serde_json::from_str(raw("refusal")).unwrap();
    v["stop_reason"] = json!("end_turn");
    let r: MessagesResponse = serde_json::from_value(v).unwrap();
    assert!(r.stop_details.is_some());
    assert!(!r.is_refusal());
}

#[test]
fn parses_fallback_iterations() {
    let r = fixture("fallback");
    assert_eq!(r.model, "claude-sonnet-5");
    let ContentBlock::Fallback {
        from, to, trigger, ..
    } = &r.content[0]
    else {
        unreachable!("expected fallback block, got {:?}", r.content[0]);
    };
    assert_eq!(from.model, "claude-opus-5-5");
    assert_eq!(to.model, "claude-sonnet-5");
    assert_eq!(trigger.kind, "refusal");
    assert_eq!(trigger.category.as_deref(), Some("cyber"));
    assert_eq!(r.text(), "Served by the fallback model.");

    let it = r.usage.iterations.unwrap();
    assert_eq!(it.len(), 2);
    assert_eq!(it[0].kind, IterationKind::Message);
    assert_eq!(it[0].model, "claude-opus-5-5");
    assert_eq!(it[0].tokens.cache_read_tokens(), 0);
    assert_eq!(it[1].kind, IterationKind::FallbackMessage);
    assert_eq!(it[1].model, "claude-sonnet-5");
    assert_eq!(
        (it[1].tokens.input_tokens, it[1].tokens.output_tokens),
        (40, 30)
    );
    assert_eq!(it[1].tokens.cache_read_tokens(), 10);
    assert_eq!(it[1].tokens.cache_write_tokens(), 0);
}

#[test]
fn unknown_block_and_stop_reason_do_not_fail() {
    let r = fixture("unknown_block");
    let whole: Value = serde_json::from_str(raw("unknown_block")).unwrap();
    assert_eq!(
        r.content[0],
        ContentBlock::Unknown(whole["content"][0].clone())
    );
    assert_eq!(r.text(), "still fine");

    let r = fixture("unknown_stop_reason");
    assert_eq!(
        r.stop_reason,
        StopReason::Other("some_future_reason".into())
    );
    for s in [
        "end_turn",
        "max_tokens",
        "stop_sequence",
        "tool_use",
        "pause_turn",
        "refusal",
    ] {
        let sr: StopReason = serde_json::from_value(json!(s)).unwrap();
        assert!(!matches!(sr, StopReason::Other(_)), "{s}");
        assert_eq!(serde_json::to_value(sr).unwrap(), json!(s));
    }
}

#[test]
fn unknown_iteration_kind_round_trips() {
    let it = json!({"type": "compaction", "model": "m", "input_tokens": 1, "output_tokens": 2});
    let parsed: UsageIteration = serde_json::from_value(it.clone()).unwrap();
    assert_eq!(parsed.kind, IterationKind::Other("compaction".into()));
    assert_eq!(serde_json::to_value(&parsed).unwrap(), it);
}

#[test]
fn every_fixture_round_trips_losslessly() {
    for (name, body) in FIXTURES {
        let original: Value = serde_json::from_str(body).unwrap();
        let parsed = fixture(name);
        let reserialised = serde_json::to_value(&parsed).unwrap();
        assert_eq!(reserialised, original, "{name}");
        let again: MessagesResponse = serde_json::from_value(reserialised).unwrap();
        assert_eq!(again, parsed, "{name}");
    }
}

#[test]
fn thinking_block_round_trips() {
    let original: Value = serde_json::from_str(raw("thinking_text")).unwrap();
    let r = fixture("thinking_text");
    for i in 0..2 {
        assert_eq!(
            canon(&r.content[i].to_input()),
            canon(&original["content"][i]),
            "{i}"
        );
    }
    // Opaque payloads come back byte-for-byte, not re-encoded.
    let back = serde_json::to_string(&r.content[1].to_input()).unwrap();
    assert_eq!(
        back,
        r#"{"type":"redacted_thinking","data":"EmwKAhgBEgy3vRedacted=="}"#
    );
}

/// D20: Opus 5.5 never returns raw thinking; with `display: "omitted"` the
/// `thinking` field is `""` or absent. Both parse and round-trip unchanged, and
/// `text()` never depends on thinking content.
#[test]
fn omitted_thinking_empty_or_missing_round_trips() {
    for block in [
        json!({"type": "thinking", "thinking": "", "signature": "sig=="}),
        json!({"type": "thinking", "signature": "sig=="}),
    ] {
        let r: MessagesResponse = serde_json::from_value(json!({
            "id": "m", "model": "claude-opus-5-5", "role": "assistant",
            "content": [block.clone(), {"type": "text", "text": "ok"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 1, "output_tokens": 1}
        }))
        .unwrap();
        assert_eq!(r.text(), "ok");
        assert_eq!(canon(&r.content[0].clone().into_input()), canon(&block));
    }
}

#[test]
fn text_block_echoes_as_plain_text_input() {
    let block = ContentBlock::Text { text: "hi".into() };
    let want = InputBlock::Text {
        text: "hi".into(),
        cache_control: None,
    };
    assert_eq!(block.to_input(), want);
    assert_eq!(block.into_input(), want);
}

#[test]
fn fallback_and_unknown_blocks_echo_unchanged() {
    for name in ["fallback", "unknown_block"] {
        let original: Value = serde_json::from_str(raw(name)).unwrap();
        let echoed = fixture(name).content[0].to_input();
        assert!(matches!(echoed, InputBlock::Raw(_)), "{name}: {echoed:?}");
        assert_eq!(canon(&echoed), canon(&original["content"][0]), "{name}");
    }
}

#[test]
fn decode_errors_keep_position_and_a_truncated_body() {
    // A known block type with a missing field is an error, not `Unknown`.
    let bad = raw("text").replace(r#""text": "world.""#, r#""txt": "world.""#);
    let Err(TransportError::Decode { message, body }) =
        decode_response(&RawReply { body: bad.clone() })
    else {
        unreachable!("expected decode error");
    };
    assert!(message.contains("`text`"), "{message}");
    assert!(
        message.contains("line") && message.contains("column"),
        "{message}"
    );
    assert_eq!(body, bad);

    let huge = format!("{{\"id\": \"{}", "é".repeat(MAX_DECODE_BODY));
    let Err(TransportError::Decode { body, .. }) =
        decode_response(&RawReply { body: huge.clone() })
    else {
        unreachable!("expected decode error");
    };
    assert!(body.len() <= MAX_DECODE_BODY, "{}", body.len());
    assert!(body.len() > MAX_DECODE_BODY - 4);
    assert!(huge.starts_with(&body));
}

#[test]
fn usage_from_body_survives_malformed_content() {
    let mut v: Value = serde_json::from_str(raw("fallback")).unwrap();
    v["content"] = json!([{"type": "text"}, 42]);
    let body = v.to_string();
    assert!(decode_response(&RawReply { body: body.clone() }).is_err());

    let served = usage_from_body(&body).unwrap();
    assert_eq!(served.model, "claude-sonnet-5");
    assert_eq!(served.usage, fixture("fallback").usage);
    assert!(usage_from_body(r#"{"model": "m", "usage": {"input_tokens": "x"}}"#).is_none());
    assert!(usage_from_body(r#"{"usage": {"input_tokens": 1, "output_tokens": 1}}"#).is_none());
    assert!(usage_from_body("not json").is_none());
}

#[test]
fn error_body_deserialises() {
    let e: ApiErrorBody =
        serde_json::from_str(include_str!("../../tests/fixtures/wire/error.json")).unwrap();
    assert_eq!(e.kind, "error");
    assert_eq!(e.error.kind, "overloaded_error");
    assert_eq!(e.error.message, "Overloaded");
    assert_eq!(
        e.request_id.as_deref(),
        Some("req_011CSHoEeqs5C35K2UUqR7Fy")
    );
}

fn usage(v: Value) -> Usage {
    serde_json::from_value(v).unwrap()
}

#[test]
fn cache_write_split_prefers_breakdown_and_defaults_to_1h() {
    // Breakdown present: it is used as-is.
    assert_eq!(
        fixture("thinking_text").usage.cache_write_split(),
        (0, 2048)
    );
    let u = usage(json!({"input_tokens": 1, "output_tokens": 1,
        "cache_creation_input_tokens": 30,
        "cache_creation": {"ephemeral_5m_input_tokens": 10, "ephemeral_1h_input_tokens": 20}}));
    assert_eq!(u.cache_write_split(), (10, 20));

    // Breakdown absent: everything is billed at the (dearer) 1h rate.
    let u =
        usage(json!({"input_tokens": 1, "output_tokens": 1, "cache_creation_input_tokens": 70}));
    assert_eq!(u.cache_write_split(), (0, 70));
    assert_eq!(fixture("text").usage.cache_write_split(), (0, 0));

    // Breakdown sums to less than the total: the leftover is priced at the 1h rate,
    // so nothing goes unpriced.
    let u = usage(json!({"input_tokens": 1, "output_tokens": 1,
        "cache_creation_input_tokens": 999,
        "cache_creation": {"ephemeral_5m_input_tokens": 3, "ephemeral_1h_input_tokens": 4}}));
    assert_eq!(u.cache_write_split(), (3, 4 + 992));

    // Breakdown sums to more than the total: the breakdown is used as-is.
    let u = usage(json!({"input_tokens": 1, "output_tokens": 1,
        "cache_creation_input_tokens": 5,
        "cache_creation": {"ephemeral_5m_input_tokens": 3, "ephemeral_1h_input_tokens": 4}}));
    assert_eq!(u.cache_write_split(), (3, 4));
}

#[test]
fn iteration_cache_write_split_and_extra_fields() {
    let with = json!({"type": "message", "model": "m", "input_tokens": 1, "output_tokens": 1,
        "cache_creation_input_tokens": 9,
        "cache_creation": {"ephemeral_5m_input_tokens": 5, "ephemeral_1h_input_tokens": 4},
        "service_tier": "standard"});
    let it: UsageIteration = serde_json::from_value(with.clone()).unwrap();
    assert_eq!(it.cache_write_split(), (5, 4));
    assert_eq!(it.extra["service_tier"], json!("standard"));
    assert_eq!(serde_json::to_value(&it).unwrap(), with);

    let without = json!({"type": "message", "model": "m", "input_tokens": 1, "output_tokens": 1,
        "cache_creation_input_tokens": 9});
    let it: UsageIteration = serde_json::from_value(without).unwrap();
    assert_eq!(it.cache_write_split(), (0, 9));
}

#[test]
fn fallback_echo_keeps_unmodelled_fields() {
    let block = json!({
        "type": "fallback",
        "from": {"model": "claude-opus-5-5", "region": "us"},
        "to": {"model": "claude-sonnet-5"},
        "trigger": {"type": "refusal", "category": "cyber", "classifier": "v3"}
    });
    let parsed: ContentBlock = serde_json::from_value(block.clone()).unwrap();
    assert!(matches!(parsed, ContentBlock::Fallback { .. }));
    assert_eq!(serde_json::to_value(&parsed).unwrap(), block);
    assert_eq!(canon(&parsed.into_input()), canon(&block));
}

#[test]
fn fallback_outer_extension_round_trips() {
    let block = json!({
        "type": "fallback",
        "from": {"model": "claude-opus-5-5"},
        "to": {"model": "claude-sonnet-5"},
        "trigger": {"type": "refusal"},
        "attempt": 2,
        "note": {"nested": [1, "x"]}
    });
    let parsed: ContentBlock = serde_json::from_value(block.clone()).unwrap();
    let ContentBlock::Fallback { extra, .. } = &parsed else {
        unreachable!("{parsed:?}");
    };
    assert_eq!(extra.len(), 2, "outer fields kept, `type` not among them");
    assert_eq!(serde_json::to_value(&parsed).unwrap(), block);
    assert_eq!(canon(&parsed.to_input()), canon(&block));
    assert_eq!(canon(&parsed.into_input()), canon(&block));
}

#[test]
fn fallback_extra_cannot_collide_with_modelled_keys() {
    let extra: Map<String, Value> = serde_json::from_value(json!({
        "type": "image", "from": {"model": "x"}, "to": "y", "trigger": 1, "keep": true
    }))
    .unwrap();
    let block = ContentBlock::Fallback {
        from: ModelRef {
            model: "claude-opus-5-5".into(),
            extra: Map::new(),
        },
        to: ModelRef {
            model: "claude-opus-5".into(),
            extra: Map::new(),
        },
        trigger: FallbackTrigger {
            kind: "refusal".into(),
            category: None,
            extra: Map::new(),
        },
        extra,
    };
    let wire = serde_json::to_string(&block).unwrap();
    // One top-level `type` (plus the trigger's own), one each of `from` / `to` / `trigger`.
    assert_eq!(wire.matches(r#""type""#).count(), 2, "{wire}");
    for key in [r#""from""#, r#""to""#, r#""trigger""#] {
        assert_eq!(wire.matches(key).count(), 1, "{key}: {wire}");
    }
    let v: Value = serde_json::from_str(&wire).unwrap();
    assert_eq!(v["type"], "fallback");
    assert_eq!(v["from"]["model"], "claude-opus-5-5");
    assert_eq!(v["keep"], true);
    // What the guard classifies is what goes on the wire.
    let input = InputBlock::Raw(block);
    assert_eq!(input.wire_type(), v["type"].as_str());
    assert_eq!(serde_json::to_string(&input).unwrap(), wire);
}

#[test]
fn decode_error_names_the_block_type() {
    let bad = raw("thinking_text").replace(r#""data": "#, r#""dta": "#);
    let Err(TransportError::Decode { message, .. }) = decode_response(&RawReply { body: bad })
    else {
        unreachable!("expected decode error");
    };
    assert!(
        message.starts_with("redacted_thinking block: "),
        "{message}"
    );
    assert!(message.contains("`data`"), "{message}");
}

#[test]
fn request_max_tokens_is_nonzero_and_serialises_as_a_number() {
    let req = RoleConfig::default_for(Role::Target)
        .request(vec![], vec![Message::user("x")])
        .unwrap();
    assert_eq!(req.max_tokens.get(), 2048);
    assert_eq!(
        serde_json::to_value(&req).unwrap()["max_tokens"],
        json!(2048)
    );
}

/// `TokenUsage`: `Usage` and `UsageIteration` JSON re-serialises unchanged (absent cache
/// fields stay absent, explicit zeros stay, unknown fields once, in `extra`), and input that
/// does not decode still does not, for the guard's `usage_from_body` too.
#[test]
fn usage_json_round_trips_and_rejects_as_before() {
    let cc = json!({"ephemeral_5m_input_tokens": 1, "ephemeral_1h_input_tokens": 2});
    let levels = [
        json!({"input_tokens": 1, "output_tokens": 2}),
        json!({"input_tokens": 1, "output_tokens": 2,
            "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}),
        json!({"input_tokens": 1, "output_tokens": 2, "cache_creation_input_tokens": 3,
            "cache_read_input_tokens": 4, "cache_creation": cc, "service_tier": "standard"}),
    ];
    let it = |u: &Value| {
        let mut it = u.clone();
        it["type"] = json!("fallback_message");
        it["model"] = json!("m");
        it
    };
    for u in &levels {
        let usage: Usage = serde_json::from_value(u.clone()).unwrap();
        assert_eq!(&serde_json::to_value(&usage).unwrap(), u);
        let iteration: UsageIteration = serde_json::from_value(it(u)).unwrap();
        assert_eq!(serde_json::to_value(&iteration).unwrap(), it(u));
    }
    // Absent and explicit zero stay apart in the shared struct, at both levels.
    let absent: Usage = serde_json::from_value(levels[0].clone()).unwrap();
    let zero: UsageIteration = serde_json::from_value(it(&levels[1])).unwrap();
    assert_eq!(absent.tokens.cache_read_input_tokens, None);
    assert_eq!(zero.tokens.cache_read_input_tokens, Some(0));
    assert_eq!(zero.tokens.cache_creation_input_tokens, Some(0));
    assert_eq!(absent.tokens.cache_read_tokens(), 0);
    let mut full = levels[2].clone();
    full["iterations"] = json!([it(&levels[1]), it(&levels[2])]);
    let usage: Usage = serde_json::from_value(full.clone()).unwrap();
    assert_eq!(serde_json::to_value(&usage).unwrap(), full);
    assert_eq!(
        usage.extra,
        json!({"service_tier": "standard"})
            .as_object()
            .unwrap()
            .clone()
    );
    let iterations = usage.iterations.unwrap();
    assert!(iterations[0].extra.is_empty(), "{:?}", iterations[0].extra);
    assert_eq!(iterations[1].extra.len(), 1);

    let body = |u: Value| json!({"model": "m", "usage": u}).to_string();
    for bad in [
        json!({"output_tokens": 2}),
        json!({"input_tokens": "1", "output_tokens": 2}),
        json!({"input_tokens": 1.5, "output_tokens": 2}),
        json!({"input_tokens": -1, "output_tokens": 2}),
        json!({"input_tokens": null, "output_tokens": 2}),
        json!({"input_tokens": 1, "output_tokens": 2, "cache_read_input_tokens": "0"}),
        json!({"input_tokens": 1, "output_tokens": 2,
            "cache_creation": {"ephemeral_5m_input_tokens": 1}}),
        json!({"input_tokens": 1, "output_tokens": 2, "iterations": [{"input_tokens": 1}]}),
        json!({"input_tokens": 1, "output_tokens": 2, "iterations": [{"type": "message",
            "model": "m", "input_tokens": 1, "output_tokens": 2, "cache_creation_input_tokens": -1}]}),
    ] {
        assert!(
            serde_json::from_value::<Usage>(bad.clone()).is_err(),
            "{bad}"
        );
        if bad.get("iterations").is_none() {
            assert!(
                serde_json::from_value::<UsageIteration>(it(&bad)).is_err(),
                "{bad}"
            );
        }
        assert_eq!(usage_from_body(&body(bad.clone())), None, "{bad}");
    }
    // Duplicate counters are rejected at both levels.
    let dup = r#"{"input_tokens": 1, "output_tokens": 2, "input_tokens": 3}"#;
    assert!(serde_json::from_str::<Usage>(dup).is_err());
    let dup = r#"{"type": "message", "model": "m", "input_tokens": 1, "output_tokens": 2, "output_tokens": 3}"#;
    assert!(serde_json::from_str::<UsageIteration>(dup).is_err());
    // A `null` cache counter reads as absent (and is dropped on re-serialisation), at both
    // levels and through `usage_from_body`.
    for f in ["cache_read_input_tokens", "cache_creation_input_tokens"] {
        let mut null = levels[0].clone();
        null[f] = Value::Null;
        let usage: Usage = serde_json::from_value(null.clone()).unwrap();
        assert_eq!(serde_json::to_value(&usage).unwrap(), levels[0], "{f}");
        let iteration: UsageIteration = serde_json::from_value(it(&null)).unwrap();
        assert_eq!(
            serde_json::to_value(&iteration).unwrap(),
            it(&levels[0]),
            "{f}"
        );
        let mut nested = levels[0].clone();
        nested["iterations"] = json!([it(&null)]);
        let served = usage_from_body(&body(nested)).unwrap();
        let its = served.usage.iterations.unwrap();
        assert_eq!(its[0].tokens.cache_read_input_tokens, None, "{f}");
        assert_eq!(its[0].tokens.cache_creation_input_tokens, None, "{f}");
        let served = usage_from_body(&body(null)).unwrap();
        assert_eq!(
            serde_json::to_value(&served.usage).unwrap(),
            levels[0],
            "{f}"
        );
    }
}

/// Round 1: `cache_creation` is deserialised directly (not buffered), so an unknown member
/// `serde_json` cannot buffer (a number out of `f64` range, a lone surrogate escape) is
/// skipped as before, at the top level and inside an iteration.
#[test]
fn cache_creation_unknown_members_are_skipped_unbuffered() {
    let bs = char::from(0x5c_u8);
    for odd in [
        "1e400",
        "-1e400",
        r#"{"y":[1e400]}"#,
        &format!(r#""{bs}ud800""#),
    ] {
        let cc =
            format!(r#"{{"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":2,"x":{odd}}}"#);
        let it = format!(
            r#"{{"type":"message","model":"m","input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":3,"cache_creation":{cc}}}"#
        );
        let top = format!(
            r#"{{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":3,"cache_creation":{cc},"iterations":[{it}]}}"#
        );
        let usage: Usage = serde_json::from_str(&top).unwrap_or_else(|e| panic!("{odd}: {e}"));
        let split = |c: Option<CacheCreation>| {
            c.map(|c| (c.ephemeral_5m_input_tokens, c.ephemeral_1h_input_tokens))
        };
        assert_eq!(split(usage.cache_creation), Some((1, 2)), "{odd}");
        let its = usage.iterations.unwrap();
        assert_eq!(split(its[0].cache_creation), Some((1, 2)), "{odd}");
        let body = format!(r#"{{"model":"m","usage":{top}}}"#);
        assert!(usage_from_body(&body).is_some(), "{odd}");
    }
}

// M5/03 (D61): structured outputs.
use crate::{JsonSchema, SchemaValue};

/// J's verdict schema (D61 e), built in the order the model should write it.
fn verdict_schema() -> SchemaValue {
    SchemaValue::object([
        ("pass", SchemaValue::boolean()),
        ("critiques", SchemaValue::array(SchemaValue::string())),
    ])
}

/// The format serialises inside `output_config` after `effort`, and the schema keeps the
/// order it was built in (`pass` before `critiques`, `type` before `properties`), although
/// `serde_json` sorts the keys of a `Value` (D6).
#[test]
fn format_serialises_in_built_order() {
    let req = RoleConfig::default_for(Role::Judge)
        .structured_request(
            vec![],
            vec![Message::user("judge")],
            &JsonSchema::new(verdict_schema()).unwrap(),
        )
        .unwrap();
    let golden = concat!(
        r#"{"model":"claude-opus-5-5","max_tokens":16000,"#,
        r#""messages":[{"role":"user","content":[{"type":"text","text":"judge"}]}],"#,
        r#""thinking":{"type":"adaptive","display":"omitted"},"#,
        r#""output_config":{"effort":"high","format":{"type":"json_schema","schema":"#,
        r#"{"type":"object","properties":{"pass":{"type":"boolean"},"#,
        r#""critiques":{"type":"array","items":{"type":"string"}}},"#,
        r#""required":["pass","critiques"],"additionalProperties":false}}}}"#,
    );
    assert_eq!(serde_json::to_string(&req).unwrap(), golden);
    // The same request built by hand from the checked schema is equal.
    let schema = JsonSchema::new(verdict_schema()).unwrap();
    let mut by_hand = RoleConfig::default_for(Role::Judge)
        .request(vec![], vec![Message::user("judge")])
        .unwrap();
    by_hand.output_config = Some(OutputConfig {
        effort: Effort::High,
        format: Some(OutputFormat::JsonSchema { schema }),
    });
    assert_eq!(by_hand, req);
    // Another build order is another byte string.
    let reversed = SchemaValue::object([
        ("critiques", SchemaValue::array(SchemaValue::string())),
        ("pass", SchemaValue::boolean()),
    ]);
    let other = RoleConfig::default_for(Role::Judge)
        .structured_request(
            vec![],
            vec![Message::user("judge")],
            &JsonSchema::new(reversed).unwrap(),
        )
        .unwrap();
    let text = serde_json::to_string(&other).unwrap();
    assert!(
        text.contains(r#""properties":{"critiques":"#) && text.contains(r#"["critiques","pass"]"#),
        "{text}"
    );
}

/// A request without a format serialises byte for byte as before the slice. The request is
/// the one the committed S fixture `tests/fixtures/replay/666781….json` holds: golden bytes
/// in struct order, and equal to the stored JSON.
#[test]
fn no_format_is_byte_identical() {
    let req = RoleConfig::default_for(Role::Source)
        .request(
            vec![SystemBlock::text("You are a careful problem solver.")],
            vec![Message::user("What is 17 * 23? End with 'Answer: <n>'.")],
        )
        .unwrap();
    assert_eq!(req.format(), None);
    let golden = concat!(
        r#"{"model":"claude-opus-5-5","max_tokens":16000,"#,
        r#""messages":[{"role":"user","content":[{"type":"text","#,
        r#""text":"What is 17 * 23? End with 'Answer: <n>'."}]}],"#,
        r#""system":[{"type":"text","text":"You are a careful problem solver."}],"#,
        r#""thinking":{"type":"adaptive","display":"omitted"},"#,
        r#""output_config":{"effort":"high"}}"#,
    );
    assert_eq!(serde_json::to_string(&req).unwrap(), golden);
    let fixture: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/replay/666781037d84916d99620daa06d72c3690b94253cea493a7a65c6c35feb09daa.json"
    ))
    .unwrap();
    assert_eq!(serde_json::to_value(&req).unwrap(), fixture["request"]);
}

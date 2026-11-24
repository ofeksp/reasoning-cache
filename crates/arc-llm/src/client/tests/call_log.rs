//! The call log (D62, `live-lite`'s per-call report): opt-in, read-only observations of
//! every `complete`.

use super::*;

/// A paid fake client with the call log on.
fn logged(fake: &Arc<FakeTransport>, g: BudgetGuard) -> LlmClient {
    LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), g).with_call_log()
}

#[tokio::test]
async fn records_request_reservation_usage_and_cost() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let mut body = ok_body(HAIKU);
    body["usage"] = json!({"input_tokens": 120, "output_tokens": 30,
        "cache_creation_input_tokens": 7, "cache_read_input_tokens": 9});
    fake.push_raw(body.to_string());
    let client = logged(&fake, roomy(&path));
    let r = req(Role::Target);
    client.complete(Role::Target, r.clone()).await.unwrap();
    let log = client.call_log();
    assert_eq!(log.len(), 1);
    let c = &log[0];
    assert_eq!(c.role, Role::Target);
    assert_eq!((c.model.as_str(), c.max_tokens), (HAIKU, 2048));
    assert_eq!(c.fallbacks, Vec::<String>::new());
    assert_eq!(c.messages, 1);
    assert_eq!(c.request_bytes, Some(crate::json_len(&r).unwrap()));
    assert_eq!(c.schema, None);
    assert_eq!(c.reservation, Some(MicroUsd(estimate(&r))));
    assert_eq!(c.served_model.as_deref(), Some(HAIKU));
    let usage = c.usage.as_ref().unwrap();
    assert_eq!(usage.tokens.input_tokens, 120);
    assert_eq!(usage.tokens.output_tokens, 30);
    assert_eq!(usage.tokens.cache_write_tokens(), 7);
    assert_eq!(usage.tokens.cache_read_tokens(), 9);
    assert_eq!(c.stop_reason, Some(wire::StopReason::EndTurn));
    assert_eq!(c.cost, Some(cost(&body).total()));
}

#[tokio::test]
async fn records_the_schema_and_fallbacks_of_a_structured_call() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    fake.push_raw(ok_body(OPUS).to_string());
    let client = logged(&fake, roomy(&path));
    let schema = crate::JsonSchema::new(verdict_schema()).unwrap();
    let mut cfg = RoleConfig::default_for(Role::Judge);
    cfg.fallbacks = vec![OPUS.to_owned()];
    let r = cfg
        .structured_request(vec![], vec![Message::user("q")], &schema)
        .unwrap();
    client.complete(Role::Judge, r).await.unwrap();
    let log = client.call_log();
    assert_eq!(log[0].schema, Some(serde_json::to_string(&schema).unwrap()));
    assert_eq!(log[0].fallbacks, [OPUS]);
}

#[tokio::test]
async fn records_a_charge_above_the_reservation() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    // Far more output than `max_tokens`: settled above its estimate (D48's overshoot).
    let body = response(
        HAIKU,
        "end_turn",
        &json!({"input_tokens": 10, "output_tokens": 5_000_000}),
    );
    fake.push_raw(body.to_string());
    let client = logged(&fake, roomy(&path));
    let r = req(Role::Target);
    let err = client.complete(Role::Target, r.clone()).await.unwrap_err();
    assert!(
        matches!(err, LlmError::Budget(BudgetError::EstimateExceeded { .. })),
        "{err:?}"
    );
    let c = &client.call_log()[0];
    assert_eq!(c.reservation, Some(MicroUsd(estimate(&r))));
    assert_eq!(c.cost, Some(cost(&body).total()));
    assert!(c.cost > c.reservation);
}

#[tokio::test]
async fn records_a_refusal_with_its_usage() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let body = response(
        HAIKU,
        "refusal",
        &json!({"input_tokens": 5, "output_tokens": 1}),
    );
    fake.push_raw(body.to_string());
    let client = logged(&fake, roomy(&path));
    let err = client.complete(Role::Target, req(Role::Target)).await;
    assert!(matches!(err, Err(LlmError::Refused { .. })), "{err:?}");
    let c = &client.call_log()[0];
    assert_eq!(c.stop_reason, Some(wire::StopReason::Refusal));
    assert_eq!(c.cost, Some(cost(&body).total()));
    assert!(c.usage.is_some());
}

#[tokio::test]
async fn guard_refusal_has_no_reservation() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let r = req(Role::Source);
    let client = logged(&fake, guard(&path, "run", estimate(&r) - 1, 100_000_000));
    client.complete(Role::Source, r).await.unwrap_err();
    let log = client.call_log();
    assert_eq!(log.len(), 1);
    assert_eq!((log[0].reservation, log[0].usage.as_ref()), (None, None));
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn free_client_logs_usage_without_cost() {
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(ok_body(OPUS).to_string());
    let client = LlmClient::fake(RoleConfigs::defaults(), fake.clone()).with_call_log();
    client
        .complete(Role::Source, req(Role::Source))
        .await
        .unwrap();
    let log = client.call_log();
    assert_eq!((log[0].reservation, log[0].cost), (None, None));
    assert!(log[0].usage.is_some());
}

#[tokio::test]
async fn is_off_by_default() {
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(ok_body(OPUS).to_string());
    let client = LlmClient::fake(RoleConfigs::defaults(), fake.clone());
    client
        .complete(Role::Source, req(Role::Source))
        .await
        .unwrap();
    assert_eq!(client.call_log(), Vec::new());
}

#[tokio::test]
async fn live_client_redacts_the_served_model() {
    let (_d, path) = ledger();
    let body = ok_body(&format!("m-{SENTINEL}"));
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (client, _) = live(&server.uri(), roomy(&path));
    let client = client.with_call_log();
    // An unknown served model is flagged (settled, then an error).
    client
        .complete(Role::Source, req(Role::Source))
        .await
        .unwrap_err();
    let log = client.call_log();
    assert_no_key(&format!("{log:?}"), "call log");
    assert_eq!(log[0].served_model.as_deref(), Some("m-[redacted]"));
    // Flagged: settled (an unknown model at the dearest rates), so the charge is recorded.
    assert!(log[0].cost.is_some_and(|c| c > MicroUsd::ZERO));
}

#[tokio::test]
async fn records_a_reply_without_usage() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let mut body = ok_body(HAIKU);
    body.as_object_mut().unwrap().remove("usage");
    fake.push_raw(body.to_string());
    let client = logged(&fake, roomy(&path));
    client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    let c = &client.call_log()[0];
    assert!(c.replied);
    assert_eq!((c.usage.as_ref(), c.cost), (None, None));
    assert!(c.reservation.is_some());
}

#[tokio::test]
async fn a_transport_error_is_no_reply() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    fake.push_error(TransportError::Io("lost".into()));
    let client = logged(&fake, roomy(&path));
    client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    let c = &client.call_log()[0];
    assert!(!c.replied);
    assert!(c.reservation.is_some());
}

/// Codex B3, security m3 (round 1): every string a live client's record holds is redacted:
/// the requested model, fallbacks, an unknown stop reason, usage's extra fields.
#[tokio::test]
async fn live_client_redacts_every_string() {
    let (_d, path) = ledger();
    let mut body = response(
        HAIKU,
        &format!("weird-{SENTINEL}"),
        &json!({"input_tokens": 3, "output_tokens": 1, "note": format!("k {SENTINEL}")}),
    );
    body["usage"]["iterations"] = json!([{"type": format!("kind-{SENTINEL}"),
        "model": format!("it-{SENTINEL}"),
        "input_tokens": 3, "output_tokens": 1, "x": [SENTINEL]}]);
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (client, _) = live(&server.uri(), roomy(&path));
    let client = client.with_call_log();
    // A schema holding the key (a property name), on the structured path.
    let schema = crate::JsonSchema::new(crate::SchemaValue::object([(
        SENTINEL,
        crate::SchemaValue::string(),
    )]))
    .unwrap();
    let structured = RoleConfig::default_for(Role::Target)
        .structured_request(vec![], vec![Message::user("q")], &schema)
        .unwrap();
    let _ = client.complete(Role::Target, structured).await;
    let mut in_model = req(Role::Source);
    in_model.model = format!("m-{SENTINEL}");
    let _ = client.complete(Role::Source, in_model).await;
    let mut in_fallback = req(Role::Source);
    in_fallback.fallbacks = Some(vec![FallbackEntry {
        model: format!("fb-{SENTINEL}"),
    }]);
    let _ = client.complete(Role::Source, in_fallback).await;
    let log = client.call_log();
    assert_eq!(log.len(), 3);
    assert_no_key(&format!("{log:?}"), "call log");
    assert_eq!(
        log[0].stop_reason,
        Some(wire::StopReason::Other("weird-[redacted]".into()))
    );
    assert_eq!(log[1].model, "m-[redacted]");
    assert_eq!(log[2].fallbacks, ["fb-[redacted]"]);
    assert!(log[0].schema.as_deref().unwrap().contains("[redacted]"));
    let kind = &log[0].usage.as_ref().unwrap().iterations.as_ref().unwrap()[0].kind;
    assert_eq!(kind, &wire::IterationKind::Other("kind-[redacted]".into()));
}

/// Codex M3, rust m1 (round 1): an undecodable reply whose usage the guard settled carries its
/// charge into the log, an overshoot included.
#[tokio::test]
async fn records_the_charge_of_an_undecodable_settled_reply() {
    for output in [1, 5_000_000] {
        let (_d, path) = ledger();
        let fake = Arc::new(FakeTransport::paid_for_test());
        let mut body = response(
            HAIKU,
            "end_turn",
            &json!({"input_tokens": 10, "output_tokens": output}),
        );
        body["content"] = json!([{"type": "text"}, 42]);
        fake.push_raw(body.to_string());
        let client = logged(&fake, roomy(&path));
        let r = req(Role::Target);
        let err = client.complete(Role::Target, r.clone()).await.unwrap_err();
        assert!(
            matches!(
                err,
                LlmError::Budget(BudgetError::Undecodable { settled: true, .. })
            ),
            "{err:?}"
        );
        let usage: wire::Usage = serde_json::from_value(body["usage"].clone()).unwrap();
        let charged = PriceTable::bundled().unwrap().cost(&usage, HAIKU).total();
        let c = &client.call_log()[0];
        assert_eq!(c.cost, Some(charged), "output {output}");
        assert_eq!(c.cost > c.reservation, output > 1);
    }
}

/// Codex M7 (round 1): the log keeps at most `CALL_LOG_CAP` records and counts the rest.
#[tokio::test]
async fn is_bounded_across_repeated_guard_refusals() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let r = req(Role::Source);
    let client = logged(&fake, guard(&path, "run", estimate(&r) - 1, 100_000_000));
    let cap = crate::call_log::CALL_LOG_CAP;
    for _ in 0..cap + 3 {
        client.complete(Role::Source, r.clone()).await.unwrap_err();
    }
    assert_eq!(client.call_log().len(), cap);
    assert_eq!(client.call_log_dropped(), 3);
    assert_eq!(fake.calls(), 0);
}

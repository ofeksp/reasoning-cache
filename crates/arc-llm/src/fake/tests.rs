use super::*;
use crate::wire::{
    ContentBlock, Message, MessageRole, StopReason, TokenUsage, Usage, decode_response,
};
use crate::{Role, RoleConfig};
use pollster::block_on;

fn req(text: &str) -> MessagesRequest {
    RoleConfig::default_for(Role::Source)
        .request(vec![], vec![Message::user(text)])
        .unwrap()
}

fn response(text: &str) -> MessagesResponse {
    MessagesResponse {
        id: "msg_fake".into(),
        model: "claude-opus-5-5".into(),
        role: MessageRole::Assistant,
        content: vec![ContentBlock::Text { text: text.into() }],
        stop_reason: StopReason::EndTurn,
        stop_details: None,
        usage: Usage {
            tokens: TokenUsage {
                input_tokens: 1,
                output_tokens: 2,
                ..TokenUsage::default()
            },
            ..Usage::default()
        },
        extra: serde_json::Map::new(),
    }
}

#[test]
fn scripted_in_order() {
    let fake = FakeTransport::new();
    assert!(!fake.is_paid());
    let err = TransportError::Network {
        message: "reset".into(),
        sent: true,
    };
    fake.push_response(&response("first"))
        .push_raw("not json")
        .push_error(err.clone());

    let first = block_on(fake.send(&req("a"))).unwrap();
    assert_eq!(decode_response(&first).unwrap(), response("first"));
    assert_eq!(block_on(fake.send(&req("b"))).unwrap().body, "not json");
    assert_eq!(block_on(fake.send(&req("c"))), Err(err));
    // Script exhausted: an error, never a made-up reply.
    assert!(matches!(
        block_on(fake.send(&req("d"))),
        Err(TransportError::Io(m)) if m.contains("no scripted reply")
    ));

    assert_eq!(fake.requests(), [req("a"), req("b"), req("c"), req("d")]);
    assert_eq!(fake.calls(), 4);
}

#[test]
fn api_errors_and_last_request() {
    let fake = FakeTransport::new();
    assert_eq!(fake.last_request(), None);
    fake.push_api_error(
        401,
        r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
    );
    let err = block_on(fake.send(&req("auth"))).unwrap_err();
    assert!(
        matches!(&err, TransportError::Api { status: 401, error_type, .. } if error_type == "authentication_error"),
        "{err:?}"
    );
    assert_eq!(fake.last_request(), Some(req("auth")));
}

#[test]
fn unpolled_send_does_nothing() {
    let fake = FakeTransport::paid_for_test();
    fake.push_response(&response("kept"));
    let r = req("dropped");
    drop(fake.send(&r));
    assert_eq!(fake.calls(), 0);
    assert_eq!(fake.last_request(), None);
    let reply = block_on(fake.send(&req("polled"))).unwrap();
    assert_eq!(decode_response(&reply).unwrap(), response("kept"));
    assert_eq!(fake.calls(), 1);
}

#[test]
fn paid_for_test_counts_calls_and_is_paid() {
    let fake = FakeTransport::paid_for_test();
    assert!(fake.is_paid());
    assert_eq!(fake.calls(), 0);
    fake.push_response(&response("x"));
    let t: &dyn Transport = &fake;
    block_on(t.send(&req("x"))).unwrap();
    assert_eq!(fake.calls(), 1);
}

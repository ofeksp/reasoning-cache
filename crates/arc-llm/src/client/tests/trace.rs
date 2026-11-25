//! D66 A3: the `complete` span of every call, as a scoped capturing subscriber prints it when
//! the span closes (fields recorded at the end included).

use std::io::Write as _;

use tracing::instrument::WithSubscriber as _;
use tracing_subscriber::fmt::format::FmtSpan;

use super::*;

/// Everything a scoped `fmt` subscriber (no ANSI, close events) writes.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }

    /// The `complete` span's close line.
    fn close_line(&self) -> String {
        let text = self.text();
        let lines: Vec<&str> = (text.lines())
            .filter(|l| l.contains("complete{") && l.contains("close"))
            .collect();
        assert_eq!(lines.len(), 1, "{text}");
        lines[0].to_owned()
    }
}

/// Runs `call` under a scoped subscriber at `trace` that writes to the returned capture.
async fn traced<T>(call: impl Future<Output = T>) -> (T, Captured) {
    let out = Captured::default();
    let writer = out.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_span_events(FmtSpan::CLOSE)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let value = call.with_subscriber(subscriber).await;
    let _ = out.clone().flush();
    (value, out)
}

#[track_caller]
fn has(line: &str, fields: &[&str]) {
    for field in fields {
        assert!(line.contains(field), "{field:?} not in: {line}");
    }
}

#[tokio::test]
async fn a_paid_call_has_its_span_with_tokens_retries_and_cost() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    fake.push_api_error(529, &api_error("overloaded_error").to_string());
    let body = response(
        OPUS,
        "end_turn",
        &json!({"input_tokens": 120, "output_tokens": 30,
                "cache_read_input_tokens": 7, "cache_creation_input_tokens": 5}),
    );
    fake.push_raw(body.to_string());
    let (sleep, _) = recorded_sleep();
    let client =
        LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path)).with_sleep(sleep);
    let (resp, out) = traced(client.complete(Role::Builder, req(Role::Builder))).await;
    resp.unwrap();
    let charged = cost(&body).total().0;
    has(
        &out.close_line(),
        &[
            "role=B",
            &format!("model={OPUS}"),
            "structured=false",
            "outcome=\"ok\"",
            "input_tokens=120",
            "output_tokens=30",
            "cache_read_tokens=7",
            "cache_write_tokens=5",
            "retries=1",
            &format!("cost_micro_usd={charged}"),
            "ms=",
            "time.busy=",
        ],
    );
    assert!(charged > 0);
}

#[tokio::test]
async fn a_refused_call_has_its_outcome_and_zero_usage() {
    // The budget guard refuses: nothing sent, nothing charged.
    let (_d, path) = ledger();
    let r = req(Role::Judge);
    let fake = Arc::new(FakeTransport::paid_for_test());
    fake.push_raw(ok_body(OPUS).to_string());
    let g = guard(&path, "run", estimate(&r) - 1, 100_000_000);
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), g);
    let (resp, out) = traced(client.complete(Role::Judge, r)).await;
    assert!(matches!(resp, Err(LlmError::Budget(_))), "{resp:?}");
    has(
        &out.close_line(),
        &[
            "role=J",
            "outcome=\"budget\"",
            "input_tokens=0",
            "output_tokens=0",
            "retries=0",
            "cost_micro_usd=0",
        ],
    );
    assert_eq!(fake.calls(), 0);

    // The model refuses: its settled charge, with the reply's tokens.
    let (_d, path) = ledger();
    let mut body = response(
        OPUS,
        "refusal",
        &json!({"input_tokens": 40, "output_tokens": 0}),
    );
    body["content"] = json!([]);
    body["stop_details"] = json!({"type": "refusal", "category": "cyber",
                                  "explanation": "REFUSAL-TEXT-SENTINEL"});
    let fake = Arc::new(FakeTransport::paid_for_test());
    fake.push_raw(body.to_string());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake, roomy(&path));
    let (resp, out) = traced(client.complete(Role::Source, req(Role::Source))).await;
    assert!(matches!(resp, Err(LlmError::Refused { .. })), "{resp:?}");
    let line = out.close_line();
    has(
        &line,
        &[
            "role=S",
            "outcome=\"refused\"",
            "input_tokens=40",
            "cost_micro_usd=160",
        ],
    );
    assert!(!out.text().contains("REFUSAL-TEXT-SENTINEL"), "{line}");
}

#[tokio::test]
async fn a_free_call_has_its_span_and_zero_cost() {
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(ok_body(HAIKU).to_string());
    let client = LlmClient::fake(RoleConfigs::defaults(), fake);
    let (resp, out) = traced(client.complete(Role::Target, req(Role::Target))).await;
    resp.unwrap();
    has(
        &out.close_line(),
        &[
            "role=T",
            "outcome=\"ok\"",
            "input_tokens=120",
            "output_tokens=30",
            "retries=0",
            "cost_micro_usd=0",
        ],
    );
    // The reply's text ("4") is never a field.
    assert!(!out.text().contains("text"), "{}", out.text());
}

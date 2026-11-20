use super::*;
use crate::RoleConfig;
use crate::budget::{BudgetConfig, Cap, Clock};
use crate::http::HttpTransport;
use crate::pricing::{MicroUsd, PriceTable};
use crate::wire::Message;
use jiff::Timestamp;
use secrecy::SecretString;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Never a real key: the tests check that this exact text never leaks.
const SENTINEL: &str = "SENTINEL-KEY-do-not-leak-91c3";
const OPUS: &str = "claude-opus-5-5";
const HAIKU: &str = "claude-haiku-5-5";

#[derive(Debug)]
struct Fixed;
impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        "2026-11-20T12:00:00Z".parse().unwrap()
    }
}

/// A temp ledger (never the real per-user one) and its path.
fn ledger() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.jsonl");
    (dir, path)
}

fn guard(path: &Path, run_id: &str, run_cap: u64, monthly_cap: u64) -> BudgetGuard {
    let config = BudgetConfig {
        run_cap: MicroUsd(run_cap),
        monthly_cap: MicroUsd(monthly_cap),
        ledger_path: path.to_owned(),
        run_id: run_id.to_owned(),
        lock_timeout: Duration::from_secs(5),
    };
    BudgetGuard::new(
        config,
        Arc::new(PriceTable::bundled().unwrap()),
        Arc::new(Fixed),
    )
}

fn roomy(path: &Path) -> BudgetGuard {
    guard(path, "run", 100_000_000, 100_000_000)
}

fn req(role: Role) -> MessagesRequest {
    RoleConfig::default_for(role)
        .request(vec![], vec![Message::user("what is 2+2?")])
        .unwrap()
}

fn estimate(req: &MessagesRequest) -> u64 {
    PriceTable::bundled().unwrap().max_cost(req).unwrap().0
}

fn cost(body: &Value) -> CallCost {
    let resp: MessagesResponse = serde_json::from_value(body.clone()).unwrap();
    PriceTable::bundled()
        .unwrap()
        .cost(&resp.usage, &resp.model)
}

fn response(model: &str, stop: &str, usage: &Value) -> Value {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": model,
        "content": [{"type": "text", "text": "4"}],
        "stop_reason": stop, "usage": usage,
    })
}

fn ok_body(model: &str) -> Value {
    response(
        model,
        "end_turn",
        &json!({"input_tokens": 120, "output_tokens": 30}),
    )
}

fn lines(path: &Path) -> Vec<Value> {
    match std::fs::read_to_string(path) {
        Ok(s) => s
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => panic!("{e}"),
    }
}

fn kinds(path: &Path) -> Vec<String> {
    lines(path)
        .iter()
        .map(|l| l["kind"].as_str().unwrap().to_owned())
        .collect()
}

/// Records every backoff instead of sleeping.
fn recorded_sleep() -> (SleepFn, Arc<Mutex<Vec<Duration>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let l = Arc::clone(&log);
    let sleep: SleepFn = Arc::new(move |d| {
        l.lock().unwrap().push(d);
        Box::pin(std::future::ready(()))
    });
    (sleep, log)
}

fn http(base: &str, timeout: Duration) -> HttpTransport {
    HttpTransport::new(base, SecretString::from(SENTINEL), timeout).unwrap()
}

/// A guarded HTTP client against `base`, with recorded (instant) backoff.
fn live(base: &str, guard: BudgetGuard) -> (LlmClient, Arc<Mutex<Vec<Duration>>>) {
    let (sleep, log) = recorded_sleep();
    let t = http(base, Duration::from_secs(10));
    let client = LlmClient::live(RoleConfigs::defaults(), t, guard, None)
        .unwrap()
        .with_sleep(sleep);
    (client, log)
}

async fn server_answering(template: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(template)
        .mount(&server)
        .await;
    server
}

async fn received(server: &MockServer) -> Vec<wiremock::Request> {
    server.received_requests().await.unwrap()
}

fn api_error(kind: &str) -> Value {
    json!({"type": "error", "error": {"type": kind, "message": "nope"}, "request_id": "req_42"})
}

#[tokio::test]
async fn refused_reservation_makes_zero_transport_calls() {
    let (_d, path) = ledger();
    let r = req(Role::Source);
    let fake = Arc::new(FakeTransport::paid_for_test());
    fake.push_raw(ok_body(OPUS).to_string());
    let g = guard(&path, "run", estimate(&r) - 1, 100_000_000);
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), g);
    let err = client.complete(Role::Source, r).await.unwrap_err();
    assert!(
        matches!(
            err,
            LlmError::Budget(BudgetError::WouldExceed { cap: Cap::Run, .. })
        ),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 0);
    assert_eq!(kinds(&path), [""; 0]);
}

#[tokio::test]
async fn guard_refuses_before_any_http_request() {
    let server = server_answering(ResponseTemplate::new(200).set_body_json(ok_body(OPUS))).await;
    let (_d, path) = ledger();
    let r = req(Role::Source);
    let (client, _) = live(
        &server.uri(),
        guard(&path, "run", estimate(&r) - 1, 100_000_000),
    );
    let err = client.complete(Role::Source, r).await.unwrap_err();
    assert!(
        matches!(
            err,
            LlmError::Budget(BudgetError::WouldExceed { cap: Cap::Run, .. })
        ),
        "{err:?}"
    );
    assert!(received(&server).await.is_empty());
    assert_eq!(kinds(&path), [""; 0]);
}

#[tokio::test]
async fn monthly_cap_refuses_before_http() {
    let server = server_answering(ResponseTemplate::new(200).set_body_json(ok_body(OPUS))).await;
    let (_d, path) = ledger();
    let r = req(Role::Source);
    let e = estimate(&r);
    // Another run holds one estimate open in the shared ledger.
    let other = guard(&path, "other-run", u64::MAX, u64::MAX);
    let held = other.reserve(Role::Source, &r).unwrap();
    drop(held);
    let (client, _) = live(&server.uri(), guard(&path, "run", u64::MAX, 2 * e - 1));
    let err = client.complete(Role::Source, r).await.unwrap_err();
    assert!(
        matches!(
            err,
            LlmError::Budget(BudgetError::WouldExceed {
                cap: Cap::Monthly,
                ..
            })
        ),
        "{err:?}"
    );
    assert!(received(&server).await.is_empty());
    assert_eq!(kinds(&path), ["reserve"]);
}

#[tokio::test]
async fn sends_documented_headers_and_settles() {
    let body = ok_body(OPUS);
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let r = req(Role::Source);
    let resp = client.complete(Role::Source, r.clone()).await.unwrap();
    assert_eq!(resp.text(), "4");

    let reqs = received(&server).await;
    assert_eq!(reqs.len(), 1);
    let h = |name: &str| {
        reqs[0]
            .headers
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
    };
    assert_eq!(h("x-api-key").as_deref(), Some(SENTINEL));
    assert_eq!(h("anthropic-version").as_deref(), Some("2026-10-21"));
    assert_eq!(h("content-type").as_deref(), Some("application/json"));
    assert_eq!(h("anthropic-beta"), None);
    let sent: Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(sent, serde_json::to_value(&r).unwrap());

    let l = lines(&path);
    assert_eq!(kinds(&path), ["reserve", "settle"]);
    assert_eq!(l[0]["estimate_micro_usd"], estimate(&r));
    assert_eq!(l[1]["cost_micro_usd"], cost(&body).total().0);
    assert!(cost(&body).total().0 > 0);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains(SENTINEL));

    let report = client.budget_report().await.unwrap().unwrap();
    assert_eq!(report.role(Role::Source).calls, 1);
    assert_eq!(report.total_cost(), cost(&body).total());
}

#[tokio::test]
async fn fallback_sends_beta_header_and_settles_per_model() {
    let usage = json!({"input_tokens": 0, "output_tokens": 0, "iterations": [
        {"type": "message", "model": OPUS, "input_tokens": 40, "output_tokens": 0},
        {"type": "fallback_message", "model": HAIKU, "input_tokens": 60, "output_tokens": 20},
    ]});
    let body = response(HAIKU, "end_turn", &usage);
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let mut cfg = RoleConfig::default_for(Role::Source);
    cfg.fallbacks = vec![HAIKU.into()];
    let r = cfg.request(vec![], vec![Message::user("hi")]).unwrap();
    let resp = client.complete(Role::Source, r).await.unwrap();
    assert_eq!(resp.model, HAIKU);

    let reqs = received(&server).await;
    let beta = reqs[0].headers.get("anthropic-beta").unwrap();
    assert_eq!(beta.to_str().unwrap(), "server-side-fallback-2026-07-01");

    let settle = &lines(&path)[1];
    let expected = cost(&body);
    assert_eq!(settle["by_model"][OPUS], expected.by_model()[OPUS].0);
    assert_eq!(settle["by_model"][HAIKU], expected.by_model()[HAIKU].0);
    assert_eq!(settle["cost_micro_usd"], expected.total().0);
}

#[tokio::test]
async fn refusal_is_an_error_settled_at_served_model() {
    let mut body = response(
        OPUS,
        "refusal",
        &json!({"input_tokens": 40, "output_tokens": 0}),
    );
    body["content"] = json!([]);
    body["stop_details"] =
        json!({"type": "refusal", "category": "cyber", "explanation": "not this one"});
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let err = client
        .complete(Role::Source, req(Role::Source))
        .await
        .unwrap_err();
    let LlmError::Refused {
        category,
        explanation,
        served_model,
        cost: charged,
    } = err
    else {
        panic!("expected Refused, got {err:?}");
    };
    assert_eq!(category.as_deref(), Some("cyber"));
    assert_eq!(explanation.as_deref(), Some("not this one"));
    assert_eq!(served_model, OPUS);
    assert_eq!(*charged, cost(&body));
    assert_eq!(
        charged.total(),
        MicroUsd(160),
        "40 Opus input tokens at $4/MTok"
    );
    assert_eq!(kinds(&path), ["reserve", "settle"]);
    assert_eq!(lines(&path)[1]["cost_micro_usd"], 160);
}

#[tokio::test]
async fn api_errors_release_reservation() {
    for (status, kind) in [
        (400, "invalid_request_error"),
        (401, "authentication_error"),
    ] {
        let tpl = ResponseTemplate::new(status).set_body_json(api_error(kind));
        let server = server_answering(tpl).await;
        let (_d, path) = ledger();
        let (client, sleeps) = live(&server.uri(), roomy(&path));
        let err = client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err();
        let LlmError::Transport(TransportError::Api {
            status: s,
            error_type,
            request_id,
            ..
        }) = &err
        else {
            panic!("expected Api, got {err:?}");
        };
        assert_eq!((*s, error_type.as_str()), (status, kind));
        assert_eq!(request_id.as_deref(), Some("req_42"));
        assert!(!format!("{err} {err:?}").contains(SENTINEL));
        assert_eq!(kinds(&path), ["reserve", "release"]);
        assert_eq!(received(&server).await.len(), 1, "{status} is not retried");
        assert!(sleeps.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn retry_after_honoured_spend_cap_not_retried() {
    // 429 with retry-after: waits at least that long, then succeeds on one reservation.
    let server = MockServer::start().await;
    let limited = ResponseTemplate::new(429)
        .insert_header("retry-after", "7")
        .set_body_json(api_error("rate_limit_error"));
    Mock::given(method("POST"))
        .respond_with(limited)
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ok_body(HAIKU)))
        .mount(&server)
        .await;
    let (_d, path) = ledger();
    let (client, sleeps) = live(&server.uri(), roomy(&path));
    client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap();
    assert_eq!(received(&server).await.len(), 2);
    assert_eq!(*sleeps.lock().unwrap(), [Duration::from_secs(7)]);
    assert_eq!(kinds(&path), ["reserve", "settle"]);

    // 429 without retry-after (a spend cap), or asking for more than the 60 s cap: no retry.
    for header in [None, Some("61")] {
        let mut tpl = ResponseTemplate::new(429).set_body_json(api_error("rate_limit_error"));
        if let Some(h) = header {
            tpl = tpl.insert_header("retry-after", h);
        }
        let server = server_answering(tpl).await;
        let (_d, path) = ledger();
        let (client, sleeps) = live(&server.uri(), roomy(&path));
        let err = client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                LlmError::Transport(TransportError::Api { status: 429, .. })
            ),
            "{err:?}"
        );
        assert_eq!(received(&server).await.len(), 1, "retry-after {header:?}");
        assert!(sleeps.lock().unwrap().is_empty());
        assert_eq!(kinds(&path), ["reserve", "release"]);
    }
}

#[tokio::test]
async fn overloaded_retried_up_to_max_retries() {
    for status in [500, 529] {
        let tpl = ResponseTemplate::new(status).set_body_json(api_error("overloaded_error"));
        let server = server_answering(tpl).await;
        let (_d, path) = ledger();
        let (client, sleeps) = live(&server.uri(), roomy(&path));
        let err = client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            LlmError::Transport(TransportError::Api { .. })
        ));
        assert_eq!(received(&server).await.len(), 1 + DEFAULT_MAX_RETRIES);
        let sleeps = sleeps.lock().unwrap().clone();
        assert_eq!(sleeps, [Duration::from_secs(1), Duration::from_secs(2)]);
        assert_eq!(kinds(&path), ["reserve", "release"], "one reservation");
    }
    // max_retries is configurable; 0 disables retries.
    let tpl = ResponseTemplate::new(529).set_body_json(api_error("overloaded_error"));
    let server = server_answering(tpl).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let client = client.with_max_retries(0);
    assert!(
        client
            .complete(Role::Target, req(Role::Target))
            .await
            .is_err()
    );
    assert_eq!(received(&server).await.len(), 1);
}

#[tokio::test]
async fn timeout_keeps_reservation() {
    let tpl = ResponseTemplate::new(200)
        .set_body_json(ok_body(HAIKU))
        .set_delay(Duration::from_secs(5));
    let server = server_answering(tpl).await;
    let (_d, path) = ledger();
    let (sleep, sleeps) = recorded_sleep();
    let t = http(&server.uri(), Duration::from_millis(200));
    let client = LlmClient::live(RoleConfigs::defaults(), t, roomy(&path), None)
        .unwrap()
        .with_sleep(sleep);
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            LlmError::Transport(TransportError::Network { sent: true, .. })
        ),
        "{err:?}"
    );
    assert_eq!(kinds(&path), ["reserve"], "held open at its estimate");
    assert!(
        sleeps.lock().unwrap().is_empty(),
        "a sent request is not retried"
    );
    let report = client.budget_report().await.unwrap().unwrap();
    assert_eq!(report.role(Role::Target).open, 1);
}

#[tokio::test]
async fn connect_failure_releases_reservation() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let (_d, path) = ledger();
    let (client, sleeps) = live(&format!("http://127.0.0.1:{port}"), roomy(&path));
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            LlmError::Transport(TransportError::Network { sent: false, .. })
        ),
        "{err:?}"
    );
    assert!(!format!("{err} {err:?}").contains(SENTINEL));
    assert_eq!(
        sleeps.lock().unwrap().len(),
        DEFAULT_MAX_RETRIES,
        "pre-send: retried"
    );
    assert_eq!(kinds(&path), ["reserve", "release"]);
}

#[tokio::test]
async fn latched_stop_after_flagged_settle() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    // Served by a model missing from the price table: recorded, then Flagged.
    fake.push_raw(ok_body("claude-mystery-1").to_string());
    fake.push_raw(ok_body(HAIKU).to_string());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(
        matches!(err, LlmError::Budget(BudgetError::Flagged { .. })),
        "{err:?}"
    );
    for _ in 0..2 {
        let err = client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err();
        let LlmError::RunStopped { reason } = err else {
            panic!("expected RunStopped, got {err:?}");
        };
        assert!(reason.contains("flagged"), "{reason}");
    }
    assert_eq!(fake.calls(), 1, "nothing sent after the latch");
    assert_eq!(
        kinds(&path),
        ["reserve", "settle"],
        "nothing reserved after the latch"
    );
}

#[test]
fn stop_errors_latch_others_do_not() {
    let path = PathBuf::from("ledger");
    let stops = [
        BudgetError::Flagged {
            unknown_models: vec![],
            nonstandard: vec![],
            cost: MicroUsd(1),
        },
        BudgetError::EstimateExceeded {
            estimate: MicroUsd(1),
            cost: MicroUsd(2),
        },
        BudgetError::Ledger {
            path: path.clone(),
            line: 1,
            reason: String::new(),
        },
        BudgetError::LockTimeout {
            path: path.clone(),
            waited: Duration::ZERO,
        },
        BudgetError::UnsafeLedger { path, reason: "x" },
    ];
    assert!(stops.iter().all(stops_run));
    let nested = BudgetError::Undecodable {
        source: TransportError::Io(String::new()),
        settled: true,
        settle_error: Some(Box::new(BudgetError::EstimateExceeded {
            estimate: MicroUsd(1),
            cost: MicroUsd(2),
        })),
    };
    assert!(stops_run(&nested));
    let held = BudgetError::Undecodable {
        source: TransportError::Io(String::new()),
        settled: false,
        settle_error: None,
    };
    assert!(!stops_run(&held));
    assert!(!stops_run(&BudgetError::NoRunCap));
}

#[tokio::test]
async fn free_clients_skip_the_guard_and_refuse_paid_transports() {
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(ok_body(HAIKU).to_string());
    let client = LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake));
    assert!(!client.is_paid());
    let resp = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap();
    assert_eq!(resp.model, HAIKU);
    assert_eq!(client.budget_report().await.unwrap(), None);
    assert_eq!(client.finish().await.unwrap(), None);

    // A paid transport handed to a free constructor is never called.
    let paid = Arc::new(FakeTransport::paid_for_test());
    let client = LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&paid));
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Setup(_)), "{err:?}");
    assert_eq!(paid.calls(), 0);

    // Replay: free, and a miss is an error.
    let dir = tempfile::tempdir().unwrap();
    let client = LlmClient::replay(RoleConfigs::defaults(), dir.path());
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        LlmError::Transport(TransportError::ReplayMiss { .. })
    ));
}

#[tokio::test]
async fn record_errors_fail_the_run() {
    // The reply echoes the key, so the recorder must refuse to write it.
    let mut body = ok_body(HAIKU);
    body["content"][0]["text"] = json!(format!("your key is {SENTINEL}"));
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (_d, path) = ledger();
    let fixtures = tempfile::tempdir().unwrap();
    let t = http(&server.uri(), Duration::from_secs(10));
    let client = LlmClient::live(
        RoleConfigs::defaults(),
        t,
        roomy(&path),
        Some(fixtures.path().to_owned()),
    )
    .unwrap();
    assert!(!format!("{client:?}").contains(SENTINEL));
    client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap();
    assert_eq!(std::fs::read_dir(fixtures.path()).unwrap().count(), 0);
    let err = client.finish().await.unwrap_err();
    assert!(
        matches!(&err, LlmError::Record(e) if e.len() == 1),
        "{err:?}"
    );
    assert!(!format!("{err} {err:?}").contains(SENTINEL));

    // A clean recording finishes with the run report.
    let server = server_answering(ResponseTemplate::new(200).set_body_json(ok_body(HAIKU))).await;
    let t = http(&server.uri(), Duration::from_secs(10));
    let client = LlmClient::live(
        RoleConfigs::defaults(),
        t,
        roomy(&path),
        Some(fixtures.path().into()),
    )
    .unwrap();
    client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap();
    assert_eq!(std::fs::read_dir(fixtures.path()).unwrap().count(), 1);
    let report = client.finish().await.unwrap().unwrap();
    assert_eq!(report.role(Role::Target).calls, 2);
}

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
}

#[test]
fn live_requires_explicit_opt_in() {
    let setup = |vars: &[(&str, &str)]| match LlmClient::live_from_env(env(vars)) {
        Err(e) => e,
        Ok(c) => panic!("{vars:?} must not build a live client: {c:?}"),
    };
    let key = ("ANTHROPIC_API_KEY", SENTINEL);
    let budget = ("ARC_BUDGET_USD", "1");
    for vars in [
        &[key, budget][..],
        &[("ARC_LIVE", "0"), key, budget],
        &[("ARC_LIVE", "yes"), key, budget],
    ] {
        let e = setup(vars);
        assert!(
            matches!(&e, LlmError::Setup(m) if m.contains("ARC_LIVE")),
            "{e:?}"
        );
    }
    let e = setup(&[("ARC_LIVE", "1"), budget]);
    assert!(
        matches!(&e, LlmError::Setup(m) if m.contains("ANTHROPIC_API_KEY")),
        "{e:?}"
    );
    let e = setup(&[("ARC_LIVE", "1"), key]);
    assert!(
        matches!(e, LlmError::Budget(BudgetError::NoRunCap)),
        "{e:?}"
    );
    let e = setup(&[("ARC_LIVE", "1"), key, budget, ("ARC_RECORD", "1")]);
    assert!(
        matches!(&e, LlmError::Setup(m) if m.contains("ARC_FIXTURES_DIR")),
        "{e:?}"
    );
    let e = setup(&[
        ("ARC_LIVE", "1"),
        key,
        budget,
        ("ANTHROPIC_BASE_URL", "http://example.com"),
    ]);
    assert!(!format!("{e} {e:?}").contains(SENTINEL));

    // Everything present: builds (touching no file) and is paid. Never sends here.
    let c = LlmClient::live_from_env(env(&[("ARC_LIVE", "1"), key, budget])).unwrap();
    assert!(c.is_paid());
    assert!(!format!("{c:?}").contains(SENTINEL));
}

use super::*;
use crate::RoleConfig;
use crate::budget::{BudgetConfig, Cap};
use crate::http::HttpTransport;
use crate::http::tests::{dead_port, raw_server};
use crate::pricing::{MicroUsd, PriceTable};
use crate::test_util::{Fixed, kinds, lines};
use crate::transport::{SendFuture, sealed};
use crate::wire::{ContentBlock, FallbackEntry, InputBlock, Message, MessageRole};
use secrecy::SecretString;
use serde_json::{Value, json};
use std::collections::{BTreeSet, VecDeque};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Never a real key: the tests check that this exact text never leaks.
const SENTINEL: &str = "SENTINEL-KEY-do-not-leak-91c3";
const OPUS: &str = "claude-opus-5-5";
const HAIKU: &str = "claude-haiku-5-5";

/// A temp ledger (never the real per-user one) and its path.
fn ledger() -> (tempfile::TempDir, PathBuf) {
    let dir = crate::test_util::private_tempdir();
    let path = dir.path().join("ledger.jsonl");
    (dir, path)
}

/// A guard on `path`. Run ids are made unique per ledger, because stop latches are
/// process-wide per run id and tests may share a process.
fn guard(path: &Path, run_id: &str, run_cap: u64, monthly_cap: u64) -> BudgetGuard {
    guard_with_lock(path, run_id, run_cap, monthly_cap, Duration::from_secs(5))
}

fn guard_with_lock(
    path: &Path,
    run_id: &str,
    run_cap: u64,
    monthly_cap: u64,
    lock_timeout: Duration,
) -> BudgetGuard {
    let config = BudgetConfig {
        run_cap: MicroUsd(run_cap),
        monthly_cap: MicroUsd(monthly_cap),
        ledger_path: path.to_owned(),
        run_id: format!("{}:{run_id}", path.display()),
        lock_timeout,
    };
    BudgetGuard::new(
        config,
        Arc::new(PriceTable::bundled().unwrap()),
        Arc::new(Fixed("2026-11-20T12:00:00Z".parse().unwrap())),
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
        // Exponential from 1 s with jitter: [1, 2) then [2, 4).
        let sleeps = sleeps.lock().unwrap().clone();
        assert_eq!(sleeps.len(), 2);
        assert!((1..2).contains(&sleeps[0].as_secs()), "{sleeps:?}");
        assert!((2..4).contains(&sleeps[1].as_secs()), "{sleeps:?}");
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
    let (_d, path) = ledger();
    let base = format!("http://127.0.0.1:{}", dead_port());
    let (client, sleeps) = live(&base, roomy(&path));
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
        assert!(reason.to_string().contains("flagged"), "{reason}");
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
        BudgetError::UnsafeLedger {
            path: path.clone(),
            reason: "x",
        },
        BudgetError::Io {
            path,
            source: std::io::Error::other("disk"),
        },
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
    assert!(
        matches!(err, LlmError::Setup(SetupError::PaidWithoutGuard)),
        "{err:?}"
    );
    assert_eq!(paid.calls(), 0);

    // Replay: free, and a miss is an error.
    let dir = crate::test_util::private_tempdir();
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
    let fixtures = crate::test_util::private_tempdir();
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

    // Fails early: the next call stops without reserving or sending.
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    let LlmError::RunStopped { reason } = &err else {
        panic!("expected RunStopped, got {err:?}");
    };
    assert!(reason.to_string().contains("secret detected"), "{reason}");
    assert_eq!(received(&server).await.len(), 1);
    assert_eq!(kinds(&path), ["reserve", "settle"]);

    // finish still reports the errors, with the spend report.
    let err = client.finish().await.unwrap_err();
    let LlmError::Record { errors, report } = &err else {
        panic!("expected Record, got {err:?}");
    };
    assert_eq!(errors.len(), 1);
    assert_eq!(report.as_ref().unwrap().role(Role::Target).calls, 1);
    assert!(!format!("{err} {err:?}").contains(SENTINEL));

    // A clean recording finishes with the run report.
    let server = server_answering(ResponseTemplate::new(200).set_body_json(ok_body(HAIKU))).await;
    let (_d2, path) = ledger();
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
    assert_eq!(report.role(Role::Target).calls, 1);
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
        assert!(matches!(e, LlmError::Setup(SetupError::NotLive)), "{e:?}");
    }
    let e = setup(&[("ARC_LIVE", "1"), budget]);
    assert!(
        matches!(e, LlmError::Setup(SetupError::MissingKey)),
        "{e:?}"
    );
    let e = setup(&[("ARC_LIVE", "1"), ("ANTHROPIC_API_KEY", " "), budget]);
    assert!(
        matches!(e, LlmError::Setup(SetupError::MissingKey)),
        "{e:?}"
    );
    let e = setup(&[("ARC_LIVE", "1"), key]);
    assert!(
        matches!(e, LlmError::Budget(BudgetError::NoRunCap)),
        "{e:?}"
    );
    let e = setup(&[("ARC_LIVE", "1"), key, budget, ("ARC_RECORD", "1")]);
    assert!(
        matches!(e, LlmError::Setup(SetupError::NoFixturesDir)),
        "{e:?}"
    );
    let e = setup(&[("ARC_LIVE", "1"), key, budget, ("ARC_RECORD", "yes")]);
    assert!(
        matches!(e, LlmError::Setup(SetupError::BadRecordFlag { .. })),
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

/// M5/15b A1 (D75 a): whether a client writes fixtures and the run cap its guard enforces are
/// read from the client itself: true / `Some` only where the mode says so.
#[test]
fn records_fixtures_and_run_cap_come_from_the_client() {
    let fixtures = crate::test_util::private_tempdir();
    let dir = fixtures.path().to_str().unwrap().to_owned();
    let key = ("ANTHROPIC_API_KEY", SENTINEL);
    let budget = ("ARC_BUDGET_USD", "1.5");
    let base = [("ARC_LIVE", "1"), key, budget];
    let live = LlmClient::live_from_env(env(&base)).unwrap();
    assert!(!live.records_fixtures());
    assert_eq!(live.run_cap(), Some(MicroUsd(1_500_000)));
    let mut vars = base.to_vec();
    vars.extend([("ARC_RECORD", "1"), ("ARC_FIXTURES_DIR", dir.as_str())]);
    let recording = LlmClient::live_from_env(env(&vars)).unwrap();
    assert!(recording.records_fixtures());
    assert_eq!(recording.run_cap(), Some(MicroUsd(1_500_000)));
    vars.retain(|(k, _)| *k != "ARC_RECORD");
    vars.push(("ARC_RECORD", "0"));
    let off = LlmClient::live_from_env(env(&vars)).unwrap();
    assert!(!off.records_fixtures());
    // An in-crate paid fake: its guard's cap, never a recorder.
    let (_d, path) = ledger();
    let fake: Arc<dyn Transport> = Arc::new(FakeTransport::new());
    let guarded = LlmClient::guarded(RoleConfigs::defaults(), fake, guard(&path, "r", 7, 100));
    assert!(!guarded.records_fixtures());
    assert_eq!(guarded.run_cap(), Some(MicroUsd(7)));
    // Free clients: no guard, no recording.
    let replay = LlmClient::replay(RoleConfigs::defaults(), fixtures.path());
    let free = LlmClient::fake(RoleConfigs::defaults(), FakeTransport::new());
    for c in [&replay, &free] {
        assert!(!c.records_fixtures());
        assert_eq!(c.run_cap(), None);
    }
    // Neither accessor's value carries the key.
    assert!(!format!("{:?}", recording.run_cap()).contains(SENTINEL));
}

/// A paid in-crate transport: scripted replies, and it records whether its run was already
/// latched when a send arrived. With `latch_on_send` it latches the run while sending.
#[derive(Debug)]
struct Probe {
    run_id: String,
    latch_on_send: bool,
    replies: Mutex<VecDeque<Result<RawReply, TransportError>>>,
    calls: AtomicUsize,
    sent_while_latched: AtomicUsize,
    /// Set while sending (see [`Probe::arm`]).
    armed: Mutex<Option<Arc<AtomicBool>>>,
}

impl Probe {
    fn new(guard: &BudgetGuard, latch_on_send: bool) -> Arc<Self> {
        Arc::new(Self {
            run_id: guard.config().run_id.clone(),
            latch_on_send,
            replies: Mutex::default(),
            calls: AtomicUsize::new(0),
            sent_while_latched: AtomicUsize::new(0),
            armed: Mutex::default(),
        })
    }

    /// Set `flag` while sending: with a client's `panic_after_guard_work`, any guard work
    /// after the send panics (and latches the run).
    fn arm(&self, flag: &Arc<AtomicBool>) {
        *self.armed.lock().unwrap() = Some(Arc::clone(flag));
    }

    fn push(&self, reply: Result<RawReply, TransportError>) {
        self.replies.lock().unwrap().push_back(reply);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl sealed::Sealed for Probe {}

impl Transport for Probe {
    fn is_paid(&self) -> bool {
        true
    }

    fn send<'a>(&'a self, _req: &'a MessagesRequest) -> SendFuture<'a> {
        Box::pin(async move {
            let latch = latch_for(&self.run_id);
            if latch.get().is_some() {
                self.sent_while_latched.fetch_add(1, Ordering::SeqCst);
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.latch_on_send {
                latch.set(reason("latched by the probe".into()));
            }
            if let Some(flag) = &*self.armed.lock().unwrap() {
                flag.store(true, Ordering::SeqCst);
            }
            let next = self.replies.lock().unwrap().pop_front();
            next.unwrap_or_else(|| Err(TransportError::Io("probe: no reply".into())))
        })
    }
}

fn raw(body: &Value) -> RawReply {
    RawReply {
        body: body.to_string(),
    }
}

fn stopped(err: &LlmError) -> String {
    match err {
        LlmError::RunStopped { reason } => reason.to_string(),
        other => panic!("expected RunStopped, got {other:?}"),
    }
}

#[tokio::test]
async fn monthly_cap_refusal_makes_zero_transport_calls() {
    let (_d, path) = ledger();
    let r = req(Role::Source);
    let other = guard(&path, "other-run", u64::MAX, u64::MAX);
    drop(other.reserve(Role::Source, &r).unwrap());
    let fake = Arc::new(FakeTransport::paid_for_test());
    let g = guard(&path, "run", u64::MAX, 2 * estimate(&r) - 1);
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), g);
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
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn truncated_body_keeps_reservation() {
    let resp = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 1000\r\n\r\n{\"id\":".to_vec();
    let (_d, path) = ledger();
    let (client, sleeps) = live(&raw_server(resp), roomy(&path));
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
    assert!(sleeps.lock().unwrap().is_empty());
}

#[tokio::test]
async fn redirect_not_followed() {
    let target = server_answering(ResponseTemplate::new(200).set_body_json(ok_body(HAIKU))).await;
    let location = format!("{}/v1/messages", target.uri());
    let server =
        server_answering(ResponseTemplate::new(307).insert_header("location", location.as_str()))
            .await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, LlmError::Transport(TransportError::Network { sent: true, message }) if message == "HTTP 307 redirect (not followed)"),
        "{err:?}"
    );
    assert!(!err.is_retryable());
    assert!(received(&target).await.is_empty(), "the key never left");
    assert_eq!(received(&server).await.len(), 1);
    assert_eq!(kinds(&path), ["reserve"], "a gateway may have billed it");
}

/// A gateway's or proxy's answer the client must not take for an API reply: a named
/// `(status, body)` case, its body's media type and the error it becomes.
struct NonApiReply {
    case: &'static str,
    status: u16,
    body: Vec<u8>,
    media_type: &'static str,
    message: &'static str,
}

/// D18, D48 (A3 for the success body): each answer fails after sending: one send, no retry and
/// no sleep, and the reservation stays open at its estimate (a gateway may have billed it).
#[tokio::test]
async fn non_api_replies_keep_the_reservation_and_are_not_retried() {
    const JSON: &str = "application/json";
    const NON_API_500: &str = "HTTP 500 with non-API body";
    let gateway_json = json!({"type": "gateway_error", "error": {"type": "x", "message": "y"}});
    let mut invalid_utf8_error =
        br#"{"type":"error","error":{"type":"api_error","message":""#.to_vec();
    invalid_utf8_error.extend_from_slice(b"\xff\xfe");
    invalid_utf8_error.extend_from_slice(br#""}}"#);
    let cases = [
        NonApiReply {
            case: "an HTML gateway page",
            status: 502,
            body: b"<html>bad gateway</html>".to_vec(),
            media_type: "text/plain",
            message: "HTTP 502 with non-API body",
        },
        NonApiReply {
            case: "a JSON gateway error",
            status: 500,
            body: gateway_json.to_string().into_bytes(),
            media_type: JSON,
            message: NON_API_500,
        },
        NonApiReply {
            case: "an error whose error is an array",
            status: 500,
            body: br#"{"type":"error","error":["x","y"]}"#.to_vec(),
            media_type: JSON,
            message: NON_API_500,
        },
        NonApiReply {
            case: "an array body",
            status: 500,
            body: br#"["error",{"type":"x","message":"y"},null]"#.to_vec(),
            media_type: JSON,
            message: NON_API_500,
        },
        NonApiReply {
            case: "a success body that is not UTF-8",
            status: 200,
            body: crate::http::tests::non_utf8_reply().0,
            media_type: JSON,
            message: "HTTP 200 body is not UTF-8",
        },
        NonApiReply {
            case: "an error body that is not UTF-8",
            status: 500,
            body: invalid_utf8_error,
            media_type: JSON,
            message: NON_API_500,
        },
    ];
    for NonApiReply {
        case,
        status,
        body,
        media_type,
        message: expected,
    } in cases
    {
        let tpl = ResponseTemplate::new(status).set_body_raw(body, media_type);
        let server = server_answering(tpl).await;
        let (_d, path) = ledger();
        let (client, sleeps) = live(&server.uri(), roomy(&path));
        let err = match client.complete(Role::Target, req(Role::Target)).await {
            Ok(reply) => panic!("{case}: taken for a reply: {reply:?}"),
            Err(err) => err,
        };
        assert!(
            matches!(&err, LlmError::Transport(TransportError::Network { sent: true, message }) if message == expected),
            "{case}: {err:?}"
        );
        assert!(!err.is_retryable(), "{case}");
        assert_eq!(received(&server).await.len(), 1, "{case}: one send");
        assert!(sleeps.lock().unwrap().is_empty(), "{case}: no sleep");
        assert_eq!(kinds(&path), ["reserve"], "{case}: reservation left open");
    }
}

#[tokio::test]
async fn retry_after_of_exactly_the_cap_is_retried() {
    let server = MockServer::start().await;
    let limited = ResponseTemplate::new(429)
        .insert_header("retry-after", "60")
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
    assert_eq!(*sleeps.lock().unwrap(), [MAX_BACKOFF]);
}

#[test]
fn backoff_floor_is_retry_after_and_cap_is_60s() {
    let limited = |s: u64| TransportError::Api {
        status: 429,
        error_type: "rate_limit_error".into(),
        message: String::new(),
        request_id: None,
        retry_after: Some(Duration::from_secs(s)),
    };
    let secs = Duration::from_secs;
    // retry-after below the exponential delay: the exponential delay wins.
    assert_eq!(backoff_for(&limited(1), secs(4)), Some(secs(4)));
    assert_eq!(backoff_for(&limited(7), secs(1)), Some(secs(7)));
    assert_eq!(backoff_for(&limited(60), secs(1)), Some(secs(60)));
    assert_eq!(backoff_for(&limited(61), secs(1)), None);
    // Jitter can push the delay past the cap; it is clamped.
    let overloaded = TransportError::Api {
        status: 529,
        error_type: "overloaded_error".into(),
        message: String::new(),
        request_id: None,
        retry_after: None,
    };
    assert_eq!(backoff_for(&overloaded, secs(90)), Some(MAX_BACKOFF));
    assert!(retryable(&overloaded));
    assert!(!retryable(&TransportError::Network {
        message: String::new(),
        sent: true
    }));
}

#[tokio::test]
async fn latch_rechecked_before_a_retry_releases_unbilled_reservation() {
    let (_d, path) = ledger();
    let g = roomy(&path);
    let probe = Probe::new(&g, true);
    // Overloaded (an API answer: not billed, retryable). The run latches meanwhile.
    probe.push(Err(TransportError::Api {
        status: 529,
        error_type: "overloaded_error".into(),
        message: String::new(),
        request_id: None,
        retry_after: None,
    }));
    probe.push(Ok(raw(&ok_body(HAIKU))));
    let (sleep, _) = recorded_sleep();
    let client = LlmClient::guarded(RoleConfigs::defaults(), probe.clone(), g).with_sleep(sleep);
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(stopped(&err).contains("probe"));
    assert_eq!(probe.calls(), 1, "the retry was not sent");
    assert_eq!(kinds(&path), ["reserve", "release"]);
}

/// The settlement table of a failed paid call (D18, D34): a stop before an attempt, an
/// `Api` error and `Network { sent: false }` release at 0; `sent: true`, `Decode` and `Io`
/// stay open at their estimate, writing nothing and running no guard work (the probe arms
/// `panic_after_guard_work`, so any guard work after the send would panic and latch). The
/// error returned is the transport's own. A failed release: `failed_release_latches`.
#[tokio::test]
async fn failed_call_settlement_table() {
    let net = |sent| TransportError::Network {
        message: "net".into(),
        sent,
    };
    let cases = [
        (
            TransportError::Api {
                status: 400,
                error_type: "invalid_request_error".into(),
                message: String::new(),
                request_id: None,
                retry_after: None,
            },
            true,
        ),
        (net(false), true),
        (net(true), false),
        (
            TransportError::Decode {
                message: "eof".into(),
                body: String::new(),
            },
            false,
        ),
        (TransportError::Io("disk".into()), false),
    ];
    for (failure, released) in cases {
        let (_d, path) = ledger();
        let g = roomy(&path);
        let probe = Probe::new(&g, false);
        probe.push(Err(failure.clone()));
        let client =
            LlmClient::guarded(RoleConfigs::defaults(), probe.clone(), g).with_max_retries(0);
        if !released {
            probe.arm(&client.panic_after_guard_work);
        }
        let err = client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, LlmError::Transport(e) if *e == failure),
            "{failure:?}: {err:?}"
        );
        let expected: &[&str] = if released {
            &["reserve", "release"]
        } else {
            &["reserve"]
        };
        assert_eq!(kinds(&path), expected, "{failure:?}");
        assert!(client.latch.get().is_none(), "{failure:?}: latched");
        assert_eq!(probe.calls(), 1);
    }
    // Stopped: the run latches between a retryable unbilled attempt and its retry.
    let (_d, path) = ledger();
    let g = roomy(&path);
    let probe = Probe::new(&g, true);
    probe.push(Err(overloaded()));
    let (sleep, _) = recorded_sleep();
    let client = LlmClient::guarded(RoleConfigs::defaults(), probe.clone(), g).with_sleep(sleep);
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(stopped(&err).contains("probe"), "{err:?}");
    assert_eq!(probe.calls(), 1);
    assert_eq!(kinds(&path), ["reserve", "release"]);
}

/// Round 1: a reply whose `cache_creation` holds an unknown member `serde_json` cannot
/// buffer (`1e400`) still decodes and settles at its actual cost.
#[tokio::test]
async fn odd_cache_creation_member_still_settles() {
    let (_d, path) = ledger();
    let g = roomy(&path);
    let probe = Probe::new(&g, false);
    let cc = r#""cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0,"x":1e400}"#;
    let mut body = ok_body(HAIKU).to_string();
    body = body.replace(
        r#""input_tokens":120"#,
        &format!(r#""input_tokens":120,{cc}"#),
    );
    assert!(body.contains("1e400"), "{body}");
    probe.push(Ok(RawReply { body }));
    let client = LlmClient::guarded(RoleConfigs::defaults(), probe.clone(), g);
    let resp = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap();
    assert_eq!(kinds(&path), ["reserve", "settle"]);
    assert_eq!(
        lines(&path)[1]["cost_micro_usd"],
        json!(cost(&ok_body(HAIKU)).total().0)
    );
    assert_eq!(resp.text(), "4");
}

#[tokio::test]
async fn sent_attempt_keeps_reservation_open_when_latched() {
    let (_d, path) = ledger();
    let g = roomy(&path);
    let probe = Probe::new(&g, true);
    // Sent, then timed out (may be billed). Not retried today; the reservation stays open.
    probe.push(Err(TransportError::Network {
        message: "timed out".into(),
        sent: true,
    }));
    let (sleep, sleeps) = recorded_sleep();
    let client = LlmClient::guarded(RoleConfigs::defaults(), probe.clone(), g).with_sleep(sleep);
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
    assert!(sleeps.lock().unwrap().is_empty());
    assert_eq!(kinds(&path), ["reserve"], "never released");
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    stopped(&err);
    assert_eq!(probe.calls(), 1);
    assert_eq!(kinds(&path), ["reserve"]);
}

#[tokio::test]
async fn concurrent_calls_never_send_after_the_latch() {
    let (_d, path) = ledger();
    let g = roomy(&path);
    let probe = Probe::new(&g, false);
    probe.push(Ok(raw(&ok_body("claude-mystery-1"))));
    for _ in 0..7 {
        probe.push(Ok(raw(&ok_body(HAIKU))));
    }
    let client = Arc::new(LlmClient::guarded(
        RoleConfigs::defaults(),
        probe.clone(),
        g,
    ));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let c = Arc::clone(&client);
        set.spawn(async move { c.complete(Role::Target, req(Role::Target)).await });
    }
    let mut outcomes = Vec::new();
    while let Some(r) = set.join_next().await {
        outcomes.push(r.unwrap());
    }
    assert!(
        outcomes
            .iter()
            .any(|o| matches!(o, Err(LlmError::Budget(BudgetError::Flagged { .. })))),
        "{outcomes:?}"
    );
    assert_eq!(probe.sent_while_latched.load(Ordering::SeqCst), 0);

    // Every reservation was closed exactly once: settled (sent) or released (stopped).
    let l = lines(&path);
    let ids = |kind: &[&str]| -> Vec<String> {
        l.iter()
            .filter(|x| kind.contains(&x["kind"].as_str().unwrap()))
            .map(|x| x["reservation_id"].as_str().unwrap().to_owned())
            .collect()
    };
    let reserved: BTreeSet<_> = ids(&["reserve"]).into_iter().collect();
    let closed = ids(&["settle", "release"]);
    assert_eq!(closed.len(), reserved.len());
    assert_eq!(closed.into_iter().collect::<BTreeSet<_>>(), reserved);
    assert_eq!(ids(&["settle"]).len(), probe.calls());

    let calls = probe.calls();
    stopped(
        &client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err(),
    );
    assert_eq!(probe.calls(), calls);
}

#[tokio::test]
async fn latch_is_process_wide_per_run() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    fake.push_raw(ok_body("claude-mystery-1").to_string());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    assert!(
        client
            .complete(Role::Target, req(Role::Target))
            .await
            .is_err()
    );
    drop(client);
    // A rebuilt client for the same run is still stopped.
    let rebuilt = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    let err = rebuilt
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(stopped(&err).contains("flagged"));
    assert_eq!(fake.calls(), 1);
    // Another run is not.
    fake.push_raw(ok_body(HAIKU).to_string());
    let other = guard(&path, "another-run", 100_000_000, 100_000_000);
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), other);
    client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap();
}

/// After `break_it`, the next call fails with a guard error that latches; the one after
/// is stopped without touching the ledger or the transport.
async fn assert_latches(
    path: &Path,
    client: &LlmClient,
    fake: &FakeTransport,
    break_it: impl FnOnce(),
    expect: fn(&BudgetError) -> bool,
) {
    break_it();
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(matches!(&err, LlmError::Budget(e) if expect(e)), "{err:?}");
    let calls = fake.calls();
    let before = std::fs::read(path).unwrap();
    stopped(
        &client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err(),
    );
    assert_eq!(fake.calls(), calls);
    assert_eq!(std::fs::read(path).unwrap(), before, "nothing written");
}

/// A paid fake client whose first call succeeded (so the ledger exists).
async fn warmed(path: &Path, fake: &Arc<FakeTransport>) -> LlmClient {
    let lock = Duration::from_millis(200);
    let g = guard_with_lock(path, "run", 100_000_000, 100_000_000, lock);
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), g);
    fake.push_raw(ok_body(HAIKU).to_string());
    client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap();
    client
}

#[tokio::test]
async fn guard_errors_latch_end_to_end() {
    use std::io::Write as _;

    // EstimateExceeded (settle).
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let client = warmed(&path, &fake).await;
    let huge = response(
        HAIKU,
        "end_turn",
        &json!({"input_tokens": 1, "output_tokens": 50_000_000}),
    );
    let push = || {
        fake.push_raw(huge.to_string());
    };
    assert_latches(&path, &client, &fake, push, |e| {
        matches!(e, BudgetError::EstimateExceeded { .. })
    })
    .await;

    // Ledger (corrupt line, at reserve).
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let client = warmed(&path, &fake).await;
    let corrupt = || {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(b"not json\n").unwrap();
    };
    assert_latches(&path, &client, &fake, corrupt, |e| {
        matches!(e, BudgetError::Ledger { .. })
    })
    .await;

    // LockTimeout (another holder, at reserve).
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let client = warmed(&path, &fake).await;
    let holder = std::fs::File::open(&path).unwrap();
    let hold = || holder.lock().unwrap();
    assert_latches(&path, &client, &fake, hold, |e| {
        matches!(e, BudgetError::LockTimeout { .. })
    })
    .await;
    drop(holder);

    // UnsafeLedger (world-writable, at reserve).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let (_d, path) = ledger();
        let fake = Arc::new(FakeTransport::paid_for_test());
        let client = warmed(&path, &fake).await;
        let loosen = || {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        };
        assert_latches(&path, &client, &fake, loosen, |e| {
            matches!(e, BudgetError::UnsafeLedger { .. })
        })
        .await;
    }
}

#[tokio::test]
async fn failed_guard_task_latches() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    fake.push_raw(ok_body(HAIKU).to_string());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    client.fail_next_blocking();
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(stopped(&err).contains("budget task failed"));
    assert!(Error::source(&err).is_some(), "keeps the reason");
    stopped(
        &client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err(),
    );
    assert_eq!(fake.calls(), 0);
    assert_eq!(kinds(&path), [""; 0]);
}

#[test]
fn complete_without_a_runtime_is_a_setup_error() {
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(ok_body(HAIKU).to_string());
    let client = LlmClient::fake(RoleConfigs::defaults(), fake.clone());
    let panics = panics_on_this_thread();
    let err = pollster::block_on(client.complete(Role::Target, req(Role::Target))).unwrap_err();
    assert!(
        matches!(err, LlmError::Setup(SetupError::NoRuntime)),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 0);
    assert_eq!(
        panics_on_this_thread(),
        panics,
        "no panic (hook) without a runtime"
    );
}

thread_local! {
    static PANICS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Panics seen by the panic hook on the current thread (a counting hook that chains to the
/// previous one is installed once per process).
fn panics_on_this_thread() -> usize {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            PANICS.with(|p| p.set(p.get() + 1));
            prev(info);
        }));
    });
    PANICS.with(std::cell::Cell::get)
}

#[tokio::test]
async fn other_5xx_api_errors_not_retried() {
    for status in [502u16, 503, 504] {
        let (_d, path) = ledger();
        let g = roomy(&path);
        let probe = Probe::new(&g, false);
        probe.push(Err(TransportError::Api {
            status,
            error_type: "api_error".into(),
            message: String::new(),
            request_id: None,
            retry_after: None,
        }));
        probe.push(Ok(raw(&ok_body(HAIKU))));
        let (sleep, sleeps) = recorded_sleep();
        let client =
            LlmClient::guarded(RoleConfigs::defaults(), probe.clone(), g).with_sleep(sleep);
        let err = client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err();
        assert_eq!(err.status(), Some(status));
        assert_eq!(probe.calls(), 1, "{status}");
        assert!(sleeps.lock().unwrap().is_empty());
    }
}

#[test]
fn every_retryable_outcome_is_unbilled() {
    // `complete` releases after a stop or a final unbilled error only because nothing
    // billed is ever retried. Pin that.
    let api = |status, retry_after| TransportError::Api {
        status,
        error_type: String::new(),
        message: String::new(),
        request_id: None,
        retry_after,
    };
    let net = |sent| TransportError::Network {
        message: String::new(),
        sent,
    };
    let decode = TransportError::Decode {
        message: String::new(),
        body: String::new(),
    };
    let all = [
        api(429, Some(Duration::from_secs(1))),
        api(429, None),
        api(500, None),
        api(529, None),
        api(400, None),
        net(false),
        net(true),
        decode,
        TransportError::Io(String::new()),
        TransportError::ReplayMiss { key: String::new() },
    ];
    for e in &all {
        if retryable(e) {
            assert!(
                matches!(
                    e,
                    TransportError::Api { .. } | TransportError::Network { sent: false, .. }
                ),
                "{e:?} is retried but may be billed"
            );
        }
    }
    assert!(!retryable(&net(true)));
}

/// Paid transport that grabs the ledger lock while "sending", then answers 400, so the
/// release that follows times out on the lock.
#[derive(Debug)]
struct LocksLedger {
    path: PathBuf,
    held: Mutex<Option<std::fs::File>>,
    calls: AtomicUsize,
}

impl sealed::Sealed for LocksLedger {}

impl Transport for LocksLedger {
    fn is_paid(&self) -> bool {
        true
    }

    fn send<'a>(&'a self, _req: &'a MessagesRequest) -> SendFuture<'a> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let f = std::fs::File::open(&self.path).unwrap();
            f.lock().unwrap();
            *self.held.lock().unwrap() = Some(f);
            Err(TransportError::Api {
                status: 400,
                error_type: "invalid_request_error".into(),
                message: String::new(),
                request_id: None,
                retry_after: None,
            })
        })
    }
}

#[tokio::test]
async fn failed_release_latches() {
    let (_d, path) = ledger();
    let lock = Duration::from_millis(200);
    let g = guard_with_lock(&path, "run", 100_000_000, 100_000_000, lock);
    let t = Arc::new(LocksLedger {
        path: path.clone(),
        held: Mutex::new(None),
        calls: AtomicUsize::new(0),
    });
    let client = LlmClient::guarded(RoleConfigs::defaults(), t.clone(), g);
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(
        matches!(err, LlmError::Budget(BudgetError::LockTimeout { .. })),
        "{err:?}"
    );
    t.held.lock().unwrap().take();
    stopped(
        &client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err(),
    );
    assert_eq!(t.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        kinds(&path),
        ["reserve"],
        "release never written; held open"
    );
}

/// reviewer-tests M1: `finish` returns every record error, not just the first.
#[tokio::test]
async fn finish_returns_every_record_error() {
    let mut body = ok_body(HAIKU);
    body["content"][0]["text"] = json!(format!("your key is {SENTINEL}"));
    let tpl = ResponseTemplate::new(200)
        .set_body_json(&body)
        .set_delay(Duration::from_millis(300));
    let server = server_answering(tpl).await;
    let (_d, path) = ledger();
    let fixtures = crate::test_util::private_tempdir();
    let t = http(&server.uri(), Duration::from_secs(10));
    let dir = Some(fixtures.path().to_owned());
    let client = LlmClient::live(RoleConfigs::defaults(), t, roomy(&path), dir).unwrap();
    let (a, b) = tokio::join!(
        client.complete(Role::Target, req(Role::Target)),
        client.complete(Role::Target, req(Role::Target)),
    );
    a.unwrap();
    b.unwrap();
    assert_eq!(received(&server).await.len(), 2);
    let err = client.finish().await.unwrap_err();
    let LlmError::Record { errors, .. } = &err else {
        panic!("expected Record, got {err:?}");
    };
    assert_eq!(errors.len(), 2, "{errors:?}");
}

#[tokio::test]
async fn finish_with_record_errors_latches_the_run() {
    let mut body = ok_body(HAIKU);
    body["content"][0]["text"] = json!(format!("your key is {SENTINEL}"));
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (_d, path) = ledger();
    let fixtures = crate::test_util::private_tempdir();
    let t = http(&server.uri(), Duration::from_secs(10));
    let dir = Some(fixtures.path().to_owned());
    let client = LlmClient::live(RoleConfigs::defaults(), t, roomy(&path), dir).unwrap();
    // The last call of the run fails to record; no later call sees it.
    client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap();
    let err = client.finish().await.unwrap_err();
    assert!(matches!(err, LlmError::Record { .. }), "{err:?}");
    // A client rebuilt for the same run stays stopped.
    let t = http(&server.uri(), Duration::from_secs(10));
    let rebuilt = LlmClient::live(RoleConfigs::defaults(), t, roomy(&path), None).unwrap();
    let err = rebuilt
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(stopped(&err).contains("secret detected"));
    assert_eq!(received(&server).await.len(), 1);
}

/// `req(Target)` plus an assistant turn (message index 1) carrying `blocks`.
fn echoing(blocks: Vec<InputBlock>) -> MessagesRequest {
    let mut r = req(Role::Target);
    r.messages.push(Message {
        role: MessageRole::Assistant,
        content: blocks,
    });
    r.messages.push(Message::user("next"));
    r
}

fn unknown(v: Value) -> InputBlock {
    InputBlock::Raw(ContentBlock::Unknown(v))
}

#[tokio::test]
async fn paid_unknown_block_type_refused_before_reserve() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    let cases = [
        (
            json!({"type": "image", "source": {"data": "AAAA"}}),
            Some("image"),
        ),
        (
            json!({"type": "tool_result", "content": "x"}),
            Some("tool_result"),
        ),
        (json!({"no_type": true}), None),
        (json!({"type": 7}), None),
        (json!("thinking"), None),
    ];
    let prices = PriceTable::bundled().unwrap();
    for (block, expected) in &cases {
        let text = unknown(json!({"type": "text", "text": "ok"}));
        let r = echoing(vec![text, unknown(block.clone())]);
        assert!(prices.max_cost(&r).is_ok(), "max_cost stays total (D43 e)");
        let err = client.complete(Role::Target, r).await.unwrap_err();
        let LlmError::Budget(BudgetError::Unboundable {
            message,
            block_type,
        }) = &err
        else {
            panic!("{block}: {err:?}");
        };
        assert_eq!(*message, 1, "{block}");
        let shown = expected.map(|t| format!("{t:?}"));
        assert_eq!(*block_type, shown, "{block}: stored escaped and quoted");
        let text = err.to_string();
        assert!(text.contains("message 1"), "{text}");
        assert!(
            text.contains(expected.unwrap_or("no string `type`")),
            "{text}"
        );
    }
    assert_eq!(fake.calls(), 0, "nothing sent");
    assert_eq!(kinds(&path), [""; 0], "nothing reserved");
    let report = client.budget_report().await.unwrap().unwrap();
    assert_eq!(report.role(Role::Target).refusals, 5, "counted as refusals");

    // Not latched; and every boundable wire type passes, also as raw JSON.
    fake.push_raw(ok_body(HAIKU).to_string());
    let boundable = echoing(vec![
        unknown(json!({"type": "text", "text": "a"})),
        unknown(json!({"type": "thinking", "thinking": "", "signature": "s"})),
        unknown(json!({"type": "redacted_thinking", "data": "d"})),
        unknown(json!({"type": "fallback", "from": {"model": OPUS},
            "to": {"model": "claude-opus-5"}, "trigger": {"type": "refusal"}})),
    ]);
    client.complete(Role::Target, boundable).await.unwrap();
    assert_eq!(fake.calls(), 1);

    // Free clients still send it.
    let free = Arc::new(FakeTransport::new());
    free.push_raw(ok_body(HAIKU).to_string());
    let image = echoing(vec![unknown(cases[0].0.clone())]);
    LlmClient::fake(RoleConfigs::defaults(), free.clone())
        .complete(Role::Target, image)
        .await
        .unwrap();
    assert_eq!(free.calls(), 1);
}

#[test]
fn live_setup_refuses_role_max_tokens_above_allowance() {
    let base = [
        ("ARC_LIVE", "1"),
        ("ANTHROPIC_API_KEY", SENTINEL),
        ("ARC_BUDGET_USD", "1"),
    ];
    let with = |v: &'static str| {
        let mut vars = base.to_vec();
        vars.push(("ARC_MAX_TOKENS_TARGET", v));
        LlmClient::live_from_env(env(&vars))
    };
    let err = with("16001").unwrap_err();
    let LlmError::Setup(SetupError::MaxTokensAboveAllowance {
        role,
        max_tokens,
        allowance,
    }) = &err
    else {
        panic!("{err:?}");
    };
    assert_eq!(
        (*role, *max_tokens, *allowance),
        (Role::Target, 16_001, 16_000)
    );
    let text = err.to_string();
    for part in ["T", "16001", "16000", "max_tokens", "config/prices.toml"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!format!("{err:?}").contains(SENTINEL));
    // At the allowance it builds.
    assert!(with("16000").unwrap().is_paid());

    // The crate-private paid constructor checks too.
    let (_d, path) = ledger();
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Builder).max_tokens = NonZeroU32::new(32_000).unwrap();
    let t = http("http://127.0.0.1:9", Duration::from_secs(1));
    let err = LlmClient::live(roles, t, roomy(&path), None).unwrap_err();
    assert!(
        matches!(
            err,
            LlmError::Setup(SetupError::MaxTokensAboveAllowance {
                role: Role::Builder,
                max_tokens: 32_000,
                allowance: 16_000
            })
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn paid_request_max_tokens_above_allowance_refused() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    let sized = |n: u32| {
        let mut r = req(Role::Target);
        r.max_tokens = NonZeroU32::new(n).unwrap();
        r
    };
    // Text only: any opaque block this reply produced could be echoed by a smaller role.
    assert!(
        PriceTable::bundled()
            .unwrap()
            .max_cost(&sized(16_001))
            .is_ok()
    );
    let err = client
        .complete(Role::Target, sized(16_001))
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            LlmError::Budget(BudgetError::MaxTokensAboveAllowance {
                max_tokens: 16_001,
                allowance: 16_000
            })
        ),
        "{err:?}"
    );
    let text = err.to_string();
    assert!(text.contains("config/prices.toml"), "{text}");
    assert_eq!(fake.calls(), 0);
    assert_eq!(kinds(&path), [""; 0]);
    let report = client.budget_report().await.unwrap().unwrap();
    assert_eq!(report.role(Role::Target).refusals, 1);
    // Not latched: a request at the allowance goes through.
    fake.push_raw(ok_body(HAIKU).to_string());
    client.complete(Role::Target, sized(16_000)).await.unwrap();
    // Free clients still send it.
    let free = Arc::new(FakeTransport::new());
    free.push_raw(ok_body(HAIKU).to_string());
    LlmClient::fake(RoleConfigs::defaults(), free.clone())
        .complete(Role::Target, sized(16_001))
        .await
        .unwrap();
    assert_eq!(free.calls(), 1);
}

/// A paid transport that answers with a reply from an unpriced model and, while doing so,
/// takes the ledger lock, so the settlement that follows waits until the test releases it.
#[derive(Debug)]
struct HoldsSettlement {
    path: PathBuf,
    held: Mutex<Option<std::fs::File>>,
    calls: AtomicUsize,
    model: &'static str,
}

impl HoldsSettlement {
    fn new(path: &Path, model: &'static str) -> Arc<Self> {
        Arc::new(Self {
            path: path.to_owned(),
            held: Mutex::new(None),
            calls: AtomicUsize::new(0),
            model,
        })
    }

    /// Resolves once the transport holds the ledger lock, plus a little: a caller's
    /// deadline that expires while the settlement waits on that lock.
    async fn deadline(&self) {
        while self.held.lock().unwrap().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Wait (bounded) until the run of `client` is latched, without awaiting any call.
async fn wait_for_latch(client: &LlmClient, path: &Path) -> StopReason {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(reason) = client.latch.get() {
            return reason;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the guard work never latched; ledger: {:?}",
            kinds(path)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

impl sealed::Sealed for HoldsSettlement {}

impl Transport for HoldsSettlement {
    fn is_paid(&self) -> bool {
        true
    }

    fn send<'a>(&'a self, _req: &'a MessagesRequest) -> SendFuture<'a> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let f = std::fs::File::open(&self.path).unwrap();
            f.lock().unwrap();
            *self.held.lock().unwrap() = Some(f);
            Ok(raw(&ok_body(self.model)))
        })
    }
}

#[tokio::test]
async fn timeout_during_settlement_still_latches() {
    let (_d, path) = ledger();
    let lock = Duration::from_secs(20);
    let g = guard_with_lock(&path, "run", 100_000_000, 100_000_000, lock);
    let t = HoldsSettlement::new(&path, "claude-mystery-1");
    let client = LlmClient::guarded(RoleConfigs::defaults(), t.clone(), g.clone());
    // The caller gives up while the settlement waits on the held lock (arc-host's adapter
    // timeout); its future is dropped. The deadline starts once the transport holds the
    // lock, so a slow reserve cannot make the test give up before sending.
    let call = client.complete(Role::Target, req(Role::Target));
    tokio::select! {
        out = call => panic!("complete returned during settlement: {out:?}"),
        () = t.deadline() => {}
    }
    assert_eq!(t.calls.load(Ordering::SeqCst), 1);
    assert_eq!(kinds(&path), ["reserve"], "settlement still waiting");
    // Release it: the detached settlement records a flagged cost. Wait for the guard work
    // itself (never the dropped future).
    t.held.lock().unwrap().take();
    wait_for_latch(&client, &path).await;
    assert_eq!(kinds(&path), ["reserve", "settle"]);
    // Every client of the run is stopped, with zero transport attempts.
    let other = LlmClient::guarded(RoleConfigs::defaults(), t.clone(), g);
    for c in [&client, &other] {
        let err = c
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err();
        assert!(stopped(&err).contains("flagged"), "{err:?}");
    }
    assert_eq!(t.calls.load(Ordering::SeqCst), 1);
    assert_eq!(kinds(&path), ["reserve", "settle"]);
}

#[tokio::test]
async fn record_failure_stops_other_client_after_drop() {
    // The reply echoes the key, so the recorder must refuse to write it.
    let mut body = ok_body(HAIKU);
    body["content"][0]["text"] = json!(format!("your key is {SENTINEL}"));
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (_d, path) = ledger();
    let fixtures = crate::test_util::private_tempdir();
    let dir = Some(fixtures.path().to_owned());
    let t = http(&server.uri(), Duration::from_secs(10));
    let recording = LlmClient::live(RoleConfigs::defaults(), t, roomy(&path), dir).unwrap();
    let t = http(&server.uri(), Duration::from_secs(10));
    let other = LlmClient::live(RoleConfigs::defaults(), t, roomy(&path), None).unwrap();
    // The paid reply is still settled and returned.
    let resp = recording
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap();
    assert!(resp.text().contains("your key is"));
    assert_eq!(kinds(&path), ["reserve", "settle"]);
    drop(recording);
    let err = other
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(stopped(&err).contains("secret detected"), "{err:?}");
    assert_eq!(received(&server).await.len(), 1);
    assert_eq!(kinds(&path), ["reserve", "settle"]);
}

fn overloaded() -> TransportError {
    TransportError::Api {
        status: 529,
        error_type: "overloaded_error".into(),
        message: String::new(),
        request_id: None,
        retry_after: None,
    }
}

#[test]
fn timerless_runtime_is_setup_error() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let no_timer = |err: LlmError| matches!(err, LlmError::Setup(SetupError::NoRuntime));

    // Free, public constructor, retryable reply: refused before sending.
    let fake = Arc::new(FakeTransport::new());
    fake.push_error(overloaded());
    fake.push_raw(ok_body(HAIKU).to_string());
    let client = LlmClient::fake(RoleConfigs::defaults(), fake.clone());
    let err = rt
        .block_on(client.complete(Role::Target, req(Role::Target)))
        .unwrap_err();
    assert!(no_timer(err));
    assert_eq!(fake.calls(), 0);

    // Paid: refused before reserving.
    let (_d, path) = ledger();
    let paid = Arc::new(FakeTransport::paid_for_test());
    paid.push_error(overloaded());
    let client = LlmClient::guarded(RoleConfigs::defaults(), paid.clone(), roomy(&path));
    let err = rt
        .block_on(client.complete(Role::Target, req(Role::Target)))
        .unwrap_err();
    assert!(no_timer(err));
    assert_eq!(paid.calls(), 0);
    assert_eq!(kinds(&path), [""; 0]);

    // An injected (test) sleep needs no timer.
    let (sleep, log) = recorded_sleep();
    let client = LlmClient::fake(RoleConfigs::defaults(), fake.clone()).with_sleep(sleep);
    rt.block_on(client.complete(Role::Target, req(Role::Target)))
        .unwrap();
    assert_eq!(fake.calls(), 2);
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn is_retryable_matches_retry_decision() {
    let api = |status: u16, after: Option<u64>| TransportError::Api {
        status,
        error_type: "x".into(),
        message: String::new(),
        request_id: None,
        retry_after: after.map(Duration::from_secs),
    };
    let net = |sent: bool| TransportError::Network {
        message: String::new(),
        sent,
    };
    let cases = [
        (api(429, None), false),
        (api(429, Some(60)), true),
        (api(429, Some(61)), false),
        (api(500, None), true),
        (api(529, None), true),
        (api(400, None), false),
        (api(500, Some(61)), false),
        (api(529, Some(61)), false),
        (api(529, Some(60)), true),
        (net(false), true),
        (net(true), false),
    ];
    for (err, expected) in cases {
        let helper = LlmError::Transport(err.clone()).is_retryable();
        assert_eq!(helper, expected, "is_retryable {err:?}");
        // The retry loop agrees.
        let fake = Arc::new(FakeTransport::new());
        fake.push_error(err.clone());
        fake.push_raw(ok_body(HAIKU).to_string());
        let (sleep, _) = recorded_sleep();
        let client = LlmClient::fake(RoleConfigs::defaults(), fake.clone())
            .with_sleep(sleep)
            .with_max_retries(1);
        let retried = client
            .complete(Role::Target, req(Role::Target))
            .await
            .is_ok();
        assert_eq!(retried, expected, "retry loop {err:?}");
        assert_eq!(fake.calls(), if expected { 2 } else { 1 }, "{err:?}");
    }
}

#[tokio::test]
async fn guard_task_panic_after_drop_still_latches() {
    let (_d, path) = ledger();
    let lock = Duration::from_secs(20);
    let g = guard_with_lock(&path, "run", 100_000_000, 100_000_000, lock);
    // A priced reply: the settlement itself is fine; only the task panics.
    let t = HoldsSettlement::new(&path, HAIKU);
    let client = LlmClient::guarded(RoleConfigs::defaults(), t.clone(), g.clone());
    let call = client.complete(Role::Target, req(Role::Target));
    tokio::select! {
        out = call => panic!("complete returned during settlement: {out:?}"),
        () = t.deadline() => {}
    }
    // The future is gone; the pending settlement's task now panics after recording.
    client.panic_after_guard_work.store(true, Ordering::SeqCst);
    t.held.lock().unwrap().take();
    let reason = wait_for_latch(&client, &path).await;
    assert!(reason.to_string().contains("panicked"), "{reason}");
    assert_eq!(kinds(&path), ["reserve", "settle"]);
    let other = LlmClient::guarded(RoleConfigs::defaults(), t.clone(), g);
    stopped(
        &other
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err(),
    );
    assert_eq!(t.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unboundable_names_the_message_index_not_the_block_index() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    // Bad block first in message 2: message index 2, block index 0.
    let mut r = echoing(vec![unknown(json!({"type": "text", "text": "a"}))]);
    r.messages[2]
        .content
        .insert(0, unknown(json!({"type": "image"})));
    let err = client.complete(Role::Target, r).await.unwrap_err();
    assert!(
        matches!(
            &err,
            LlmError::Budget(BudgetError::Unboundable { message: 2, .. })
        ),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn unboundable_block_type_is_escaped_and_bounded() {
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    // Both the message and the public field (printed with `{}`) must be log-safe.
    let refuse = async |t: &str| {
        let r = echoing(vec![unknown(json!({ "type": t }))]);
        let err = client.complete(Role::Target, r).await.unwrap_err();
        let LlmError::Budget(BudgetError::Unboundable {
            block_type: Some(field),
            ..
        }) = &err
        else {
            panic!("{err:?}");
        };
        let field = field.clone();
        (err.to_string(), field)
    };
    // A namespaced type is shown as it is, quoted.
    let (text, field) = refuse("vendor/image").await;
    assert!(text.contains(r#"type "vendor/image""#), "{text}");
    assert_eq!(field, r#""vendor/image""#);
    // Control characters are escaped: no raw escape sequence or line break reaches a log.
    let (text, field) = refuse("x\u{1b}[2J\nFAKE LOG LINE").await;
    for shown in [&text, &field] {
        assert!(
            !shown.contains('\u{1b}') && !shown.contains('\n'),
            "{shown:?}"
        );
        assert!(shown.contains(r"\u{1b}[2J\nFAKE LOG LINE"), "{shown}");
    }
    // Long types are cut to a bounded prefix.
    let long = "t".repeat(10_000);
    let (text, field) = refuse(&long).await;
    assert!(text.len() < 400, "{} bytes", text.len());
    assert!(text.contains(&"t".repeat(64)), "{text}");
    assert_eq!(field, format!("{:?}", "t".repeat(64)));
    assert_eq!(fake.calls(), 0);
}

/// `SENTINEL` with every `-` as a JSON `u002d` escape (a backslash built at runtime).
fn escaped_sentinel() -> String {
    SENTINEL.replace('-', &format!("{}u002d", char::from(0x5c_u8)))
}

/// Neither the key nor the tail of its escaped form shows in `text`.
fn assert_no_key(text: &str, what: &str) {
    assert!(!text.contains(SENTINEL), "{what}: {text}");
    assert!(!text.contains("u002dnot"), "{what}: {text}");
}

/// M2-triage M8 / D50 a: a judge that passes then fails the same request records both and
/// replays them in that order through `LlmClient`.
#[tokio::test]
async fn pass_then_fail_replays_in_order() {
    let mut pass = ok_body(HAIKU);
    pass["content"][0]["text"] = json!("PASS");
    let mut fail = ok_body(HAIKU);
    fail["content"][0]["text"] = json!("FAIL");
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&pass))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&fail))
        .mount(&server)
        .await;
    let (_d, ledger_path) = ledger();
    let fixtures = crate::test_util::private_tempdir();
    let t = http(&server.uri(), Duration::from_secs(10));
    let dir = Some(fixtures.path().to_owned());
    let client = LlmClient::live(RoleConfigs::defaults(), t, roomy(&ledger_path), dir).unwrap();
    for expected in ["PASS", "FAIL"] {
        let resp = client
            .complete(Role::Judge, req(Role::Judge))
            .await
            .unwrap();
        assert_eq!(resp.text(), expected);
    }
    client.finish().await.unwrap();

    let replay = LlmClient::replay(RoleConfigs::defaults(), fixtures.path());
    for expected in ["PASS", "FAIL"] {
        let resp = replay
            .complete(Role::Judge, req(Role::Judge))
            .await
            .unwrap();
        assert_eq!(resp.text(), expected);
    }
    let err = replay
        .complete(Role::Judge, req(Role::Judge))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, LlmError::Transport(TransportError::Io(m)) if m.contains("2 recorded")),
        "{err:?}"
    );
}

/// D50 d: an API error that echoes the key (plain or JSON-escaped in the body) never shows
/// it; nor does a refusal that echoes it.
#[tokio::test]
async fn api_error_redacts_escaped_key() {
    let enc = escaped_sentinel();
    let body = format!(
        r#"{{"type":"error","error":{{"type":"invalid_{enc}","message":"bad key {enc} / {SENTINEL}"}},"request_id":"req_{enc}"}}"#
    );
    let server =
        server_answering(ResponseTemplate::new(400).set_body_raw(body, "application/json")).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, LlmError::Transport(TransportError::Api { status: 400, message, .. }) if message.contains("bad key")),
        "{err:?}"
    );
    assert_no_key(&format!("{err} {err:?}"), "api error");
    assert_no_key(&std::fs::read_to_string(&path).unwrap(), "ledger");

    // A refusal whose category and explanation echo the key.
    let mut refusal = response(
        HAIKU,
        "refusal",
        &json!({"input_tokens": 5, "output_tokens": 1}),
    );
    refusal["stop_details"] =
        json!({"type": "refusal", "category": SENTINEL, "explanation": format!("k={SENTINEL}")});
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&refusal)).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Refused { .. }), "{err:?}");
    assert_no_key(&format!("{err} {err:?}"), "refusal");
}

/// D50 d: a 2xx body that fails to decode keeps neither the key in the decode error's
/// message (serde echoes the bad value) nor in the kept body, plain or escaped.
#[tokio::test]
async fn undecodable_reply_redacts_key() {
    let enc = escaped_sentinel();
    // `content` as a string fails decoding (and serde quotes the string); usage still settles.
    let undecodable = |model: &str| {
        let mut body = ok_body(model);
        body["content"] = json!(format!("{SENTINEL} / {SENTINEL}"));
        body.to_string()
            .replacen(SENTINEL, &enc, 1)
            .replace("\"msg_test\"", &format!("\"{enc}\""))
    };
    let body = undecodable(OPUS);
    let server =
        server_answering(ResponseTemplate::new(200).set_body_raw(body, "application/json")).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let err = client
        .complete(Role::Source, req(Role::Source))
        .await
        .unwrap_err();
    let LlmError::Budget(BudgetError::Undecodable { settled, .. }) = &err else {
        panic!("{err:?}");
    };
    assert!(settled);
    assert_no_key(&format!("{err} {err:?}"), "undecodable");
    assert_eq!(kinds(&path), ["reserve", "settle"]);

    // The same body under an unknown model: settled, flagged, latched; the stop reason
    // carries no key either.
    let body = undecodable("unknown-model");
    let server =
        server_answering(ResponseTemplate::new(200).set_body_raw(body, "application/json")).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let err = client
        .complete(Role::Source, req(Role::Source))
        .await
        .unwrap_err();
    assert_no_key(&format!("{err} {err:?}"), "flagged undecodable");
    let err = client
        .complete(Role::Source, req(Role::Source))
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::RunStopped { .. }), "{err:?}");
    assert_no_key(&format!("{err} {err:?}"), "stop reason");
}

/// D50 d: a served model id or flag that contains the key never reaches the ledger; the
/// call is still settled at its priced cost and stops the run.
#[tokio::test]
async fn echoed_key_never_reaches_the_ledger() {
    let enc = escaped_sentinel();
    let echo = format!("m-{SENTINEL}");
    let usage = json!({"input_tokens": 120, "output_tokens": 30, "speed": SENTINEL});
    let iterations = json!({
        "input_tokens": 0, "output_tokens": 0,
        "iterations": [
            {"type": "message", "model": echo, "input_tokens": 100, "output_tokens": 10},
            {"type": "message", "model": HAIKU, "input_tokens": 100, "output_tokens": 10}
        ]
    });
    let cases = [
        (
            "model id",
            response(
                &echo,
                "end_turn",
                &json!({"input_tokens": 120, "output_tokens": 30}),
            ),
            false,
        ),
        (
            "model id, escaped",
            response(
                &echo,
                "end_turn",
                &json!({"input_tokens": 120, "output_tokens": 30}),
            ),
            true,
        ),
        ("flag", response(HAIKU, "end_turn", &usage), false),
        ("flag, escaped", response(HAIKU, "end_turn", &usage), true),
        (
            "iteration model",
            response(HAIKU, "end_turn", &iterations),
            false,
        ),
    ];
    for (name, body, escape) in cases {
        let mut text = body.to_string();
        if escape {
            text = text.replace(SENTINEL, &enc);
        }
        let server =
            server_answering(ResponseTemplate::new(200).set_body_raw(text, "application/json"))
                .await;
        let (_d, path) = ledger();
        let (client, _) = live(&server.uri(), roomy(&path));
        let err = client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err();
        assert!(
            matches!(err, LlmError::Budget(BudgetError::Flagged { .. })),
            "{name}: {err:?}"
        );
        assert_no_key(&format!("{err} {err:?}"), name);
        let ledger_text = std::fs::read_to_string(&path).unwrap();
        assert_no_key(&ledger_text, name);
        assert_eq!(kinds(&path), ["reserve", "settle"], "{name}");
        // Settled at the cost the served strings price to.
        assert_eq!(
            lines(&path)[1]["cost_micro_usd"],
            cost(&body).total().0,
            "{name}"
        );
        let err = client
            .complete(Role::Target, req(Role::Target))
            .await
            .unwrap_err();
        assert!(
            matches!(err, LlmError::RunStopped { .. }),
            "{name}: {err:?}"
        );
        assert_no_key(&format!("{err} {err:?}"), name);
    }
}

// ---- PR #95 round 1 ----

/// Codex 2: pricing lowercases flag values, so a mixed-case key in `speed` must still be
/// redacted from the ledger; the price stays the one the served flag gives.
#[tokio::test]
async fn mixed_case_key_in_a_flag_is_redacted_from_the_ledger() {
    assert_ne!(
        SENTINEL,
        SENTINEL.to_ascii_lowercase(),
        "needs a mixed-case key"
    );
    let usage = json!({"input_tokens": 120, "output_tokens": 30, "speed": SENTINEL});
    let body = response(HAIKU, "end_turn", &usage);
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    let LlmError::Budget(BudgetError::Flagged { nonstandard, .. }) = &err else {
        panic!("{err:?}");
    };
    assert_eq!(nonstandard, &["speed=<invalid>"]);
    let settle = &lines(&path)[1];
    assert_eq!(settle["nonstandard"], json!(["speed=<invalid>"]));
    assert_eq!(settle["cost_micro_usd"], cost(&body).total().0);
    let lower = SENTINEL.to_ascii_lowercase();
    let ledger_text = std::fs::read_to_string(&path).unwrap().to_ascii_lowercase();
    assert!(!ledger_text.contains(&lower), "{ledger_text}");
    let err = client
        .complete(Role::Target, req(Role::Target))
        .await
        .unwrap_err();
    let LlmError::RunStopped { reason } = &err else {
        panic!("{err:?}");
    };
    assert!(reason.to_string().contains("speed=<invalid>"), "{reason}");
    assert!(
        !format!("{err} {err:?}")
            .to_ascii_lowercase()
            .contains(&lower)
    );
}

/// Codex 4: a 429 with a short `retry-after`, then a 200, is one successful call live, and
/// replays as one successful call (the recorded `retry-after` is replayed too).
#[tokio::test]
async fn retry_after_replays_as_recorded() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "1")
                .set_body_json(api_error("rate_limit_error")),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(ok_body(HAIKU)))
        .mount(&server)
        .await;
    let (_d, ledger_path) = ledger();
    let fixtures = crate::test_util::private_tempdir();
    let t = http(&server.uri(), Duration::from_secs(10));
    let dir = Some(fixtures.path().to_owned());
    let (sleep, slept) = recorded_sleep();
    let client = LlmClient::live(RoleConfigs::defaults(), t, roomy(&ledger_path), dir)
        .unwrap()
        .with_sleep(sleep);
    let resp = client.complete(Role::Target, req(Role::Target)).await;
    assert_eq!(resp.unwrap().model, HAIKU);
    assert_eq!(slept.lock().unwrap().len(), 1);
    client.finish().await.unwrap();

    let replay = LlmClient::replay(RoleConfigs::defaults(), fixtures.path());
    let resp = replay.complete(Role::Target, req(Role::Target)).await;
    assert_eq!(
        resp.unwrap().model,
        HAIKU,
        "replayed as one successful call"
    );
}

/// tests M1: a 2xx body that is not JSON (the parse stops before an escaped key) keeps no
/// escaped key in the error.
#[tokio::test]
async fn non_json_undecodable_body_with_escaped_key_is_dropped() {
    let enc = escaped_sentinel();
    let body = format!(r#"{{"id": tru, "note": "{enc}"}}"#);
    let server =
        server_answering(ResponseTemplate::new(200).set_body_raw(body, "application/json")).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let err = client
        .complete(Role::Source, req(Role::Source))
        .await
        .unwrap_err();
    assert!(
        matches!(err, LlmError::Budget(BudgetError::Undecodable { .. })),
        "{err:?}"
    );
    assert_no_key(&format!("{err} {err:?}"), "non-JSON undecodable");
}

/// tests m4: a key-free undecodable body is kept for debugging.
#[tokio::test]
async fn key_free_undecodable_body_is_kept() {
    let body = r#"{"id": tru, "note": "harmless"}"#.to_owned();
    let server =
        server_answering(ResponseTemplate::new(200).set_body_raw(body.clone(), "application/json"))
            .await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let err = client
        .complete(Role::Source, req(Role::Source))
        .await
        .unwrap_err();
    let LlmError::Budget(BudgetError::Undecodable {
        source: TransportError::Decode { body: kept, .. },
        ..
    }) = &err
    else {
        panic!("{err:?}");
    };
    assert_eq!(kept, &body);
}

// ---- PR #95 round 2 ----

/// Kills deleting the replay client's no-op sleep or its `probe_timer: false`: a replay
/// client retries a recorded 429 + retry-after on a runtime without a timer, never sleeping.
#[test]
fn replay_honours_retry_after_without_a_timer() {
    use crate::replay::{Fixture, Recorded, request_key};
    let dir = crate::test_util::private_tempdir();
    let r = req(Role::Target);
    let fx = Fixture {
        v: 2,
        request: serde_json::to_value(&r).unwrap(),
        responses: vec![
            Recorded {
                status: 429,
                body: api_error("rate_limit_error").to_string(),
                retry_after: Some(30),
            },
            Recorded {
                status: 200,
                body: ok_body(HAIKU).to_string(),
                retry_after: None,
            },
        ],
    };
    let key = request_key(&r).unwrap();
    let text = serde_json::to_string(&fx).unwrap();
    std::fs::write(dir.path().join(format!("{key}.json")), text).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let replay = LlmClient::replay(RoleConfigs::defaults(), dir.path());
    let resp = rt.block_on(replay.complete(Role::Target, r)).unwrap();
    assert_eq!(resp.model, HAIKU);
}

/// Kills the ledger scrub guard to `true`: a key-free served model id keeps its case.
#[tokio::test]
async fn key_free_model_keeps_its_case_in_the_ledger() {
    let model = "Mixed-Case-Model";
    let body = response(
        model,
        "end_turn",
        &json!({"input_tokens": 10, "output_tokens": 5}),
    );
    let server = server_answering(ResponseTemplate::new(200).set_body_json(&body)).await;
    let (_d, path) = ledger();
    let (client, _) = live(&server.uri(), roomy(&path));
    let _ = client.complete(Role::Target, req(Role::Target)).await;
    assert_eq!(lines(&path)[1]["model"], json!(model));
}

// M5/03 (D61 c): structured requests and the supported-model set.

fn verdict_schema() -> crate::SchemaValue {
    use crate::SchemaValue;
    SchemaValue::object([
        ("pass", SchemaValue::boolean()),
        ("critiques", SchemaValue::array(SchemaValue::string())),
    ])
}

fn unsupported(err: &ConfigError) -> &str {
    match err {
        ConfigError::StructuredOutputUnsupported { model } => model,
        other => panic!("expected StructuredOutputUnsupported, got {other:?}"),
    }
}

#[tokio::test]
async fn structured_request_refused_for_unsupported_model_and_fallback() {
    let schema = crate::JsonSchema::new(verdict_schema()).unwrap();
    let msgs = || vec![Message::user("judge this")];

    // At build time: an unsupported primary model, then an unsupported fallback.
    let mut cfg = RoleConfig::default_for(Role::Judge);
    cfg.model = "claude-sonnet-5".into();
    let err = cfg.structured_request(vec![], msgs(), &schema).unwrap_err();
    assert_eq!(unsupported(&err), "claude-sonnet-5");
    assert!(err.to_string().contains("claude-sonnet-5"), "{err}");
    let mut cfg = RoleConfig::default_for(Role::Judge);
    cfg.fallbacks = vec![HAIKU.into(), "claude-opus-5".into()];
    let err = cfg.structured_request(vec![], msgs(), &schema).unwrap_err();
    assert_eq!(unsupported(&err), "claude-opus-5");

    // At send time, for a structured request changed after it was built: refused before
    // any reservation or transport call, on a paid client.
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    fake.push_raw(ok_body(OPUS).to_string());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    let good = RoleConfig::default_for(Role::Judge)
        .structured_request(vec![], msgs(), &schema)
        .unwrap();
    let mut bad_model = good.clone();
    bad_model.model = "claude-sonnet-5".into();
    let mut bad_fallback = good.clone();
    bad_fallback.fallbacks = Some(vec![FallbackEntry {
        model: "claude-opus-5".into(),
    }]);
    for (r, model) in [
        (bad_model, "claude-sonnet-5"),
        (bad_fallback, "claude-opus-5"),
    ] {
        let err = client.complete(Role::Judge, r).await.unwrap_err();
        let LlmError::Config(e) = &err else {
            panic!("{err:?}");
        };
        assert_eq!(unsupported(e), model);
    }
    assert_eq!(fake.calls(), 0, "nothing sent");
    assert_eq!(kinds(&path), [""; 0], "nothing reserved");
    // Not a run stop: the supported request still goes through.
    client.complete(Role::Judge, good).await.unwrap();
    assert_eq!(fake.calls(), 1);
    assert_eq!(kinds(&path), ["reserve", "settle"]);

    // Free clients refuse it too, before sending.
    let free = Arc::new(FakeTransport::new());
    let client = LlmClient::fake(RoleConfigs::defaults(), free.clone());
    let mut r = RoleConfig::default_for(Role::Target)
        .structured_request(vec![], msgs(), &schema)
        .unwrap();
    r.model = "claude-haiku-5".into();
    let err = client.complete(Role::Target, r).await.unwrap_err();
    assert!(matches!(err, LlmError::Config(_)), "{err:?}");
    assert_eq!(free.calls(), 0);
    // An unstructured request on that model is not this check's business.
    let mut plain = req(Role::Target);
    plain.model = "claude-haiku-5".into();
    free.push_raw(ok_body("claude-haiku-5").to_string());
    client.complete(Role::Target, plain).await.unwrap();
}

#[tokio::test]
async fn structured_requests_pass_on_opus_and_haiku_for_every_role() {
    let schema = crate::JsonSchema::new(verdict_schema()).unwrap();
    let (_d, path) = ledger();
    let fake = Arc::new(FakeTransport::paid_for_test());
    let client = LlmClient::guarded(RoleConfigs::defaults(), fake.clone(), roomy(&path));
    let mut sent = 0;
    for role in Role::ALL {
        for model in [OPUS, HAIKU] {
            // Haiku for every role is the `live-lite` shape.
            let mut cfg = RoleConfig::default_for(role);
            cfg.model = model.into();
            let r = cfg
                .structured_request(vec![], vec![Message::user("q")], &schema)
                .unwrap();
            assert!(r.format().is_some());
            fake.push_raw(ok_body(model).to_string());
            client.complete(role, r).await.unwrap();
            sent += 1;
        }
    }
    // Opus with a Haiku fallback is a supported chain.
    let mut cfg = RoleConfig::default_for(Role::Builder);
    cfg.fallbacks = vec![HAIKU.into()];
    let r = cfg
        .structured_request(vec![], vec![Message::user("q")], &schema)
        .unwrap();
    fake.push_raw(ok_body(OPUS).to_string());
    client.complete(Role::Builder, r).await.unwrap();
    assert_eq!(fake.calls(), sent + 1);
}

/// Review round 1 (PR #151): a model or fallback string that contains the live key does not
/// carry it into `StructuredOutputUnsupported` (D50 d), and nothing is sent.
#[tokio::test]
async fn structured_model_error_redacts_key() {
    let (_d, path) = ledger();
    let server = server_answering(ResponseTemplate::new(200).set_body_json(ok_body(OPUS))).await;
    let (client, _) = live(&server.uri(), roomy(&path));
    let schema = crate::JsonSchema::new(verdict_schema()).unwrap();
    let good = RoleConfig::default_for(Role::Judge)
        .structured_request(vec![], vec![Message::user("q")], &schema)
        .unwrap();
    let mut in_model = good.clone();
    in_model.model = format!("model-{SENTINEL}\"-x");
    let mut in_fallback = good;
    in_fallback.fallbacks = Some(vec![FallbackEntry {
        model: format!("fb-{SENTINEL}"),
    }]);
    for r in [in_model, in_fallback] {
        let err = client.complete(Role::Judge, r).await.unwrap_err();
        assert!(
            matches!(
                &err,
                LlmError::Config(ConfigError::StructuredOutputUnsupported { .. })
            ),
            "{err:?}"
        );
        assert_no_key(&err.to_string(), "Display");
        assert_no_key(&format!("{err:?}"), "Debug");
        assert!(err.to_string().contains(REDACTED), "{err}");
    }
    assert!(received(&server).await.is_empty(), "nothing sent");
    assert_eq!(kinds(&path), [""; 0], "nothing reserved");
}

/// M5/08c C1: the secret scan a cache manifest's provenance passes before it is written: the
/// forbidden markers in any case on every client, and a live client's own key (D50).
#[test]
fn may_contain_secret_scans_markers_and_the_live_key() {
    let fake = Arc::new(FakeTransport::new());
    let free = LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake));
    assert!(!free.may_contain_secret(r#"{"model":"claude-opus-5-5"}"#));
    assert!(free.may_contain_secret(r#"{"model":"SK-ANT-api03-x"}"#));
    assert!(free.may_contain_secret("x-API-key"));
    let key = ["live", "redacted", "marker"].join("-");
    assert!(!free.may_contain_secret(&key), "a free client has no key");
    let live = LlmClient {
        redactor: Some(Arc::new(Redactor(SecretString::from(key.clone())))),
        ..LlmClient::fake(RoleConfigs::defaults(), fake)
    };
    assert!(live.may_contain_secret(&format!(r#"{{"model":"{key}"}}"#)));
    assert!(!live.may_contain_secret(r#"{"model":"claude-opus-5-5"}"#));
}

mod call_log;

mod trace;

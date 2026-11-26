//! 08e2 r2 (lead triage items 2, 5–8): the question checks before anything else, S's stop
//! reason (credentials, the byte cap), the context check at open, and `serve()`-level errors
//! (a busy meter, T's guard refusal, T's and S's transport errors, no runtime).

use arc_llm::transport::TransportError;

use super::*;
use crate::error::{MAX_STOP_REASON, escaped};

// ---- item 2: E2's question checks (reviewer-tests) ----

/// A question of exactly `max_query_bytes` bytes is allowed.
#[tokio::test]
async fn a_question_of_exactly_max_query_bytes_is_served() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut e = env(&client, roomy());
    e.config.max_query_bytes = 64;
    let s = session_built_by(apples(), e, &provenance(&client, Some(S_MODEL))).unwrap();
    let q = format!("{UNRELATED:64}");
    assert_eq!(q.len(), 64);
    fake.push_raw(s_reply("The answer is Paris.", "end_turn"));
    let served = s.serve(&q).await.unwrap();
    assert_eq!(source(&served).fallback.reason, Reason::BelowThreshold);
    assert_eq!(roles(&fake), (0, 1));
}

/// The question checks come before the cap: a blank question under a cap S cannot fit is an
/// input error.
#[tokio::test]
async fn a_blank_question_with_a_tiny_cap_is_an_input_error() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let cap = MaxServeCost::new(MicroUsd(1)).unwrap();
    let s = session_with(apples(), &client, cap);
    let r = s.serve("   ").await;
    assert!(matches!(r, Err(ServeError::Input { .. })), "{r:?}");
    assert_eq!(fake.calls(), 0);
}

/// An oversized question IS1 would send to S is an input error, nothing sent (IS2's own size
/// check never runs for it).
#[tokio::test]
async fn an_oversized_unrelated_question_is_an_input_error_not_s() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut e = env(&client, roomy());
    e.config.max_query_bytes = 64;
    let s = session_built_by(apples(), e, &provenance(&client, Some(S_MODEL))).unwrap();
    let q = format!("{UNRELATED} {UNRELATED} {UNRELATED}");
    assert!(q.len() > 64);
    fake.push_raw(s_reply("The answer is Paris.", "end_turn"));
    let r = s.serve(&q).await;
    assert!(matches!(r, Err(ServeError::Input { .. })), "{r:?}");
    assert_eq!(fake.calls(), 0);
}

// ---- item 8: a fallback's cost includes the cache path's ----

#[tokio::test]
async fn a_fallback_after_a_settled_t_call_costs_t_plus_s() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_raw(priced_reply(T_MODEL, r#"{"values": [7]}"#, 100, 50));
    fake.push_raw(priced_reply(S_MODEL, "The answer is 11.", 100, 50));
    let served = s.serve(REWORDED).await.unwrap();
    assert_eq!(source(&served).fallback.reason, Reason::ExtractionInvalid);
    assert_eq!(roles(&fake), (1, 1));
    let want = price(T_MODEL, 100, 50).saturating_add(price(S_MODEL, 100, 50));
    assert_eq!(served.cost, want);
}

// ---- items 5, 7: S's stop reason ----

/// S's error for a reply that stopped with `stop`.
async fn stop_error(stop: &str) -> SourceProblem {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_raw(s_reply("The answer is 1.", stop));
    let r = s.serve(UNRELATED).await;
    assert_eq!(roles(&fake), (0, 1));
    match r {
        Err(ServeError::Source(p)) => p,
        other => panic!("expected an S error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_credential_in_s_stop_reason_is_never_printed() {
    let key = "sk-ant-api03-not-a-real-key-0123456789";
    // Whole, and cut by the byte cap (the scan runs on the full stop reason).
    for stop in [format!("pause {key}"), format!("{}{key}", "a".repeat(60))] {
        let problem = stop_error(&stop).await;
        let e = ServeError::Source(problem.clone());
        for text in [e.to_string(), format!("{e:?}"), format!("{problem:?}")] {
            assert!(!text.contains("sk-a"), "{text}");
            assert!(!text.contains("0123456789"), "{text}");
        }
        assert!(e.to_string().contains("may hold a credential"), "{e}");
    }
}

#[tokio::test]
async fn s_stop_reason_is_cut_to_its_byte_cap_on_a_whole_escape() {
    // 63 bytes, then `é` (one character, two bytes): it does not fit.
    let stop = format!("{}\u{e9}b", "a".repeat(63));
    match stop_error(&stop).await {
        SourceProblem::NotEndTurn { stop } => {
            assert!(stop.len() <= MAX_STOP_REASON, "{} bytes", stop.len());
            assert_eq!(stop, "a".repeat(63));
        }
        other => panic!("expected NotEndTurn, got {other:?}"),
    }
}

#[test]
fn escaped_counts_the_bytes_of_each_whole_escape() {
    let a = |n| "a".repeat(n);
    assert_eq!(escaped(&format!("{}\u{e9}", a(63)), 64), a(63));
    assert_eq!(
        escaped(&format!("{}\u{e9}", a(62)), 64),
        format!("{}\u{e9}", a(62))
    );
    // `\u{1}` is five bytes escaped.
    assert_eq!(escaped(&format!("{}\u{1}", a(60)), 64), a(60));
    assert_eq!(
        escaped(&format!("{}\u{1}", a(59)), 64),
        format!(r"{}\u{{1}}", a(59))
    );
    for n in 0..70 {
        for c in ['\u{e9}', '\u{1}', '\u{20ac}', '\u{1f600}', '\n'] {
            let out = escaped(&format!("{}{c}{c}", a(n)), 64);
            assert!(out.len() <= 64, "{n} {c:?}: {} bytes", out.len());
        }
    }
}

// ---- item 6: the context limits are checked at open ----

#[tokio::test]
async fn an_invalid_context_config_is_refused_at_open_before_any_call() {
    let fake = Arc::new(FakeTransport::new());
    let mut e = env(&free_client(&fake), roomy());
    e.context.load_min_score = 2.0;
    let r = open_missing(e, &[]).await;
    assert!(matches!(r, Err(OpenError::Context(_))), "{r:?}");
    assert_eq!(fake.calls(), 0);
}

// ---- item 8: serve()-level errors ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_serve_while_a_cancelled_serves_guest_runs_is_busy() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut e = env(&client, roomy());
    e.host.guest_time_budget = Duration::from_secs(2);
    e.host.fuel_per_invocation = u64::MAX / 2;
    let s = session_built_by(one_number("spin"), e, &provenance(&client, Some(S_MODEL))).unwrap();
    // The first serve is dropped while its guest spins (the guest runs on).
    fake.push_raw(extraction(json!([21])));
    let first = tokio::time::timeout(Duration::from_millis(500), s.serve("Double 21.")).await;
    assert!(first.is_err(), "{first:?}");
    fake.push_raw(extraction(json!([21])));
    let r = s.serve("Double 21.").await;
    assert!(matches!(r, Err(ServeError::Busy)), "{r:?}");
    assert_eq!(roles(&fake), (2, 0));
}

#[tokio::test]
async fn a_guard_refusal_of_t_is_an_error_not_s() {
    let fake = Arc::new(FakeTransport::new());
    let dir = opened::private_tempdir();
    let paid = paid_client(&fake, &dir, 1);
    let s = session(apples(), &paid);
    fake.push_raw(extraction(json!([7, 4])));
    fake.push_raw(s_reply("The answer is 11.", "end_turn"));
    let r = s.serve(REWORDED).await;
    // The run cap refused it (not, say, an unusable ledger directory).
    let over_cap = match &r {
        Err(ServeError::Budget {
            call: Call::Extraction,
            source,
        }) => matches!(
            source.downcast_ref::<arc_llm::LlmError>(),
            Some(arc_llm::LlmError::Budget(
                arc_llm::BudgetError::WouldExceed { .. }
            ))
        ),
        _ => false,
    };
    assert!(over_cap, "{r:?}");
    assert_eq!(fake.calls(), 0);
}

fn down() -> TransportError {
    TransportError::Network {
        message: "down".to_owned(),
        sent: true,
    }
}

#[tokio::test]
async fn a_transport_error_of_t_or_s_is_an_error_not_s() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_error(down());
    fake.push_raw(s_reply("The answer is 11.", "end_turn"));
    let r = s.serve(REWORDED).await;
    let t_err = matches!(
        r,
        Err(ServeError::Model {
            call: Call::Extraction,
            ..
        })
    );
    assert!(t_err, "{r:?}");
    assert_eq!(fake.calls(), 1, "S was not asked");
    // S's transport error: an error, nothing served.
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_error(down());
    let r = s.serve(UNRELATED).await;
    let s_err = matches!(
        r,
        Err(ServeError::Model {
            call: Call::Source,
            ..
        })
    );
    assert!(s_err, "{r:?}");
    assert_eq!(fake.calls(), 1);
}

/// Polls `fut` once with no runtime.
fn poll_once<F: Future>(fut: F) -> std::task::Poll<F::Output> {
    let mut fut = std::pin::pin!(fut);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    fut.as_mut().poll(&mut cx)
}

#[test]
fn open_outside_a_runtime_keeps_the_runtime_error_as_its_source() {
    let fake = Arc::new(FakeTransport::new());
    let e = env(&free_client(&fake), roomy());
    match poll_once(open_missing(e, &[])) {
        std::task::Poll::Ready(Err(e @ OpenError::Runtime(_))) => {
            assert!(std::error::Error::source(&e).is_some(), "{e:?}");
        }
        other => panic!("expected a runtime error, got {other:?}"),
    }
}

#[test]
fn serve_outside_a_runtime_is_a_runtime_error_not_an_embedding_error() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    match poll_once(s.serve(REWORDED)) {
        std::task::Poll::Ready(Err(e @ ServeError::Runtime(_))) => {
            assert!(std::error::Error::source(&e).is_some(), "{e:?}");
        }
        other => panic!("expected a runtime error, got {other:?}"),
    }
    assert_eq!(fake.calls(), 0);
}

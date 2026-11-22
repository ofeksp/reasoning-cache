// `BuilderConfig` is `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default)]

use std::sync::{Arc, Barrier};
use std::time::Duration;

use arc_llm::wire::{Message, MessagesRequest, SystemBlock, Usage};
use arc_llm::{FakeTransport, LlmClient, LlmError, MicroUsd, PriceTable, Role, RoleConfigs};
use serde_json::json;

use super::*;
use crate::phases::tests::{body, script};
use crate::{Builder, CandidateRun, Judge, Phase, PhaseError, Reference, Verdict};

const QUERY: &str = "Ann picks 3 apples, then 4 apples. How many in all?";
const TRANSCRIPT: &str = "3 + 4 = 7. The answer is 7.";
const ISO: &str = r#"{"input": "Ann picks 3 apples, then 4 apples. How many in all?",
  "expected_output": "7"}"#;
const DECOMP: &str = r#"{"operations": [{"id": "o1",
  "description": "add the morning and afternoon apples",
  "inputs": ["apples in the morning", "apples in the afternoon"],
  "children": [], "reusable": true}]}"#;
const PASS: &str = r#"{"pass": true, "critiques": []}"#;

/// No re-asks, cap `cap` micro-dollars.
fn cfg(cap: u64) -> BuilderConfig {
    let mut c = BuilderConfig::default();
    c.max_format_retries = 0;
    c.max_build_cost = MicroUsd(cap);
    c
}

fn budget(cap: u64) -> Arc<BuildBudget> {
    Arc::new(BuildBudget::new(&cfg(cap)).unwrap())
}

fn builder_with(
    fake: &Arc<FakeTransport>,
    roles: RoleConfigs,
    budget: &Arc<BuildBudget>,
) -> Builder {
    let client = Arc::new(LlmClient::fake(roles, Arc::clone(fake)));
    Builder::new(client, cfg(budget.cap().0), Arc::clone(budget)).unwrap()
}

fn builder(fake: &Arc<FakeTransport>, budget: &Arc<BuildBudget>) -> Builder {
    builder_with(fake, RoleConfigs::defaults(), budget)
}

fn judge(fake: &Arc<FakeTransport>, budget: &Arc<BuildBudget>) -> Judge {
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(fake)));
    Judge::new(client, cfg(budget.cap().0), Arc::clone(budget)).unwrap()
}

fn prices() -> PriceTable {
    PriceTable::bundled().unwrap()
}

/// What the build budget reserves for `req`.
fn estimate(req: &MessagesRequest) -> MicroUsd {
    prices().max_cost(req).unwrap()
}

/// The actual cost of a [`body`] reply (100 input and 50 output tokens on Opus 5.5).
fn reply_cost() -> MicroUsd {
    cost_of(50)
}

/// The actual cost of 100 input and `output` output tokens on Opus 5.5.
fn cost_of(output: u64) -> MicroUsd {
    let usage: Usage =
        serde_json::from_value(json!({"input_tokens": 100, "output_tokens": output})).unwrap();
    prices().cost(&usage, "claude-opus-5-5").total()
}

/// A reply with `text` that used 100 input and `output` output tokens on Opus 5.5.
fn costly(text: &str, output: u64) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": [{"type": "text", "text": text}], "stop_reason": "end_turn",
        "usage": {"input_tokens": 100, "output_tokens": output},
    })
    .to_string()
}

fn request() -> MessagesRequest {
    let role = RoleConfigs::defaults().get(Role::Builder).clone();
    role.request(
        vec![SystemBlock::text("system")],
        vec![Message::user("data")],
    )
    .unwrap()
}

/// The estimate of Phase 1's (deterministic) request, from a run on a large budget.
async fn isolate_estimate() -> MicroUsd {
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO]);
    builder(&fake, &budget(10_000_000))
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap();
    estimate(&fake.requests()[0])
}

#[tokio::test]
async fn build_cost_cap_refuses_before_sending() {
    let e = isolate_estimate().await;
    assert!(reply_cost() < e, "the estimate bounds the reply's cost");

    // One micro-dollar short: refused, nothing sent, nothing charged.
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO]);
    let short = budget(e.0 - 1);
    let err = builder(&fake, &short)
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap_err();
    match err {
        PhaseError::CostCap {
            phase: Phase::Isolation,
            source:
                CostCapError::OverCap {
                    spent,
                    in_flight,
                    estimate,
                    cap,
                },
        } => assert_eq!(
            (spent, in_flight, estimate, cap),
            (MicroUsd::ZERO, MicroUsd::ZERO, e, MicroUsd(e.0 - 1))
        ),
        other => panic!("expected a cost-cap refusal, got {other:?}"),
    }
    assert_eq!(fake.calls(), 0, "a refused call is never sent");
    assert_eq!(
        (short.spent(), short.reserved()),
        (MicroUsd::ZERO, MicroUsd::ZERO)
    );

    // Exactly the estimate fits.
    let exact = budget(e.0);
    builder(&fake, &exact)
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap();
    assert_eq!(fake.calls(), 1);
}

#[tokio::test]
async fn actual_cost_charged() {
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO]);
    let b = budget(10_000_000);
    builder(&fake, &b).isolate(QUERY, TRANSCRIPT).await.unwrap();
    assert_eq!(b.spent(), reply_cost());
    assert_eq!(b.reserved(), MicroUsd::ZERO, "the reservation is released");
    assert_eq!(b.cap(), MicroUsd(10_000_000));
}

#[tokio::test]
async fn rejected_reply_still_charged() {
    // Truncated, invalid JSON, oversized: each an error, each charged its actual cost.
    let mut small = cfg(10_000_000);
    small.max_reply_bytes = 8;
    let cases: [(&str, &str, BuilderConfig); 3] = [
        (ISO, "max_tokens", cfg(10_000_000)),
        ("no JSON here", "end_turn", cfg(10_000_000)),
        (ISO, "end_turn", small),
    ];
    for (text, stop, c) in cases {
        let fake = Arc::new(FakeTransport::new());
        fake.push_raw(body(text, stop));
        let b = budget(10_000_000);
        let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake)));
        let err = Builder::new(client, c, Arc::clone(&b))
            .unwrap()
            .isolate(QUERY, TRANSCRIPT)
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                PhaseError::Truncated { .. }
                    | PhaseError::Invalid { .. }
                    | PhaseError::ReplyTooLarge { .. }
            ),
            "{err:?}"
        );
        assert_eq!(
            (b.spent(), b.reserved()),
            (reply_cost(), MicroUsd::ZERO),
            "{err:?}"
        );
    }
}

#[tokio::test]
async fn failed_call_charges_estimate() {
    let fake = Arc::new(FakeTransport::new());
    let error = r#"{"type": "error", "error": {"type": "invalid_request_error", "message": "no"}}"#;
    fake.push_api_error(400, error);
    let b = budget(10_000_000);
    let err = builder(&fake, &b)
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            PhaseError::Llm {
                source: LlmError::Transport(_),
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 1);
    assert_eq!(b.spent(), estimate(&fake.requests()[0]));
    assert_eq!(b.reserved(), MicroUsd::ZERO);
}

#[tokio::test]
async fn cancelled_call_keeps_estimate() {
    let fake = Arc::new(FakeTransport::new().with_delay(Duration::from_secs(3600)));
    script(&fake, &[ISO]);
    let b = budget(10_000_000);
    let builder = builder(&fake, &b);
    let mut call = Box::pin(builder.isolate(QUERY, TRANSCRIPT));
    tokio::select! {
        r = &mut call => panic!("the call cannot finish: {r:?}"),
        () = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
    let e = estimate(&fake.requests()[0]);
    assert_eq!((b.spent(), b.reserved()), (MicroUsd::ZERO, e), "in flight");
    drop(call);
    assert_eq!(
        (b.spent(), b.reserved()),
        (e, MicroUsd::ZERO),
        "dropped: estimate kept"
    );
}

#[test]
fn concurrent_reservations_respect_cap() {
    let req = request();
    let e = estimate(&req);
    // Two that fit alone but not together: the second is refused while the first is held.
    let b = budget(2 * e.0 - 1);
    let first = b.reserve(&req).unwrap();
    match b.reserve(&req) {
        Err(CostCapError::OverCap {
            spent,
            in_flight,
            estimate,
            ..
        }) => assert_eq!((spent, in_flight, estimate), (MicroUsd::ZERO, e, e)),
        other => panic!("expected a refusal, got {other:?}"),
    }
    drop(first);
    assert_eq!((b.spent(), b.reserved()), (e, MicroUsd::ZERO));

    // Eight threads at once on room for three: exactly three reserve.
    let b = budget(3 * e.0);
    let (start, held) = (Barrier::new(8), Barrier::new(8));
    let granted = std::thread::scope(|s| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    start.wait();
                    let r = b.reserve(&req);
                    held.wait();
                    r.is_ok()
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|ok| *ok)
            .count()
    });
    assert_eq!(granted, 3);
    assert_eq!(
        (b.spent(), b.reserved()),
        (MicroUsd(3 * e.0), MicroUsd::ZERO)
    );
}

#[tokio::test]
async fn unknown_model_refused() {
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Builder).model = "no-such-model".into();
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO]);
    let b = budget(10_000_000);
    let err = builder_with(&fake, roles, &b)
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            PhaseError::CostCap {
                source: CostCapError::Estimate(PricingError::UnknownModel(_)),
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 0);
    assert_eq!((b.spent(), b.reserved()), (MicroUsd::ZERO, MicroUsd::ZERO));
}

#[tokio::test]
async fn overshoot_refuses_next_call() {
    // A reply that cost far more than its estimate (D14 bounds this to one call).
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(costly(ISO, 2_000_000));
    script(&fake, &[ISO]);
    let b = budget(isolate_estimate().await.0);
    let builder = builder(&fake, &b);
    builder.isolate(QUERY, TRANSCRIPT).await.unwrap();
    let spent = b.spent();
    assert!(spent > b.cap(), "{spent} over {}", b.cap());
    let err = builder.isolate(QUERY, TRANSCRIPT).await.unwrap_err();
    assert!(
        matches!(err, PhaseError::CostCap { source: CostCapError::OverCap { spent: s, .. }, .. } if s == spent),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 1);
}

fn run() -> CandidateRun {
    CandidateRun {
        description: "add two counts".to_owned(),
        inputs: json!({"first count": 3, "second count": 4}),
        outputs: json!({"sum of the counts": 7}),
        narration: vec!["3 + 4 = 7".to_owned()],
    }
}

fn reference() -> Reference {
    Reference {
        transcript: TRANSCRIPT.to_owned(),
        expected_answer: None,
    }
}

#[tokio::test]
async fn cap_spans_phases_and_judge() {
    // Phase 2's (deterministic) request estimate, from a run on a large budget.
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO, DECOMP]);
    let b = builder(&fake, &budget(10_000_000));
    let iso = b.isolate(QUERY, TRANSCRIPT).await.unwrap();
    b.decompose(QUERY, TRANSCRIPT, &iso).await.unwrap();
    let e = estimate(&fake.requests()[1]);
    // Room for Phase 1's reply, one J member's (dearer) reply and Phase 2's estimate, less
    // one; the J member's reply costs enough that its own estimate still fits after Phase 1.
    let judged = cost_of(10_000);
    let cap = reply_cost().0 + judged.0 + e.0 - 1;

    // Phase 1 and a J member on one budget: Phase 2 no longer fits.
    let (b_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&b_fake, &[ISO, DECOMP]);
    j_fake.push_raw(costly(PASS, 10_000));
    let shared = budget(cap);
    let b = builder(&b_fake, &shared);
    let iso = b.isolate(QUERY, TRANSCRIPT).await.unwrap();
    let verdict = judge(&j_fake, &shared).judge(&run(), &reference()).await;
    assert_eq!(verdict.unwrap(), Verdict::Pass);
    assert_eq!(shared.spent(), reply_cost().saturating_add(judged));
    let err = b.decompose(QUERY, TRANSCRIPT, &iso).await.unwrap_err();
    assert!(
        matches!(
            err,
            PhaseError::CostCap {
                phase: Phase::Decomposition,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!((b_fake.calls(), j_fake.calls()), (1, 1));

    // Without the J member's spend, Phase 2 fits under the same cap.
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO, DECOMP]);
    let b = builder(&fake, &budget(cap));
    let iso = b.isolate(QUERY, TRANSCRIPT).await.unwrap();
    b.decompose(QUERY, TRANSCRIPT, &iso).await.unwrap();
}

#[tokio::test]
async fn reask_is_metered() {
    let mut c = cfg(10_000_000);
    c.max_format_retries = 1;
    // Charged: an invalid first reply, then a valid re-ask.
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &["no JSON here", ISO]);
    let b = budget(10_000_000);
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake)));
    Builder::new(client, c.clone(), Arc::clone(&b))
        .unwrap()
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap();
    assert_eq!(fake.calls(), 2);
    assert_eq!(b.spent(), reply_cost().saturating_add(reply_cost()));
    let reask = estimate(&fake.requests()[1]);

    // Refused: room for the first reply but not for the re-ask's estimate.
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &["no JSON here", ISO]);
    let cap = reply_cost().0 + reask.0 - 1;
    c.max_build_cost = MicroUsd(cap);
    let b = budget(cap);
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake)));
    let err = Builder::new(client, c, Arc::clone(&b))
        .unwrap()
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap_err();
    assert!(matches!(err, PhaseError::CostCap { .. }), "{err:?}");
    assert_eq!(fake.calls(), 1, "the re-ask is never sent");
}

#[test]
fn budget_cap_must_match_config() {
    let b = budget(5_000_000);
    let fake = Arc::new(FakeTransport::new());
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), fake));
    let expected = ConfigError::BudgetCapMismatch {
        config: MicroUsd(10_000_000),
        budget: MicroUsd(5_000_000),
    };
    let other = cfg(10_000_000);
    let err = Builder::new(Arc::clone(&client), other.clone(), Arc::clone(&b)).unwrap_err();
    assert_eq!(err, expected);
    let err = Judge::new(Arc::clone(&client), other, Arc::clone(&b)).unwrap_err();
    assert_eq!(err, expected);
    // An invalid config is still rejected as such.
    let mut invalid = cfg(5_000_000);
    invalid.max_depth = 0;
    let err = Builder::new(client, invalid, b).unwrap_err();
    assert_eq!(err, ConfigError::Zero { field: "max_depth" });
}

#[test]
fn arithmetic_saturates() {
    let req = request();
    let e = estimate(&req);
    let b = budget(arc_llm::budget::MONTHLY_CEILING.0);
    // A reply priced at the largest amount: spent reaches the top.
    let mut r = b.reserve(&req).unwrap();
    r.actual = Some(MicroUsd(u64::MAX));
    drop(r);
    assert_eq!(b.spent(), MicroUsd(u64::MAX));
    // One more micro-dollar sticks there instead of wrapping to zero.
    drop(Reservation {
        budget: &b,
        estimate: e,
        actual: Some(MicroUsd(1)),
    });
    assert_eq!(b.spent(), MicroUsd(u64::MAX), "saturated");
    // Every later call is refused: spent + estimate does not wrap under the cap.
    match b.reserve(&req) {
        Err(CostCapError::OverCap { spent, .. }) => assert_eq!(spent, MicroUsd(u64::MAX)),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(b.reserved(), MicroUsd::ZERO);

    // Spent saturated while a reservation is in flight: `spent + reserved` does not wrap.
    let b = budget(arc_llm::budget::MONTHLY_CEILING.0);
    let held = b.reserve(&req).unwrap();
    let mut r = b.reserve(&req).unwrap();
    r.actual = Some(MicroUsd(u64::MAX));
    drop(r);
    assert!(matches!(b.reserve(&req), Err(CostCapError::OverCap { .. })));
    drop(held);
}

#[test]
fn primitive_meter_latches_a_refusal_until_taken() {
    use arc_host::CallMeter as _;
    let meter = PrimitiveMeter::new(budget(10_000_000));
    let small = request();
    let mut huge = request();
    huge.max_tokens = std::num::NonZeroU32::MAX;
    assert!(meter.reserve(&huge).is_none());
    // The rest of the run: even a call that would fit is refused.
    assert!(meter.reserve(&small).is_none());
    assert!(matches!(
        meter.take_refusal(),
        Some(CostCapError::OverCap { .. })
    ));
    assert!(meter.take_refusal().is_none());
    // A new run: the small call fits and is reserved.
    let ticket = meter.reserve(&small);
    assert!(ticket.is_some());
    assert_eq!(meter.budget.reserved(), estimate(&small));
    drop(ticket);
    assert_eq!(meter.budget.spent(), estimate(&small));
}

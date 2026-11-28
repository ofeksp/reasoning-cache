// `BuilderConfig` is `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default)]

use std::sync::{Arc, Barrier};
use std::time::Duration;

use arc_llm::wire::{Message, MessagesRequest, SystemBlock};
use arc_llm::{FakeTransport, LlmClient, LlmError, MicroUsd, PriceTable, Role, RoleConfigs};
use serde_json::json;

use super::*;
use crate::test_support::{PASS, body, cost_of, costly, estimate, script};
use crate::{Builder, CandidateRun, Judge, Phase, PhaseError, Reference, Verdict};

const QUERY: &str = "Ann picks 3 apples, then 4 apples. How many in all?";
const TRANSCRIPT: &str = "3 + 4 = 7. The answer is 7.";
const ISO: &str = r#"{"input": "Ann picks 3 apples, then 4 apples. How many in all?",
  "expected_output": "7"}"#;
const DECOMP: &str = r#"{"operations": [{"id": "o1",
  "description": "add the morning and afternoon apples",
  "inputs": ["apples in the morning", "apples in the afternoon"],
  "children": [], "reusable": true}]}"#;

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

/// The actual cost of a [`body`] reply (100 input and 50 output tokens on Opus 5.5).
fn reply_cost() -> MicroUsd {
    cost_of(50)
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
    small.max_reply_bytes = 1024;
    let padded = format!("{ISO}{}", " ".repeat(1024));
    let cases: [(&str, &str, BuilderConfig); 3] = [
        (ISO, "max_tokens", cfg(10_000_000)),
        ("no JSON here", "end_turn", cfg(10_000_000)),
        (&padded, "end_turn", small),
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
                    | PhaseError::Schema { .. }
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
    let first = b.reserve(Role::Builder, &req).unwrap();
    match b.reserve(Role::Builder, &req) {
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
                    let r = b.reserve(Role::Builder, &req);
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

/// B6a (D61 c): a model outside the structured-output set is refused in the phase before the
/// build budget reserves (it used to reach the estimate and fail there as an unknown model).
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
            PhaseError::StructuredUnsupported {
                phase: Phase::Isolation,
                role: Role::Builder,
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
        states_precision: false,
        root: false,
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

/// A Phase 1 reply that matches its schema but breaks a host rule (blank input): re-asked
/// (D61 f 3).
const BLANK_INPUT: &str = r#"{"input": " ", "expected_output": "7"}"#;

#[tokio::test]
async fn reask_is_metered() {
    let mut c = cfg(10_000_000);
    c.max_format_retries = 1;
    // Charged: an invalid first reply, then a valid re-ask.
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[BLANK_INPUT, ISO]);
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
    script(&fake, &[BLANK_INPUT, ISO]);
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
    let mut r = b.reserve(Role::Builder, &req).unwrap();
    r.actual = Some(MicroUsd(u64::MAX));
    drop(r);
    assert_eq!(b.spent(), MicroUsd(u64::MAX));
    // One more micro-dollar sticks there instead of wrapping to zero.
    drop(Reservation {
        budget: &b,
        estimate: e,
        actual: Some(MicroUsd(1)),
        report: Some(MicroUsd(1)),
    });
    assert_eq!(b.spent(), MicroUsd(u64::MAX), "saturated");
    // Every later call is refused: spent + estimate does not wrap under the cap.
    match b.reserve(Role::Builder, &req) {
        Err(CostCapError::OverCap { spent, .. }) => assert_eq!(spent, MicroUsd(u64::MAX)),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(b.reserved(), MicroUsd::ZERO);

    // Spent saturated while a reservation is in flight: `spent + reserved` does not wrap.
    let b = budget(arc_llm::budget::MONTHLY_CEILING.0);
    let held = b.reserve(Role::Builder, &req).unwrap();
    let mut r = b.reserve(Role::Builder, &req).unwrap();
    r.actual = Some(MicroUsd(u64::MAX));
    drop(r);
    assert!(matches!(
        b.reserve(Role::Builder, &req),
        Err(CostCapError::OverCap { .. })
    ));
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

/// A budget with a large cost cap and `caps`.
fn capped(caps: PipelineCaps) -> BuildBudget {
    let mut c = cfg(10_000_000);
    c.caps = caps;
    BuildBudget::new(&c).unwrap()
}

fn reply(text: &str) -> MessagesResponse {
    serde_json::from_str(&body(text, "end_turn")).unwrap()
}

fn sent(req: &MessagesRequest) -> u64 {
    serde_json::to_vec(req).unwrap().len() as u64
}

#[track_caller]
fn refused(r: Result<Reservation<'_>, CostCapError>) -> CapExceeded {
    match r {
        Err(CostCapError::Pipeline(c)) => c,
        other => panic!("expected a pipeline cap refusal, got {other:?}"),
    }
}

/// C1/C3: each role's calls count against its own cap; the refused call reserves nothing;
/// the counter stays at the limit; the refusal latches (C4b: calls, builds, primitives).
#[test]
fn call_caps_count_per_role_and_latch() {
    use arc_host::CallMeter as _;
    let mut caps = PipelineCaps::default();
    (
        caps.max_builder_calls,
        caps.max_judge_calls,
        caps.max_target_calls,
    ) = (2, 1, 1);
    let b = Arc::new(capped(caps));
    let req = request();
    for role in [Role::Builder, Role::Builder, Role::Judge, Role::Target] {
        b.reserve(role, &req).unwrap().settle(None);
    }
    let u = b.usage();
    assert_eq!((u.builder_calls, u.judge_calls, u.target_calls), (2, 1, 1));
    assert_eq!(u.prompt_bytes, 4 * sent(&req));
    let spent = b.spent();
    let refusal = refused(b.reserve(Role::Builder, &req));
    assert_eq!(
        refusal,
        CapExceeded {
            cap: Cap::BuilderCalls,
            limit: 2,
            used: 2
        }
    );
    assert_eq!((b.reserved(), b.spent()), (MicroUsd::ZERO, spent));
    assert_eq!(b.usage(), u, "nothing counted for the refused call");
    // Latched: J, a build and a primitive call are refused with the same error.
    assert_eq!(refused(b.reserve(Role::Judge, &req)), refusal);
    assert_eq!(b.start_build(), Err(refusal));
    let meter = PrimitiveMeter::new(Arc::clone(&b));
    assert!(meter.reserve(&req).is_none());
    assert!(matches!(meter.take_refusal(), Some(CostCapError::Pipeline(c)) if c == refusal));
    // J's and T's own caps.
    let b = capped(caps);
    b.reserve(Role::Judge, &req).unwrap();
    assert_eq!(refused(b.reserve(Role::Judge, &req)).cap, Cap::JudgeCalls);
    let b = capped(caps);
    b.reserve(Role::Target, &req).unwrap();
    let t = refused(b.reserve(Role::Target, &req));
    assert_eq!((t.cap, t.limit, t.used), (Cap::TargetCalls, 1, 1));
}

/// C3: prompt bytes are the serialised request; exactly at the cap passes, one byte over is
/// refused before anything is reserved.
#[test]
fn prompt_bytes_cap_is_inclusive() {
    let req = request();
    let mut caps = PipelineCaps::default();
    caps.max_prompt_bytes = 2 * sent(&req);
    let b = capped(caps);
    b.reserve(Role::Builder, &req).unwrap();
    b.reserve(Role::Judge, &req).unwrap();
    assert_eq!(b.usage().prompt_bytes, caps.max_prompt_bytes);
    let mut small = request();
    small.messages = vec![Message::user("")];
    let r = refused(b.reserve(Role::Target, &small));
    assert_eq!(
        (r.cap, r.limit, r.used),
        (Cap::PromptBytes, 2 * sent(&req), 2 * sent(&req))
    );
    assert_eq!(b.usage().target_calls, 0);
}

/// C3: a reply that brings the response bytes over the cap is accepted and charged; the next
/// call or build is refused. A total exactly at the cap is fine.
#[test]
fn response_bytes_over_the_cap_end_the_build_before_the_next_call() {
    let req = request();
    let one = serde_json::to_vec(&reply("ok").content).unwrap().len() as u64;
    let mut caps = PipelineCaps::default();
    caps.max_response_bytes = 2 * one;
    let b = capped(caps);
    for _ in 0..2 {
        b.reserve(Role::Builder, &req)
            .unwrap()
            .settle(Some(&reply("ok")));
    }
    assert_eq!(b.usage().response_bytes, 2 * one);
    let over = b.reserve(Role::Judge, &req).unwrap();
    over.settle(Some(&reply("ok")));
    assert_eq!(
        b.spent(),
        MicroUsd(3 * reply_cost().0),
        "the crossing reply is charged"
    );
    let r = refused(b.reserve(Role::Builder, &req));
    assert_eq!(
        (r.cap, r.limit, r.used),
        (Cap::ResponseBytes, 2 * one, 3 * one)
    );
    assert_eq!(b.start_build(), Err(r));
}

/// C3: when both a cap and the cost cap would refuse, the cap error is reported; C1: builds
/// count against their own cap.
#[test]
fn cap_refusal_takes_precedence_and_builds_are_counted() {
    let req = request();
    let mut c = cfg(estimate(&req).0);
    c.caps.max_builder_calls = 1;
    c.caps.max_candidate_builds = 1;
    let b = BuildBudget::new(&c).unwrap();
    let held = b.reserve(Role::Builder, &req).unwrap();
    // A second call fits neither the B cap nor the cost cap.
    assert_eq!(
        refused(b.reserve(Role::Builder, &req)).cap,
        Cap::BuilderCalls
    );
    drop(held);
    let b = BuildBudget::new(&c).unwrap();
    assert_eq!(b.start_build(), Ok(()));
    let r = b.start_build().unwrap_err();
    assert_eq!((r.cap, r.limit, r.used), (Cap::CandidateBuilds, 1, 1));
    assert_eq!(b.usage().candidate_builds, 1);
}

/// quality/07 item 4: the counted prompt and response bytes are the serialised lengths, in
/// bytes (not characters).
#[test]
fn counted_bytes_equal_the_serialised_lengths() {
    let b = capped(PipelineCaps::default());
    let mut req = request();
    req.messages = vec![Message::user("héllo ✓ \"q\" <x>")];
    let answer = reply("é ✓ \"q\" <y>");
    b.reserve(Role::Builder, &req)
        .unwrap()
        .settle(Some(&answer));
    let u = b.usage();
    assert_eq!(
        u.prompt_bytes,
        serde_json::to_vec(&req).unwrap().len() as u64
    );
    assert_eq!(
        u.response_bytes,
        serde_json::to_vec(&answer.content).unwrap().len() as u64
    );
}

/// quality/07 item 4: the prompt-bytes cap comes before the pricing error. An over-cap
/// request for an unknown model is a pipeline refusal that reserves and counts nothing and
/// closes the build; within the cap the same request is the pricing error.
#[test]
fn prompt_bytes_cap_precedes_a_pricing_error() {
    let mut req = request();
    req.model = "no-such-model".into();
    let mut caps = PipelineCaps::default();
    caps.max_prompt_bytes = sent(&req) - 1;
    let b = capped(caps);
    let r = refused(b.reserve(Role::Builder, &req));
    assert_eq!(
        (r.cap, r.limit, r.used),
        (Cap::PromptBytes, sent(&req) - 1, 0)
    );
    assert_eq!((b.reserved(), b.spent()), (MicroUsd::ZERO, MicroUsd::ZERO));
    assert_eq!(b.usage(), PipelineUsage::default());
    assert_eq!(b.start_build(), Err(r), "the refusal closes the build");
    let b = capped(PipelineCaps::default());
    assert!(
        matches!(
            b.reserve(Role::Builder, &req),
            Err(CostCapError::Estimate(PricingError::UnknownModel(_)))
        ),
        "within the cap: the pricing error"
    );
    assert_eq!(b.usage(), PipelineUsage::default());
}

/// quality/07 item 4: the call-count cap comes before the prompt-bytes cap: a call over its
/// role's cap with an over-cap request is the call-count refusal, and reserves nothing.
#[test]
fn call_cap_precedes_the_prompt_bytes_cap() {
    let req = request();
    let mut caps = PipelineCaps::default();
    caps.max_builder_calls = 1;
    caps.max_prompt_bytes = sent(&req) + 10;
    let b = capped(caps);
    b.reserve(Role::Builder, &req).unwrap().settle(None);
    let (spent, usage) = (b.spent(), b.usage());
    let mut big = request();
    big.messages = vec![Message::user("x".repeat(100))];
    let r = refused(b.reserve(Role::Builder, &big));
    assert_eq!((r.cap, r.limit, r.used), (Cap::BuilderCalls, 1, 1));
    assert_eq!((b.reserved(), b.spent()), (MicroUsd::ZERO, spent));
    assert_eq!(b.usage(), usage);
}

/// C4b: the driver's wall-time refusal closes the budget for every later call.
#[test]
fn a_closed_budget_refuses_everything() {
    use arc_host::CallMeter as _;
    let b = Arc::new(capped(PipelineCaps::default()));
    let wall = CapExceeded {
        cap: Cap::WallTime,
        limit: 10,
        used: 11,
    };
    b.close(wall);
    let req = request();
    assert_eq!(refused(b.reserve(Role::Target, &req)), wall);
    assert_eq!(b.start_build(), Err(wall));
    let meter = PrimitiveMeter::new(Arc::clone(&b));
    assert!(meter.reserve(&req).is_none());
    assert!(matches!(meter.take_refusal(), Some(CostCapError::Pipeline(c)) if c == wall));
    assert_eq!(b.usage(), PipelineUsage::default());
}

/// D52 e: the builder's and judge's caps must be the budget's.
#[test]
fn caps_must_match_the_budget() {
    let b = Arc::new(capped(PipelineCaps::default()));
    let mut other = cfg(10_000_000);
    other.caps.max_judge_calls = 7;
    let client = Arc::new(LlmClient::fake(
        RoleConfigs::defaults(),
        Arc::new(FakeTransport::new()),
    ));
    let err = Builder::new(Arc::clone(&client), other.clone(), Arc::clone(&b)).unwrap_err();
    assert_eq!(err, ConfigError::CapsMismatch);
    let err = Judge::new(client, other, b).unwrap_err();
    assert_eq!(err, ConfigError::CapsMismatch);
}

/// M4/15b H (C7): once the wall-time deadline has passed, a new reservation is refused with the
/// wall-time cap error and no request is sent; before it, calls go through.
#[tokio::test]
async fn a_call_after_the_wall_time_deadline_is_refused_unsent() {
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO]);
    let open = budget(10_000_000);
    open.set_deadline(Instant::now(), Duration::from_secs(3600));
    let b = builder(&fake, &open);
    b.isolate(QUERY, TRANSCRIPT).await.unwrap();
    assert_eq!(fake.calls(), 1);

    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO]);
    let budget = budget(10_000_000);
    let start = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
    budget.set_deadline(start, Duration::from_secs(1));
    let b = builder(&fake, &budget);
    match b.isolate(QUERY, TRANSCRIPT).await {
        Err(PhaseError::CostCap {
            source: CostCapError::Pipeline(c),
            ..
        }) => {
            assert_eq!((c.cap, c.limit), (Cap::WallTime, 1000));
            assert!(c.used >= 2000, "{c:?}");
        }
        other => panic!("expected the wall-time refusal, got {other:?}"),
    }
    assert_eq!(fake.calls(), 0, "nothing was sent");
    assert_eq!(budget.usage().builder_calls, 0);
    assert_eq!(budget.reserved(), MicroUsd::ZERO);
    // A primitive call is refused too, and the refusal is latched.
    let meter = PrimitiveMeter::new(Arc::clone(&budget));
    assert!(meter.reserve(&request()).is_none());
    assert!(matches!(
        meter.take_refusal(),
        Some(CostCapError::Pipeline(CapExceeded {
            cap: Cap::WallTime,
            ..
        }))
    ));
}

/// M5/08f2 (the 08e2 addition to F1): each call reports what the M2 guard settled for it,
/// while the cap's accounting (`spent`) still charges the estimate for every failure (as
/// conservative as before): a reply at its cost, a refusal at its settled cost, a call
/// certainly not billed at nothing, a possibly billed failure and a dropped call at the
/// estimate.
#[test]
fn each_call_reports_what_the_guard_settled_and_the_cap_still_charges_the_estimate() {
    let req = request();
    let prices = PriceTable::bundled().unwrap();
    let est = prices.max_cost(&req).unwrap();
    let reply: MessagesResponse = serde_json::from_str(&body("hi", "end_turn")).unwrap();
    let actual = prices.cost(&reply.usage, &reply.model);
    assert!(actual.total() < est);
    let network = |sent| {
        LlmError::Transport(TransportError::Network {
            message: "down".to_owned(),
            sent,
        })
    };
    let refused = LlmError::Refused {
        category: None,
        explanation: None,
        served_model: reply.model.clone(),
        cost: Box::new(actual.clone()),
    };
    let cases: [(Result<_, LlmError>, MicroUsd, MicroUsd); 4] = [
        (Ok(reply.clone()), actual.total(), actual.total()),
        (Err(refused), actual.total(), est),
        (Err(network(false)), MicroUsd::ZERO, est),
        (Err(network(true)), est, est),
    ];
    for (outcome, report, charge) in cases {
        let b = budget(10_000_000);
        b.reserve(Role::Builder, &req)
            .unwrap()
            .settle_outcome(&outcome);
        assert_eq!((b.reported(), b.spent()), (report, charge), "{outcome:?}");
        assert_eq!(guard_settled(&outcome, &prices, est), report);
        assert_eq!(b.reserved(), MicroUsd::ZERO);
    }
    // Dropped unsettled (a cancelled call): the estimate, both.
    let b = budget(10_000_000);
    drop(b.reserve(Role::Builder, &req).unwrap());
    assert_eq!((b.reported(), b.spent()), (est, est));
}

/// A reply the guard settled above the call's estimate raises the cap's charge to it: the
/// cap's accounting is never below the report.
#[test]
fn a_settlement_above_the_estimate_raises_the_charge() {
    let req = request();
    let prices = PriceTable::bundled().unwrap();
    let est = prices.max_cost(&req).unwrap();
    let over = MicroUsd(est.0 + 7);
    let flagged = Err(LlmError::Budget(BudgetError::Flagged {
        unknown_models: Vec::new(),
        nonstandard: Vec::new(),
        cost: over,
    }));
    let b = budget(10_000_000);
    b.reserve(Role::Builder, &req)
        .unwrap()
        .settle_outcome(&flagged);
    assert_eq!((b.reported(), b.spent()), (over, over));
}

/// Codex r1b #4: a 2xx reply the client could not decode but whose usage the guard settled
/// above the estimate (or flagged) is reported at that settled cost, not under it at the
/// estimate; a decoded-usage settlement without an error stays at the estimate (never under).
#[test]
fn an_undecodable_reply_settled_above_the_estimate_reports_the_settlement() {
    let req = request();
    let prices = PriceTable::bundled().unwrap();
    let est = prices.max_cost(&req).unwrap();
    let over = MicroUsd(est.0 + 7);
    let undecodable = |settle_error: Option<BudgetError>| {
        Err(LlmError::Budget(BudgetError::Undecodable {
            source: TransportError::Network {
                message: "bad stop_reason".to_owned(),
                sent: true,
            },
            settled: true,
            settle_error: settle_error.map(Box::new),
        }))
    };
    let exceeded = BudgetError::EstimateExceeded {
        estimate: est,
        cost: over,
    };
    let flagged = BudgetError::Flagged {
        unknown_models: Vec::new(),
        nonstandard: Vec::new(),
        cost: over,
    };
    for (outcome, report) in [
        (undecodable(Some(exceeded)), over),
        (undecodable(Some(flagged)), over),
        (undecodable(None), est),
    ] {
        assert_eq!(guard_settled(&outcome, &prices, est), report, "{outcome:?}");
        let b = budget(10_000_000);
        b.reserve(Role::Builder, &req)
            .unwrap()
            .settle_outcome(&outcome);
        assert_eq!((b.reported(), b.spent()), (report, report), "{outcome:?}");
    }
}

/// 08f2 r3 (A11, tests m2): the arms the guard settles at nothing (an API error, an
/// unboundable request, `max_tokens` above the allowance) report zero.
#[test]
fn guard_settled_unbilled_arms_are_zero() {
    let req = request();
    let prices = PriceTable::bundled().unwrap();
    let est = prices.max_cost(&req).unwrap();
    let api = Err(LlmError::Transport(TransportError::Api {
        status: 400,
        error_type: String::new(),
        message: String::new(),
        request_id: None,
        retry_after: None,
    }));
    let unboundable = Err(LlmError::Budget(BudgetError::Unboundable {
        message: 0,
        block_type: None,
    }));
    let allowance = Err(LlmError::Budget(BudgetError::MaxTokensAboveAllowance {
        max_tokens: 1,
        allowance: 0,
    }));
    for outcome in [api, unboundable, allowance] {
        let got = guard_settled(&outcome, &prices, est);
        assert_eq!(got, MicroUsd::ZERO, "{outcome:?}");
    }
}

/// 08f2 r3 (A11, tests m2): a reply that did not decode whose settlement failed otherwise (a
/// ledger write) is reported at the estimate, never under it.
#[test]
fn an_undecodable_reply_with_another_settle_error_is_the_estimate() {
    let req = request();
    let prices = PriceTable::bundled().unwrap();
    let est = prices.max_cost(&req).unwrap();
    let io = Err(LlmError::Budget(BudgetError::Undecodable {
        source: TransportError::Network {
            message: String::new(),
            sent: true,
        },
        settled: false,
        settle_error: Some(Box::new(BudgetError::Io {
            path: std::path::PathBuf::new(),
            source: std::io::Error::other(String::new()),
        })),
    }));
    assert_eq!(guard_settled(&io, &prices, est), est);
}

/// 08f2 r3 (A1; rust m1, security m1, tests m1): `RunStopped` also comes back when the
/// guard's task failed after a billed settle, so it is reported at the estimate (never under
/// the charge), and the cap charges the estimate.
#[test]
fn a_stopped_run_is_reported_at_the_estimate() {
    let req = request();
    let prices = PriceTable::bundled().unwrap();
    let est = prices.max_cost(&req).unwrap();
    let stopped = Err(LlmError::RunStopped {
        reason: Arc::new(std::io::Error::other(String::new())),
    });
    assert_eq!(guard_settled(&stopped, &prices, est), est);
    let b = budget(10_000_000);
    b.reserve(Role::Builder, &req)
        .unwrap()
        .settle_outcome(&stopped);
    assert_eq!((b.reported(), b.spent()), (est, est));
}

/// 08f2 r3 (A2, Codex B1): a primitive's ticket settles on the client's outcome: a reply the
/// guard settled above the estimate is reported (and charged) at that settlement, a guard
/// refusal before transport at nothing (charged at the estimate, as before), a reply at its
/// cost.
#[test]
fn a_primitive_ticket_reports_what_the_guard_settled() {
    use arc_host::CallMeter as _;
    let req = request();
    let prices = PriceTable::bundled().unwrap();
    let est = prices.max_cost(&req).unwrap();
    let over = MicroUsd(est.0 + 7);
    let reply: MessagesResponse = serde_json::from_str(&body("hi", "end_turn")).unwrap();
    let actual = prices.cost(&reply.usage, &reply.model).total();
    let exceeded = Err(LlmError::Budget(BudgetError::EstimateExceeded {
        estimate: est,
        cost: over,
    }));
    let refused = Err(LlmError::Budget(BudgetError::WouldExceed {
        cap: arc_llm::budget::Cap::Run,
        spent: MicroUsd::ZERO,
        estimate: est,
        limit: MicroUsd::ZERO,
    }));
    let cases: [(Result<MessagesResponse, LlmError>, MicroUsd, MicroUsd); 3] = [
        (exceeded, over, over),
        (refused, MicroUsd::ZERO, est),
        (Ok(reply), actual, actual),
    ];
    for (outcome, report, charge) in cases {
        let meter = PrimitiveMeter::new(budget(10_000_000));
        meter.reserve(&req).unwrap().settle(&outcome);
        let b = &meter.budget;
        assert_eq!((b.reported(), b.spent()), (report, charge), "{outcome:?}");
        assert_eq!(b.reserved(), MicroUsd::ZERO);
    }
}

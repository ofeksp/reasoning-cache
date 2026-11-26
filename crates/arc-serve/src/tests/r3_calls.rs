//! r3: regressions for the lead's triage of round 1 that need the model calls (items 1, 2, 8,
//! 10, 17; tests m8).

use std::sync::Arc;

use arc_build::BuilderConfig;
use arc_llm::{FakeTransport, LlmClient, MicroUsd, RoleConfigs};
use serde_json::{Value, json};

use super::calls::{
    QUESTION, REWORDED, apples, budget_for, free_client, paid_client, reworded, roomy, t_reply,
    worst,
};
use super::outputs;
use crate::model::judge;
use crate::{Call, MaxServeCost, Reason, ServeBudget, ServeError, SourceCall, check, equivalence};

const CAP: usize = 32 * 1024;
const VALUES: &str = r#"{"values": [7, 4]}"#;
const SAME: &str = r#"{"same_question": true, "differences": []}"#;
const DIFFERENT: &str = r#"{"same_question": false, "differences": ["gives away, not buys"]}"#;

/// The data section of T's last request, parsed back from its user turn.
fn data_section(fake: &FakeTransport) -> Value {
    let req = fake.last_request().unwrap();
    let user = serde_json::to_value(&req.messages[0]).unwrap();
    let text = user["content"][0]["text"].as_str().unwrap().to_owned();
    let start = text.find('{').unwrap();
    let end = text.rfind('}').unwrap();
    // The data message escapes `<`, `>` and `&` only; the JSON itself parses back.
    serde_json::from_str(&text[start..=end]).unwrap()
}

#[tokio::test]
async fn build_pipeline_caps_allow_both_serve_calls() {
    // Item 1: a valid build config with one T call (and one-byte request caps) still lets the
    // serve make its extraction and its equivalence call.
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut cfg = BuilderConfig::default();
    cfg.caps.max_target_calls = 1;
    cfg.caps.max_prompt_bytes = 1;
    cfg.caps.max_response_bytes = 1;
    cfg.validate().unwrap();
    let source = SourceCall::new(&client, REWORDED).unwrap();
    let budget = ServeBudget::new(roomy(), source, &client, &cfg).unwrap();
    fake.push_raw(t_reply(VALUES, "end_turn"));
    let values = crate::extract(&budget, &apples(), REWORDED).await.unwrap();
    let checked = check(&apples(), REWORDED, values.unwrap(), CAP).unwrap();
    assert!(!checked.fast_accept());
    fake.push_raw(t_reply(SAME, "end_turn"));
    let answered = checked.answer(json!({"answer": 11}).as_object().unwrap());
    let served = equivalence(&budget, answered.unwrap()).await.unwrap();
    assert_eq!(served.unwrap().answer(), &json!(11));
    assert_eq!(fake.calls(), 2, "two T requests");
}

#[tokio::test]
async fn equivalence_data_holds_the_user_question_and_pairs_each_value_with_its_description() {
    // Item 2 (tests M1).
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let budget = budget_for(&client, roomy(), REWORDED);
    fake.push_raw(t_reply(SAME, "end_turn"));
    let checked = reworded();
    judge(&budget, &checked).await.unwrap().unwrap();
    let data = data_section(&fake);
    assert_eq!(data["question"], json!(REWORDED));
    assert_eq!(data["rendered"], json!(checked.rendered()));
    assert_ne!(data["question"], data["rendered"]);
    assert_eq!(
        data["values"],
        json!([
            {"description": "p1", "value": 7},
            {"description": "p2", "value": 4},
        ])
    );
}

#[tokio::test]
async fn equivalence_cannot_authorize_another_question() {
    // Item 10: the verdict is T's on the answered question itself. Same operands, opposite
    // operation: T is asked about the subtraction question (not the addition one), says
    // different, and nothing is served.
    let gives = "If Tom starts with 7 apples and then gives away 4, how many does he have?";
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let answer = json!({"answer": 11});
    let answer = answer.as_object().unwrap();
    // The addition question is judged the same and served.
    let budget = budget_for(&client, roomy(), REWORDED);
    fake.push_raw(t_reply(SAME, "end_turn"));
    let answered = reworded().answer(answer).unwrap();
    assert!(equivalence(&budget, answered).await.unwrap().is_ok());
    // The subtraction question passes D3–D5 and D4 with the same values, but its own call
    // decides.
    let subtraction = check(&apples(), gives, outputs(&[json!(7), json!(4)]), CAP).unwrap();
    assert_eq!(subtraction.question(), gives);
    let budget = budget_for(&client, roomy(), gives);
    fake.push_raw(t_reply(DIFFERENT, "end_turn"));
    let r = equivalence(&budget, subtraction.answer(answer).unwrap()).await;
    assert_eq!(r.unwrap().unwrap_err().reason, Reason::NotEquivalent);
    assert_eq!(data_section(&fake)["question"], json!(gives));
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn cap_too_small_prevents_source_send() {
    // Item 8: the budget owns the priced S call; a refused budget leaves nothing to send, and
    // `SourceCall::send` is not public (a compile_fail doctest on `ServeBudget`).
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let client = paid_client(&fake, &dir, 100_000_000);
    let w = worst(&client, QUESTION);
    let source = SourceCall::new(&client, QUESTION).unwrap();
    let cap = MaxServeCost::new(MicroUsd(w.0 - 1)).unwrap();
    let r = ServeBudget::new(cap, source, &client, &BuilderConfig::default());
    assert!(matches!(r, Err(ServeError::CapTooSmall { .. })), "{r:?}");
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn a_blank_or_oversized_question_is_an_input_error_with_nothing_sent() {
    // Item 17 (tests m5).
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut cfg = BuilderConfig::default();
    cfg.max_query_bytes = 16;
    for question in [QUESTION, "  "] {
        let source = SourceCall::new(&client, QUESTION).unwrap();
        let budget = ServeBudget::new(roomy(), source, &client, &cfg).unwrap();
        let r = crate::extract(&budget, &apples(), question).await;
        assert!(matches!(r, Err(ServeError::Input { .. })), "{r:?}");
    }
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn an_equivalence_replay_miss_or_guard_refusal_is_an_error() {
    // Tests m8: E2's "not fallbacks" for the equivalence call.
    let dir = tempfile::tempdir().unwrap();
    let replay = Arc::new(LlmClient::replay(RoleConfigs::defaults(), dir.path()));
    let budget = budget_for(&replay, roomy(), REWORDED);
    let r = judge(&budget, &reworded()).await;
    assert!(
        matches!(
            r,
            Err(ServeError::Model {
                call: Call::Equivalence,
                ..
            })
        ),
        "{r:?}"
    );
    let fake = Arc::new(FakeTransport::new());
    let paid = paid_client(&fake, &dir, 1_000);
    let budget = budget_for(&paid, roomy(), REWORDED);
    fake.push_raw(t_reply(SAME, "end_turn"));
    let r = judge(&budget, &reworded()).await;
    assert!(
        matches!(
            r,
            Err(ServeError::Budget {
                call: Call::Equivalence,
                ..
            })
        ),
        "{r:?}"
    );
    assert_eq!(fake.calls(), 0);
}

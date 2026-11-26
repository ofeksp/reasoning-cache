//! 08e1 r4 cleanup (lead triage, round 2): the answer line, error texts, the escaped stop
//! reason and the S call bound to the budget's client.

use std::sync::Arc;

use arc_build::BuilderConfig;
use arc_llm::{FakeTransport, LlmClient, Role, RoleConfigs};

use super::calls::{QUESTION, ask_s, free_client, roomy, s_reply, worst};
use crate::{Call, MAX_STOP_REASON, ServeBudget, ServeError, SourceProblem, answer_line};

#[test]
fn rt2_an_empty_last_answer_line_does_not_resurrect_an_earlier_draft() {
    // Item 4 (manager's ruling): an empty last answer line means no answer line.
    assert_eq!(
        answer_line("The answer is 5.\nWait, recheck.\nThe answer is ."),
        None
    );
}

#[test]
fn r4_every_empty_form_of_the_last_answer_line_is_no_answer_line() {
    for last in [
        "The answer is.",
        "The answer is",
        "The answer is   ",
        "  The answer is . ",
    ] {
        let text = format!("The answer is 5.\n{last}");
        assert_eq!(answer_line(&text), None, "{last:?}");
    }
    // Not an answer line at all: the earlier line is still the last one.
    assert_eq!(
        answer_line("The answer is 5.\nThe answer isn't obvious."),
        Some("5")
    );
    assert_eq!(answer_line("The answer is 12 apples."), Some("12 apples"));
}

#[test]
fn r4_error_texts_name_the_call_and_the_pricing_problem() {
    // Item 5 (tests n6): the fixed texts no test checked.
    let shown = |call| {
        ServeError::Model {
            call,
            source: "down".into(),
        }
        .to_string()
    };
    assert_eq!(shown(Call::Extraction), "T's extraction: down");
    assert_eq!(shown(Call::Equivalence), "T's equivalence call: down");
    assert_eq!(shown(Call::Source), "S: down");
    let fake = Arc::new(FakeTransport::new());
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Source).model = "claude-unknown-9".to_owned();
    let client = Arc::new(LlmClient::fake(roles, Arc::clone(&fake)));
    let e = ServeBudget::new(roomy(), QUESTION, &client, &BuilderConfig::default()).unwrap_err();
    assert_eq!(
        e.to_string(),
        "S's worst case cannot be priced: its model is not in the guard's price table"
    );
}

#[tokio::test]
async fn r4_s_stop_reason_is_escaped_and_bounded_in_error_text() {
    // Item 6 (security, informational): the API's stop-reason text reaches no terminal raw.
    let evil = format!("x\u{1b}[31m\nforged line{}", "y".repeat(200));
    match ask_s(s_reply("The answer is 11.", &evil)).await.0 {
        Err(e @ ServeError::Source(SourceProblem::NotEndTurn { .. })) => {
            let shown = e.to_string();
            assert!(
                !shown.contains('\u{1b}') && !shown.contains('\n'),
                "{shown:?}"
            );
            assert!(shown.contains("x\\u{1b}[31m\\nforged line"), "{shown}");
            let ServeError::Source(SourceProblem::NotEndTurn { stop }) = e else {
                unreachable!()
            };
            assert!(stop.len() <= MAX_STOP_REASON, "{}", stop.len());
            assert!(stop.ends_with('y'), "cut at a whole escape: {stop}");
        }
        other => panic!("expected not end_turn, got {other:?}"),
    }
}

#[tokio::test]
async fn r4_the_s_call_is_built_from_and_sent_through_the_budget_client() {
    // Item 2 (rust m3): one client prices and sends S.
    let fake = Arc::new(FakeTransport::new());
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Source).model = "claude-haiku-5-5".to_owned();
    let client = Arc::new(LlmClient::fake(roles, Arc::clone(&fake)));
    let budget = ServeBudget::new(roomy(), QUESTION, &client, &BuilderConfig::default()).unwrap();
    assert_eq!(budget.source_request().model, "claude-haiku-5-5");
    assert_eq!(budget.source_worst(), worst(&client, QUESTION));
    assert_ne!(
        worst(&client, QUESTION),
        worst(&free_client(&fake), QUESTION),
        "the two S configs price differently"
    );
    let sent = budget.source_request().clone();
    fake.push_raw(s_reply("The answer is 11.", "end_turn"));
    budget.send_source().await.unwrap();
    assert_eq!(fake.last_request(), Some(sent));
}

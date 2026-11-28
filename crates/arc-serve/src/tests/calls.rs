//! 08e1: the serve's model calls on their own (spec 08e, "Split"): IS2's extraction at round 0
//! (test 2's request bytes, test 9's classification), T's equivalence call (test 5's verdicts,
//! E4's limits), S (E5, test 11) and the per-serve cap (E6, test 10's cap and share cases).

#![allow(
    clippy::needless_pass_by_value,
    clippy::type_complexity,
    reason = "test tables"
)]

use std::sync::Arc;
use std::time::Duration;

use arc_build::{BuildBudget, Builder, BuilderConfig, Kind, Shape};
use arc_llm::transport::TransportError;
use arc_llm::wire::{InputBlock, MessageRole, MessagesRequest};
use arc_llm::{
    BudgetConfig, BudgetGuard, FakeTransport, LlmClient, MicroUsd, PriceTable, Role, RoleConfigs,
};
use serde_json::{Value, json};

use super::{contract, entry, outputs};
use crate::check::Equivalence;
use crate::model::judge;
use crate::{Call, MaxServeCost, Reason, ServeBudget, ServeError, SourceProblem, check, extract};

const CAP: usize = 32 * 1024;
pub(super) const QUESTION: &str = "Tom has 7 apples and buys 4 more. How many apples does he have?";
pub(super) const REWORDED: &str =
    "If Tom starts with 7 apples and then buys 4, how many does he have?";

/// A reply of `model` with `content` blocks (JSON) and `stop`.
pub(super) fn reply_blocks(model: &str, content: Value, stop: &str) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": model,
        "content": content, "stop_reason": stop,
        "usage": {"input_tokens": 100, "output_tokens": 50},
    })
    .to_string()
}

/// T's reply with one text block.
pub(super) fn t_reply(text: &str, stop: &str) -> String {
    reply_blocks(
        "claude-haiku-5-5",
        json!([{"type": "text", "text": text}]),
        stop,
    )
}

/// S's reply with one text block.
pub(super) fn s_reply(text: &str, stop: &str) -> String {
    reply_blocks(
        "claude-opus-5-5",
        json!([{"type": "text", "text": text}]),
        stop,
    )
}

pub(super) fn free_client(fake: &Arc<FakeTransport>) -> Arc<LlmClient> {
    Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(fake)))
}

/// A paid client whose guard has `run_cap` micro-dollars, its ledger in `dir`.
pub(super) fn paid_client(
    fake: &Arc<FakeTransport>,
    dir: &tempfile::TempDir,
    run_cap: u64,
) -> Arc<LlmClient> {
    let ledger_path = dir.path().join("ledger.jsonl");
    let config = BudgetConfig {
        run_cap: MicroUsd(run_cap),
        monthly_cap: MicroUsd(100_000_000),
        run_id: format!("arc-serve-test:{}", ledger_path.display()),
        ledger_path,
        lock_timeout: Duration::from_secs(5),
    };
    let guard = BudgetGuard::for_tests(config).unwrap();
    Arc::new(LlmClient::fake_paid(
        RoleConfigs::defaults(),
        Arc::clone(fake),
        guard,
    ))
}

pub(super) fn apples() -> Arc<arc_build::EntryRecord> {
    let n = contract(Kind::Integer, Shape::Scalar, Some(0), None);
    entry(
        "Tom has {{1}} apples and buys {{2}} more. How many apples does he have?",
        vec![n.clone(), n],
    )
    .tested(vec![vec![json!(5), json!(3)]])
    .build()
}

/// The cap used where the cap is not under test: far above S's worst case.
pub(super) fn roomy() -> MaxServeCost {
    MaxServeCost::new(MicroUsd(5_000_000)).unwrap()
}

/// S's worst case for `question` under `client`'s S config, at the guard's prices.
pub(super) fn worst(client: &LlmClient, question: &str) -> MicroUsd {
    let call = crate::model::SourceCall::new(client, question).unwrap();
    PriceTable::bundled()
        .unwrap()
        .max_cost(call.request())
        .unwrap()
}

pub(super) fn budget_for(
    client: &Arc<LlmClient>,
    cap: MaxServeCost,
    question: &str,
) -> ServeBudget {
    ServeBudget::new(cap, question, client, &BuilderConfig::default()).unwrap()
}

fn t_request_text(req: &MessagesRequest) -> String {
    serde_json::to_string(req).unwrap()
}

// ---- E6: the per-serve cap ----

#[test]
fn max_serve_cost_defaults_to_fifty_cents_and_must_be_positive_and_finite() {
    assert_eq!(MaxServeCost::default().get(), MicroUsd(500_000));
    assert_eq!(
        MaxServeCost::from_usd(0.25).unwrap().get(),
        MicroUsd(250_000)
    );
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e-9] {
        assert!(
            matches!(
                MaxServeCost::from_usd(bad),
                Err(ServeError::InvalidCap { .. })
            ),
            "{bad}"
        );
    }
    assert!(MaxServeCost::new(MicroUsd::ZERO).is_err());
}

#[test]
fn the_default_cap_covers_s_worst_case_for_a_short_question() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let budget = ServeBudget::new(
        MaxServeCost::default(),
        QUESTION,
        &client,
        &BuilderConfig::default(),
    )
    .unwrap();
    assert_eq!(budget.source_worst(), worst(&client, QUESTION));
    assert_eq!(
        budget.cache_share(),
        MicroUsd(500_000).saturating_sub(budget.source_worst())
    );
}

#[test]
fn s_worst_case_above_the_cap_is_refused_before_any_call() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let w = worst(&client, QUESTION);
    let cap = MaxServeCost::new(MicroUsd(w.0 - 1)).unwrap();
    match ServeBudget::new(cap, QUESTION, &client, &BuilderConfig::default()) {
        Err(ServeError::CapTooSmall { worst, cap }) => {
            assert_eq!((worst, cap), (w, MicroUsd(w.0 - 1)));
        }
        other => panic!("expected CapTooSmall, got {other:?}"),
    }
    // Exactly the worst case fits, with nothing left for the cache path.
    let exact = MaxServeCost::new(w).unwrap();
    let budget = ServeBudget::new(exact, QUESTION, &client, &BuilderConfig::default()).unwrap();
    assert_eq!(budget.cache_share(), MicroUsd::ZERO);
    assert_eq!(fake.calls(), 0);
}

#[test]
fn an_unpriced_s_model_is_refused_before_any_call() {
    let fake = Arc::new(FakeTransport::new());
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Source).model = "claude-unknown-9".to_owned();
    let client = Arc::new(LlmClient::fake(roles, Arc::clone(&fake)));
    let r = ServeBudget::new(roomy(), QUESTION, &client, &BuilderConfig::default());
    assert!(matches!(r, Err(ServeError::Unpriced { .. })), "{r:?}");
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn a_cache_share_below_t_worst_case_is_cache_cap_with_no_call() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    // The share is 1 micro-dollar: T's extraction cannot fit.
    let cap = MaxServeCost::new(MicroUsd(worst(&client, QUESTION).0 + 1)).unwrap();
    let budget = budget_for(&client, cap, QUESTION);
    let r = extract(&budget, &apples(), QUESTION).await.unwrap();
    assert_eq!(r.unwrap_err(), Reason::CacheCap);
    // Nothing at all left: the same, still no call.
    let exact = MaxServeCost::new(worst(&client, QUESTION)).unwrap();
    let budget = budget_for(&client, exact, QUESTION);
    let r = extract(&budget, &apples(), QUESTION).await.unwrap();
    assert_eq!(r.unwrap_err(), Reason::CacheCap);
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn t_and_the_equivalence_call_share_the_cache_path_budget() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    // The share is exactly the larger of the two calls' reservations (since M5/13c the
    // equivalence prompt is the longer request).
    let probe = budget_for(&client, roomy(), REWORDED);
    let prices = PriceTable::bundled().unwrap();
    fake.push_raw(t_reply(r#"{"values": [7, 4]}"#, "end_turn"));
    extract(&probe, &apples(), REWORDED).await.unwrap().unwrap();
    let extraction = prices.max_cost(&fake.last_request().unwrap()).unwrap();
    fake.push_raw(t_reply(
        r#"{"same_question": true, "differences": []}"#,
        "end_turn",
    ));
    judge(&probe, &reworded()).await.unwrap().unwrap();
    let equivalence = prices.max_cost(&fake.last_request().unwrap()).unwrap();
    let one_call = extraction.max(equivalence);
    let cap = MaxServeCost::new(worst(&client, REWORDED).saturating_add(one_call)).unwrap();
    // Alone, the equivalence call fits in that share.
    let alone = budget_for(&client, cap, REWORDED);
    fake.push_raw(t_reply(
        r#"{"same_question": true, "differences": []}"#,
        "end_turn",
    ));
    judge(&alone, &reworded()).await.unwrap().unwrap();
    // After an extraction that used T's whole output allowance, it does not.
    let budget = budget_for(&client, cap, REWORDED);
    let max_tokens = RoleConfigs::defaults().get(Role::Target).max_tokens;
    fake.push_raw(
        json!({
            "id": "msg_test", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
            "content": [{"type": "text", "text": r#"{"values": [7, 4]}"#}], "stop_reason": "end_turn",
            "usage": {"input_tokens": 100, "output_tokens": max_tokens},
        })
        .to_string(),
    );
    let values = extract(&budget, &apples(), REWORDED)
        .await
        .unwrap()
        .unwrap();
    assert!(budget.cache_spent() > MicroUsd::ZERO);
    let checked = check(&apples(), REWORDED, values, CAP).unwrap();
    assert!(!checked.fast_accept());
    let calls = fake.calls();
    let r = judge(&budget, &checked).await.unwrap();
    assert_eq!(r.unwrap_err(), Reason::CacheCap);
    assert_eq!(fake.calls(), calls, "the equivalence call was not sent");
}

#[tokio::test]
async fn a_guard_refusal_of_s_is_a_budget_error() {
    let dir = crate::tests::private_tempdir();
    let fake = Arc::new(FakeTransport::new());
    // The guard's run cap is below S's worst case: the guard refuses S, nothing is sent.
    let client = paid_client(&fake, &dir, 1_000);
    // The per-serve cap admits S's worst case; the guard's run cap does not.
    let budget = ServeBudget::new(roomy(), QUESTION, &client, &BuilderConfig::default()).unwrap();
    fake.push_raw(s_reply("4 + 7 = 11. The answer is 11.", "end_turn"));
    match budget.send_source().await {
        Err(ServeError::Budget {
            call: Call::Source, ..
        }) => {}
        other => panic!("expected a budget error, got {other:?}"),
    }
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn a_guard_refusal_of_t_is_a_budget_error_not_a_fallback() {
    let dir = crate::tests::private_tempdir();
    let fake = Arc::new(FakeTransport::new());
    let client = paid_client(&fake, &dir, 1_000);
    let budget = budget_for(&client, roomy(), QUESTION);
    fake.push_raw(t_reply(r#"{"values": [7, 4]}"#, "end_turn"));
    match extract(&budget, &apples(), QUESTION).await {
        Err(ServeError::Budget {
            call: Call::Extraction,
            ..
        }) => {}
        other => panic!("expected a budget error, got {other:?}"),
    }
    assert_eq!(fake.calls(), 0);
}

// ---- IS2: extraction at round 0, no re-ask ----

#[tokio::test]
async fn serve_extraction_request_bytes_equal_stage2_round_zero() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let entry = apples();
    // Stage 2's round 0, under the build's config.
    let cfg = BuilderConfig::default();
    let build_budget = Arc::new(BuildBudget::new(&cfg).unwrap());
    let builder = Builder::new(Arc::clone(&client), cfg, build_budget).unwrap();
    fake.push_raw(t_reply(r#"{"values": [7, 4]}"#, "end_turn"));
    let stage2 = builder.extract_parameters(QUESTION, &entry.parameters, 0);
    stage2.await.unwrap().unwrap();
    let built = fake.last_request().unwrap();
    // The serve's.
    let budget = budget_for(&client, roomy(), QUESTION);
    fake.push_raw(t_reply(r#"{"values": [7, 4]}"#, "end_turn"));
    let values = extract(&budget, &entry, QUESTION).await.unwrap().unwrap();
    assert_eq!(values, outputs(&[json!(7), json!(4)]));
    let served = fake.last_request().unwrap();
    assert_eq!(t_request_text(&served), t_request_text(&built));
    assert_eq!(served.model, "claude-haiku-5-5");
}

#[tokio::test]
async fn an_invalid_extraction_is_never_re_asked() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let budget = budget_for(&client, roomy(), QUESTION);
    // One value for two parameters; a valid reply waits behind it and is never asked for.
    fake.push_raw(t_reply(r#"{"values": [7]}"#, "end_turn"));
    fake.push_raw(t_reply(r#"{"values": [7, 4]}"#, "end_turn"));
    let r = extract(&budget, &apples(), QUESTION).await.unwrap();
    assert_eq!(r.unwrap_err(), Reason::ExtractionInvalid);
    assert_eq!(fake.calls(), 1);
}

#[tokio::test]
async fn recorded_t_failures_fall_back_as_extraction_error() {
    let refusal = reply_blocks(
        "claude-haiku-5-5",
        json!([{"type": "text", "text": ""}]),
        "refusal",
    );
    let two_texts = reply_blocks(
        "claude-haiku-5-5",
        json!([{"type": "text", "text": "{\"values\": [7, 4]}"}, {"type": "text", "text": "x"}]),
        "end_turn",
    );
    for (what, reply) in [
        ("truncated", t_reply(r#"{"values": [7"#, "max_tokens")),
        ("refused", refusal),
        ("not json", t_reply("seven and four", "end_turn")),
        (
            "schema",
            t_reply(r#"{"values": [7, 4], "extra": 1}"#, "end_turn"),
        ),
        ("two text blocks", two_texts),
        (
            "stop sequence",
            t_reply(r#"{"values": [7, 4]}"#, "stop_sequence"),
        ),
    ] {
        let fake = Arc::new(FakeTransport::new());
        let client = free_client(&fake);
        let budget = budget_for(&client, roomy(), QUESTION);
        fake.push_raw(reply);
        let r = extract(&budget, &apples(), QUESTION).await;
        assert_eq!(r.unwrap().unwrap_err(), Reason::ExtractionError, "{what}");
        assert_eq!(fake.calls(), 1, "{what}");
    }
}

#[tokio::test]
async fn a_t_transport_error_is_an_error_not_a_fallback() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let budget = budget_for(&client, roomy(), QUESTION);
    fake.push_api_error(
        400,
        r#"{"type":"error","error":{"type":"invalid_request_error","message":"no"}}"#,
    );
    match extract(&budget, &apples(), QUESTION).await {
        Err(ServeError::Model {
            call: Call::Extraction,
            ..
        }) => {}
        other => panic!("expected a model error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_t_replay_miss_is_an_error_not_a_fallback() {
    let dir = crate::tests::private_tempdir();
    let client = Arc::new(LlmClient::replay(RoleConfigs::defaults(), dir.path()));
    let budget = budget_for(&client, roomy(), QUESTION);
    match extract(&budget, &apples(), QUESTION).await {
        Err(ServeError::Model {
            call: Call::Extraction,
            ..
        }) => {}
        other => panic!("expected a model error, got {other:?}"),
    }
}

// ---- E4: the equivalence call ----

/// A reworded question checked against [`apples`]: no fast accept, so T is asked.
pub(super) fn reworded() -> crate::Checked {
    let checked = check(&apples(), REWORDED, outputs(&[json!(7), json!(4)]), CAP).unwrap();
    assert!(!checked.fast_accept());
    checked
}

async fn verdict(reply: String) -> (Result<Equivalence, Reason>, Arc<FakeTransport>) {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let budget = budget_for(&client, roomy(), REWORDED);
    fake.push_raw(reply);
    let r = judge(&budget, &reworded()).await.unwrap();
    (r, fake)
}

/// The acceptance of [`reworded`] under T's verdict.
fn accepted(v: Result<Equivalence, Reason>) -> Result<(), Reason> {
    let checked = reworded();
    let answered = checked.answer(&json!({"answer": 11}).as_object().unwrap().clone());
    let verdict = v?;
    answered
        .unwrap()
        .accept(Some(verdict))
        .map(drop)
        .map_err(|f| f.reason)
}

#[tokio::test]
async fn only_same_with_no_differences_serves() {
    let (v, fake) = verdict(t_reply(
        r#"{"same_question": true, "differences": []}"#,
        "end_turn",
    ))
    .await;
    assert_eq!(accepted(v), Ok(()));
    // The request: T's role, the data section with each value beside its description.
    let req = fake.last_request().unwrap();
    assert_eq!(req.model, "claude-haiku-5-5");
    let text = t_request_text(&req);
    assert!(text.contains("untrusted-data"), "{text}");
    for part in [
        "\\\"question\\\"",
        "\\\"template\\\"",
        "\\\"values\\\"",
        "\\\"rendered\\\"",
        "\\\"description\\\":\\\"p1\\\"",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    assert!(req.output_config.is_some(), "a structured call");
    assert_eq!(req.messages.len(), 1);
    assert_eq!(req.messages[0].role, MessageRole::User);
}

/// M5/13 B1 (D72 b): T's equivalence request tells T that a renamed person (pronouns and
/// gendered words following the name) is no difference while every quantity keeps its person
/// or role, and keeps the guard: who does what (quantities or actions moved between people) is
/// a difference. Both rules sit in the system prompt, outside the data section.
#[tokio::test]
async fn the_equivalence_request_carries_the_name_rule_and_its_role_guard() {
    let (_, fake) = verdict(t_reply(
        r#"{"same_question": true, "differences": []}"#,
        "end_turn",
    ))
    .await;
    let req = fake.last_request().unwrap();
    let system = serde_json::to_string(&req.system).unwrap();
    for needle in [
        // The name rule.
        "Another name for a person, with the pronouns and gendered words that refer to that \
         person changed consistently with it, is not a difference",
        "provided every quantity and action still belongs to the same person or role as before",
        // The name must not be an input of the computation (review r1, Codex B2).
        "and the name itself does not enter the computation (its length or spelling)",
        // The role guard.
        "A change in who does what is a difference",
        "a quantity or an action moved from one person to another (who pays, gives, receives \
         or owns what) changes the question",
        // A person as the answer (Codex pre-ready r1; review r1 spec m2): a cached root may
        // return the seed's name, so a rename is a difference there.
        // Codex r2 B1 (spec B1 as amended): the answer may contain a name anywhere, a sentence
        // included, so one contiguous needle pins the whole rule.
        "When the question's unknown is a person or a name, or the answer may contain a name \
         (in a sentence, a value, a key or a label), any change of a name is a difference",
        // The two checks are still there.
        "Each value is exactly the quantity or name its description names",
        "ask for the same unknown",
    ] {
        assert!(system.contains(needle), "{needle} not in: {system}");
    }
    let user = serde_json::to_string(&req.messages).unwrap();
    assert!(
        !user.contains("who does what"),
        "the rule is not data: {user}"
    );
}

/// M5/13c C3 (D72 c): T's request explains where the rendering's fixed words come from and when
/// a pronoun or gendered word that differs between the question and the rendering is no
/// difference, with its guards; each point is one contiguous needle, so removing its sentence
/// fails here. The 13b rules above stay (that test is unchanged).
#[tokio::test]
async fn the_equivalence_request_carries_the_pronoun_rules() {
    let (_, fake) = verdict(t_reply(
        r#"{"same_question": true, "differences": []}"#,
        "end_turn",
    ))
    .await;
    let req = fake.last_request().unwrap();
    let system = serde_json::to_string(&req.system).unwrap();
    for needle in [
        // The name rule's consistency is read against the question.
        "That consistency is judged within the question, the user's own wording, not against \
         the rendering.",
        // C3 point 1: the template's fixed words are the original question's.
        "The template is the original question with its values replaced by numbered slots, so \
         its fixed words are the original question's: a pronoun or gendered word among them may \
         not match the gender of a name put in a slot.",
        "Only grammatical gender may mismatch this way: the fixed words still state who does \
         what, and that is compared as before.",
        // C3: a gendered word is only a word for the same person (review r1, security h1).
        "In these rules a gendered word means only a word that refers to the same person and \
         marks that person's gender (he/she, him/her, his/her, himself/herself, Mr/Ms), never a \
         noun that names another person or a group (son/daughter, husband/wife, boys/girls).",
        // C3 point 2: when a differing pronoun or gendered word is no difference; the same
        // person is judged by referent, never by place alone (review r1, security m1), and the
        // word must not enter the computation (review r1, Codex B4).
        "A pronoun or gendered word that differs between the question and the rendering is not \
         a difference only when all of these hold: it stands in the same place in both; it \
         replaces a pronoun or gendered word, not a name or a value; it refers to the same \
         person in both, judged by who it refers to and never by its place alone (in the \
         question from the question's own wording, in the rendering the person of the slot or \
         role that the template's word refers to); every quantity and action stays with the \
         same person or role; and the word itself does not enter the computation (its length \
         or spelling).",
        "A pronoun in one where the other has a name or a value, or the reverse, is compared by \
         check (2) as before.",
        // C3 point 3: who a pronoun refers to is part of the question, for a pronoun in either
        // text (review r1, security M1).
        "Who a pronoun refers to is part of the question: when a pronoun in the question or the \
         rendering refers to a different person than the corresponding word in the other, or \
         could refer to more than one person, that is a difference.",
        // C3 point 5: a template word whose referent the template and the descriptions do not
        // settle gets no gender-mismatch allowance; the rendering is read as it stands (review
        // r2, Codex r2 #1).
        "When the person that a pronoun or gendered word among the template's fixed words \
         refers to cannot be determined from the template and the slot descriptions alone (for \
         example two named people in slots, either of whom the word could stand for), the \
         allowance above for a word that does not match the gender of a name in a slot does \
         not apply to that word: any difference in it between the question and the rendering \
         is a difference, and the rendering's word is read as it stands.",
        // C3 point 4: the person-answer rule widened to pronouns (the 13b needle precedes it).
        "any change of a name is a difference; in those cases, and whenever the answer may be \
         a sentence or text that names or refers to a person, any change of a name, a \
         pronoun or a gendered word is a difference too.",
    ] {
        assert!(system.contains(needle), "{needle} not in: {system}");
    }
    // r1's positional reading of "the same person" is gone (review r1, security m1).
    assert!(
        !system.contains("the person named in the same place"),
        "{system}"
    );
    // The pronoun rules come before the person-answer rule, which overrides them, and the
    // reply instruction stays last.
    let pronoun = system
        .find("A pronoun or gendered word that differs")
        .unwrap();
    let person = system
        .find("When the question's unknown is a person")
        .unwrap();
    let undetermined = system
        .find("cannot be determined from the template")
        .unwrap();
    assert!(pronoun < undetermined && undetermined < person, "{system}");
    let reply = system.find("Reply with").unwrap();
    assert!(pronoun < person && person < reply, "{system}");
    let user = serde_json::to_string(&req.messages).unwrap();
    assert!(
        !user.contains("gendered word"),
        "the rule is not data: {user}"
    );
}

#[tokio::test]
async fn equivalence_verdicts_map_to_reasons() {
    let long = "x".repeat(257);
    let nine: Vec<String> = (0..9).map(|i| format!("d{i}")).collect();
    let big = "y".repeat(256);
    let many_big: Vec<&str> = std::iter::repeat_n(big.as_str(), 8).collect();
    let refusal = reply_blocks(
        "claude-haiku-5-5",
        json!([{"type": "text", "text": ""}]),
        "refusal",
    );
    let cases: Vec<(&str, String, Reason)> = vec![
        (
            "different",
            t_reply(
                r#"{"same_question": false, "differences": ["asks for more"]}"#,
                "end_turn",
            ),
            Reason::NotEquivalent,
        ),
        (
            "different, no reasons",
            t_reply(r#"{"same_question": false, "differences": []}"#, "end_turn"),
            Reason::NotEquivalent,
        ),
        (
            "eight differences at the limits",
            t_reply(
                &json!({"same_question": false, "differences": many_big}).to_string(),
                "end_turn",
            ),
            Reason::NotEquivalent,
        ),
        (
            "same with differences",
            t_reply(
                r#"{"same_question": true, "differences": ["minor"]}"#,
                "end_turn",
            ),
            Reason::EquivalenceUncertain,
        ),
        (
            "nine differences",
            t_reply(
                &json!({"same_question": false, "differences": nine}).to_string(),
                "end_turn",
            ),
            Reason::EquivalenceUncertain,
        ),
        (
            "a long difference",
            t_reply(
                &json!({"same_question": false, "differences": [long]}).to_string(),
                "end_turn",
            ),
            Reason::EquivalenceUncertain,
        ),
        (
            "reply over 4 KiB",
            t_reply(
                &format!(
                    r#"{{"same_question": true,{} "differences": []}}"#,
                    " ".repeat(4096)
                ),
                "end_turn",
            ),
            Reason::EquivalenceUncertain,
        ),
        (
            "truncated",
            t_reply(r#"{"same_question": tr"#, "max_tokens"),
            Reason::EquivalenceUncertain,
        ),
        ("refused", refusal, Reason::EquivalenceUncertain),
        (
            "not json",
            t_reply("yes, the same", "end_turn"),
            Reason::EquivalenceUncertain,
        ),
        (
            "missing field",
            t_reply(r#"{"same_question": true}"#, "end_turn"),
            Reason::EquivalenceUncertain,
        ),
        (
            "wrong type",
            t_reply(
                r#"{"same_question": "true", "differences": []}"#,
                "end_turn",
            ),
            Reason::EquivalenceUncertain,
        ),
    ];
    for (what, reply, reason) in cases {
        let (v, fake) = verdict(reply).await;
        assert_eq!(accepted(v), Err(reason), "{what}");
        assert_eq!(fake.calls(), 1, "{what}: never re-asked");
    }
}

#[tokio::test]
async fn an_equivalence_transport_error_is_an_error_not_a_fallback() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let budget = budget_for(&client, roomy(), REWORDED);
    fake.push_error(TransportError::Network {
        message: "down".to_owned(),
        sent: true,
    });
    match judge(&budget, &reworded()).await {
        Err(ServeError::Model {
            call: Call::Equivalence,
            ..
        }) => {}
        other => panic!("expected a model error, got {other:?}"),
    }
}

// ---- E5: S ----

pub(super) async fn ask_s(
    reply: String,
) -> (Result<crate::SourceAnswer, ServeError>, Arc<FakeTransport>) {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    fake.push_raw(reply);
    let r = budget_for(&client, roomy(), QUESTION).send_source().await;
    (r, fake)
}

#[tokio::test]
async fn s_answers_with_its_visible_text_and_last_answer_line() {
    let text = "Tom has 7.\nThe answer is 3.\nHe buys 4 more: 7 + 4 = 11.\nThe answer is 11.";
    let content = json!([
        {"type": "thinking", "thinking": "THINKING-SENTINEL", "signature": "sig"},
        {"type": "text", "text": text},
    ]);
    let (r, fake) = ask_s(reply_blocks("claude-opus-5-5", content, "end_turn")).await;
    let a = r.unwrap();
    assert_eq!(a.text, text);
    assert!(!a.text.contains("THINKING"));
    assert_eq!(a.answer.as_deref(), Some("11"));
    assert_eq!(a.model, "claude-opus-5-5");
    assert!(a.cost > MicroUsd::ZERO);
    // The request: S's config, the production system prompt, the question as the user turn.
    let req = fake.last_request().unwrap();
    assert_eq!(req.model, "claude-opus-5-5");
    assert!(
        req.output_config.is_none_or(|c| c.format.is_none()),
        "no schema"
    );
    let system = serde_json::to_string(&req.system).unwrap();
    assert!(system.contains("The answer is"), "{system}");
    assert_eq!(req.messages.len(), 1);
    assert!(
        matches!(&req.messages[0].content[..], [InputBlock::Text { text, .. }] if text == QUESTION),
        "{:?}",
        req.messages[0].content
    );
}

#[test]
fn the_answer_line_rules() {
    use crate::model::answer_line;
    assert_eq!(answer_line("The answer is 36."), Some("36"));
    assert_eq!(answer_line("The answer is 36"), Some("36"));
    assert_eq!(answer_line("x\nThe answer is $2.50.\n\n"), Some("$2.50"));
    assert_eq!(
        answer_line("The answer is 1.\nno answer line after"),
        Some("1")
    );
    assert_eq!(answer_line("I think the answer is 4."), None);
    assert_eq!(answer_line("The answer is ."), None);
    assert_eq!(answer_line("no line"), None);
    let long = format!("The answer is {}.", "9".repeat(257));
    assert_eq!(answer_line(&long), None);
    let fits = format!("The answer is {}.", "9".repeat(256));
    assert_eq!(answer_line(&fits).map(str::len), Some(256));
    // Lead ruling (r3, item 13): an over-long X on the last matching line means no answer
    // line; an earlier draft is never used instead.
    assert_eq!(answer_line(&format!("The answer is 5.\n{long}")), None);
}

#[tokio::test]
async fn an_s_answer_without_an_answer_line_is_still_served() {
    let (r, _) = ask_s(s_reply("It depends on the apples.", "end_turn")).await;
    let a = r.unwrap();
    assert_eq!(a.answer, None);
    assert_eq!(a.text, "It depends on the apples.");
}

#[tokio::test]
async fn s_failures_are_errors() {
    let refusal = reply_blocks(
        "claude-opus-5-5",
        json!([{"type": "text", "text": "no"}]),
        "refusal",
    );
    let big = "z".repeat(64 * 1024 + 1);
    let thinking_only = reply_blocks(
        "claude-opus-5-5",
        json!([{"type": "thinking", "thinking": "The answer is 11.", "signature": "s"}]),
        "end_turn",
    );
    let cases: Vec<(&str, String, fn(&SourceProblem) -> bool)> = vec![
        ("truncated", s_reply("7 + 4 =", "max_tokens"), |p| {
            matches!(p, SourceProblem::Truncated)
        }),
        ("refused", refusal, |p| matches!(p, SourceProblem::Refused)),
        ("empty", s_reply(" \n ", "end_turn"), |p| {
            matches!(p, SourceProblem::Empty)
        }),
        ("thinking only", thinking_only, |p| {
            matches!(p, SourceProblem::Empty)
        }),
        ("oversized", s_reply(&big, "end_turn"), |p| {
            matches!(p, SourceProblem::TooLarge { .. })
        }),
        (
            "stop sequence",
            s_reply("The answer is 11.", "stop_sequence"),
            |p| matches!(p, SourceProblem::NotEndTurn { .. }),
        ),
    ];
    for (what, reply, want) in cases {
        match ask_s(reply).await.0 {
            Err(ServeError::Source(p)) => assert!(want(&p), "{what}: {p:?}"),
            other => panic!("{what}: expected an S error, got {other:?}"),
        }
    }
    // A transport error is a model error of S.
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    fake.push_error(TransportError::Network {
        message: "down".to_owned(),
        sent: true,
    });
    let r = budget_for(&client, roomy(), QUESTION).send_source().await;
    assert!(
        matches!(
            r,
            Err(ServeError::Model {
                call: Call::Source,
                ..
            })
        ),
        "{r:?}"
    );
}

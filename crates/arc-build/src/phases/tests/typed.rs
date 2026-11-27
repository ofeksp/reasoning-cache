//! M5/08b: typed Phase 3 (D67 a), through B's real structured reply path.

use super::*;
use crate::artifacts::{Condition, Kind, Relation, Shape};

/// Phase 3 with `bad` (PARAMS changed by `edit`) first and PARAMS second: the second is
/// accepted, and the problems the re-ask carried are returned (D37: re-asked, one call each).
async fn phase3_reask(edit: impl FnOnce(&mut Value)) -> Vec<String> {
    let mut bad: Value = serde_json::from_str(PARAMS).unwrap();
    edit(&mut bad);
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&bad.to_string(), PARAMS]);
    let got = builder(&fake, retries(1))
        .recognize_parameters(QUERY, &iso(), &decomp())
        .await;
    assert_eq!(got.unwrap(), typed());
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 2);
    reask_problems(&texts(&reqs[1]).remove(2).1)
}

#[track_caller]
fn one_reask(problems: &[String], needle: &str) {
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains(needle),
        "{problems:?} lacks {needle:?}"
    );
}

/// B1: the contracts come back typed (kind, shape, bounds, conditions, answer); a name outside
/// a closed list is re-asked by the host, naming the allowed ones (the schema has no `enum`:
/// D61's checker refuses it).
#[tokio::test]
async fn phase3_accepts_integer_kind_and_rejects_unknown_kind() {
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[PARAMS]);
    let (_, c) = builder(&fake, retries(0))
        .recognize_parameters(QUERY, &iso(), &decomp())
        .await
        .unwrap();
    assert_eq!(c.parameters[0].kind, Kind::Integer);
    assert_eq!(c.parameters[0].shape, Shape::Scalar);
    assert_eq!(c.parameters[0].min, Some(0.into()));
    assert_eq!(c.parameters[0].max, None);
    assert_eq!(c.answer.kind, Kind::Integer);
    assert!(c.conditions.is_empty() && !c.other_conditions);
    let schema = serde_json::to_string(&fake.requests()[0].format()).unwrap();
    assert!(!schema.contains("enum"), "{schema}");

    let problems = phase3_reask(|r| r["parameters"][0]["kind"] = json!("whole")).await;
    one_reask(
        &problems,
        "parameter {{1}} kind \"whole\" is not one of: integer, number, money, percent, text, \
         boolean",
    );
    let problems = phase3_reask(|r| r["parameters"][1]["shape"] = json!("matrix")).await;
    one_reask(&problems, "parameter {{2}} shape \"matrix\" is not one of");
    let problems = phase3_reask(|r| r["answer"]["kind"] = json!("count")).await;
    one_reask(&problems, "the answer kind \"count\" is not one of");
    let problems = phase3_reask(|r| {
        r["conditions"] = json!([{"name": "less_than", "first": 1, "second": 2}]);
    })
    .await;
    one_reask(
        &problems,
        "condition 1 name \"less_than\" is not one of: integral_product, integral_quotient, \
         at_most",
    );
}

/// B1 (Codex M1): a table parameter stays one parameter with one contract (`shape: table`,
/// the kind of every cell); the same table declared `scalar`, or with a cell out of bounds, is
/// re-asked.
#[tokio::test]
async fn phase3_table_parameter_survives_typed_contract() {
    let mut reply: Value = serde_json::from_str(PARAMS).unwrap();
    reply["parameters"][0]["value"] = json!([[1, 2], [3, 4]]);
    reply["parameters"][0]["shape"] = json!("table");
    let fake = Arc::new(FakeTransport::new());
    let reply = reply.to_string();
    script(&fake, &[&reply]);
    let (p, c) = builder(&fake, retries(0))
        .recognize_parameters(&seed_of(&reply), &iso(), &decomp())
        .await
        .unwrap();
    assert_eq!(p.parameters[0].value, json!([[1, 2], [3, 4]]));
    assert_eq!(c.parameters[0].shape, Shape::Table);
    assert_eq!(c.parameters[0].kind, Kind::Integer);
    let problems = phase3_reask(|r| r["parameters"][0]["value"] = json!([[1, 2], [3, 4]])).await;
    one_reask(&problems, "parameter {{1}} is not a scalar");
    let problems = phase3_reask(|r| {
        r["parameters"][0]["value"] = json!([[1, 2], [3, -4]]);
        r["parameters"][0]["shape"] = json!("table");
    })
    .await;
    one_reask(
        &problems,
        "parameter {{1}}[1][1] is \"-4\", below the minimum 0",
    );
}

type Edit = Box<dyn FnOnce(&mut Value)>;

/// B2, one refusal at a time, each through the structured reply path and re-asked.
#[tokio::test]
#[allow(clippy::too_many_lines, reason = "one case per rule")]
async fn phase3_reasks_each_contract_rule() {
    let text = |r: &mut Value, k: usize, value: Value| {
        r["parameters"][k]["kind"] = json!("text");
        r["parameters"][k]["min"] = json!(null);
        r["parameters"][k]["value"] = value;
    };
    let cases: Vec<(Edit, &str)> = vec![
        (
            Box::new(|r| r["parameters"][0]["min"] = json!(5)),
            "seed value: parameter {{1}} is \"3\", below the minimum 5",
        ),
        (
            Box::new(|r| r["parameters"][1]["max"] = json!(3)),
            "seed value: parameter {{2}} is \"4\", above the maximum 3",
        ),
        (
            Box::new(|r| r["parameters"][1]["value"] = json!(2.5)),
            "seed value: parameter {{2}} is \"2.5\", not an integer within ±2^53",
        ),
        (
            Box::new(|r| r["parameters"][1]["value"] = json!(9_007_199_254_740_993_u64)),
            "not an integer within ±2^53",
        ),
        (
            Box::new(|r| {
                r["parameters"][0]["kind"] = json!("text");
                r["parameters"][0]["value"] = json!("three");
            }),
            "parameter {{1}} has min, but kind text has no bounds",
        ),
        (
            Box::new(|r| r["parameters"][0]["max"] = json!(-1)),
            "parameter {{1}} min 0 is greater than its max -1",
        ),
        (
            Box::new(move |r| text(r, 0, json!("x".repeat(257)))),
            "is 257 bytes, over 256",
        ),
        (
            Box::new(move |r| text(r, 0, json!("a {{2}}"))),
            "contains \"{{\"",
        ),
        (
            Box::new(|r| {
                r["parameters"][0]["shape"] = json!("list");
                r["parameters"][0]["value"] = json!(vec![1; 65]);
            }),
            "parameter {{1}} has 65 elements, outside 1..=64",
        ),
        (
            Box::new(|r| {
                r["conditions"] = json!([{"name": "at_most", "first": 1, "second": 3}]);
            }),
            "condition 1 at_most({{1}}, {{3}}) names slot {{3}}, outside 1..=2",
        ),
        (
            Box::new(move |r| {
                text(r, 1, json!("four"));
                r["conditions"] = json!([{"name": "at_most", "first": 1, "second": 2}]);
            }),
            "names slot {{2}}, which is not a numeric scalar",
        ),
        (
            Box::new(|r| {
                r["conditions"] = json!([{"name": "at_most", "first": 1.5, "second": 2}]);
            }),
            "condition 1 slot 1.5 is not a slot number",
        ),
        (
            Box::new(|r| r["answer"]["min"] = json!(9)),
            "the answer contract does not fit Phase 1's expected output \"7\"",
        ),
        (
            Box::new(|r| r["answer"]["kind"] = json!("boolean")),
            "the answer has min, but kind boolean has no bounds",
        ),
        (
            // Codex M2: exact, beyond 2^53.
            Box::new(|r| {
                r["parameters"][0]["min"] = json!(9_007_199_254_740_993_u64);
                r["parameters"][0]["max"] = json!(9_007_199_254_740_992_u64);
            }),
            "min 9007199254740993 is greater than its max 9007199254740992",
        ),
        (
            Box::new(|r| {
                r["parameters"][0]["shape"] = json!("record");
                r["parameters"][0]["value"] = json!([{"name": "{{2}}", "value": 3}]);
            }),
            "has a field name that contains",
        ),
        (
            Box::new(|r| {
                let c = json!({"name": "at_most", "first": 1, "second": 2});
                r["conditions"] = json!(vec![c; 17]);
            }),
            "there are 17 conditions, more than the cap of 16",
        ),
        (
            Box::new(|r| {
                r["parameters"][0]["kind"] = json!("mixed");
                r["parameters"][0]["min"] = json!(null);
            }),
            "kind mixed, which is only for a list, table or record",
        ),
    ];
    for (edit, needle) in cases {
        let problems = phase3_reask(edit).await;
        one_reask(&problems, needle);
    }
}

/// B2: a condition the seed values break is re-asked; one they meet is kept.
#[tokio::test]
async fn phase3_reasks_a_condition_the_seed_breaks() {
    let problems = phase3_reask(|r| {
        r["conditions"] = json!([{"name": "at_most", "first": 2, "second": 1}]);
    })
    .await;
    one_reask(
        &problems,
        "seed value: the values break condition 1 at_most({{2}}, {{1}})",
    );
    let mut reply: Value = serde_json::from_str(PARAMS).unwrap();
    reply["conditions"] = json!([{"name": "at_most", "first": 1, "second": 2}]);
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&reply.to_string()]);
    let (_, c) = builder(&fake, retries(0))
        .recognize_parameters(QUERY, &iso(), &decomp())
        .await
        .unwrap();
    let at_most = Condition {
        relation: Relation::AtMost,
        first: 1,
        second: 2,
    };
    assert_eq!(c.conditions, [at_most]);
    // Codex M6: a slot number spelled 1.0 is slot 1, accepted in one call.
    reply["conditions"] = json!([{"name": "at_most", "first": 1.0, "second": 2}]);
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&reply.to_string()]);
    let (_, c) = builder(&fake, retries(0))
        .recognize_parameters(QUERY, &iso(), &decomp())
        .await
        .unwrap();
    assert_eq!(c.conditions, [at_most]);
    assert_eq!(fake.calls(), 1);
}

/// B2: an answer contract that Phase 1's expected output breaks (a whole-number answer for
/// "3.5 apples") is re-asked, and after the retries the phase fails as today; a number answer
/// fits.
#[tokio::test]
async fn phase3_reasks_an_answer_contract_the_expected_output_breaks() {
    let half = Isolation {
        input: iso().input,
        expected_output: "3.5 apples".into(),
    };
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[PARAMS, PARAMS]);
    let err = builder(&fake, retries(1))
        .recognize_parameters(QUERY, &half, &decomp())
        .await
        .unwrap_err();
    invalid(
        err,
        Phase::Parameters,
        2,
        "its number 3.5 breaks the answer's kind or bounds",
    );
    let mut number: Value = serde_json::from_str(PARAMS).unwrap();
    number["answer"]["kind"] = json!("number");
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&number.to_string()]);
    let (_, c) = builder(&fake, retries(0))
        .recognize_parameters(QUERY, &half, &decomp())
        .await
        .unwrap();
    assert_eq!(c.answer.kind, Kind::Number);
}

/// B1, B2: the prompt states the closed names and the percent and money conventions.
#[tokio::test]
async fn phase3_prompt_states_kinds_and_conventions() {
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[PARAMS]);
    builder(&fake, retries(0))
        .recognize_parameters(QUERY, &iso(), &decomp())
        .await
        .unwrap();
    let system = system_text(&fake.requests()[0]);
    for needle in [
        "\"money\" (in currency units: 2.5 for \"$2.50\")",
        "\"percent\" (the number before %: 25 for \"25%\")",
        "\"integral_product\"",
        "\"integral_quotient\"",
        "\"at_most\"",
        "\"other_conditions\" (boolean): true when a valid_range states any restriction, on one \
         parameter or between several",
        "(e.g. \"a multiple of 5\")",
        "A percent slot counts as its value / 100",
        "\"mixed\" for a list, table or record",
        "At most 16",
    ] {
        assert!(system.contains(needle), "{needle:?} not in {system}");
    }
}

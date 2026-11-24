//! M5/04 A9 (D62): the public T-extraction entry and the read-only reply schemas.

use super::*;
use arc_llm::JsonSchema;

/// Stage 2's specs of [`root_analysis`], built as `validate_root` builds them.
fn stage2_specs() -> Vec<ParameterSpec> {
    (root_analysis().parameters.parameters.iter())
        .map(|p| ParameterSpec {
            description: p.description.clone(),
            format_example: p.format_example.clone(),
            valid_range: validate::canonical_range(&p.valid_range).to_owned(),
        })
        .collect()
}

fn bytes(reqs: &[MessagesRequest]) -> Vec<Vec<u8>> {
    reqs.iter()
        .map(|r| serde_json::to_vec(r).unwrap())
        .collect()
}

/// The entry sends Stage 2's requests byte for byte for the same inputs and rounds, re-asks
/// included, and returns the values Stage 2 runs the root on.
#[tokio::test]
async fn extract_parameters_sends_stage2_requests() {
    let ok = extracted(10, 0.5);
    let missing = json!({"values": [24]}).to_string();
    let t = [missing.as_str(), &ok, &ok];
    let o = validate(&t, &[PASS; 3], cfg(2, 2), &env()).await;
    passed(o.result);
    assert_eq!(o.t.len(), 3, "round 0 re-asked once, round 1");

    let fake = Arc::new(FakeTransport::new());
    script(&fake, &t);
    let b = builder_with(&fake, RoleConfigs::defaults(), cfg(2, 2));
    let specs = stage2_specs();
    let mut values = Vec::new();
    for round in 0..2 {
        let got = b.extract_parameters(QUERY, &specs, round).await.unwrap();
        values.push(got.unwrap());
    }
    assert_eq!(bytes(&fake.requests()), bytes(&o.t));
    let want: Outputs = [(MORNING, json!(10)), (FRACTION, json!(0.5))]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    assert_eq!(values, [want.clone(), want]);
}

/// A reply still invalid after its retries is `Ok(Err(problems))`, as in Stage 2; a model
/// error keeps its `PhaseError`.
#[tokio::test]
async fn extract_parameters_reports_invalid_and_errors() {
    let missing = json!({"values": [24]}).to_string();
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&missing, &missing]);
    let b = builder_with(&fake, RoleConfigs::defaults(), cfg(1, 1));
    let got = b.extract_parameters(QUERY, &stage2_specs(), 0).await;
    let problems = got.unwrap().unwrap_err();
    assert!(
        problems[0].starts_with("there are 1 values"),
        "{problems:?}"
    );
    assert_eq!(fake.calls(), 2);

    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(body(&missing, "max_tokens"));
    let b = builder_with(&fake, RoleConfigs::defaults(), cfg(1, 1));
    let got = b.extract_parameters(QUERY, &stage2_specs(), 0).await;
    match got {
        Err(RootError::Model { source }) => assert!(
            matches!(*source, PhaseError::Truncated { .. }),
            "{source:?}"
        ),
        other => panic!("expected a model error, got {other:?}"),
    }
}

/// The read-only schemas are the ones the phases, T and J send.
#[tokio::test]
async fn reply_schemas_are_the_sent_ones() {
    let o = validate(&[&phase3_reply()], &[PASS; 2], cfg(1, 0), &env()).await;
    let fake = Arc::new(FakeTransport::new());
    let b = builder_with(&fake, RoleConfigs::defaults(), cfg(1, 0));
    let j = judge_with(&b, &fake, cfg(1, 0));
    let format = |r: &MessagesRequest| serde_json::to_value(r.format().unwrap()).unwrap();
    let wrapped = |s: &JsonSchema| json!({"type": "json_schema", "schema": s});
    let t = b.reply_schema(Phase::Extraction { round: 3 }).unwrap();
    assert_eq!(format(&o.t[0]), wrapped(t));
    assert_eq!(format(&o.j[0]), wrapped(j.reply_schema()));
    let s = b.schemas();
    let expected = [
        (Phase::Isolation, &s.isolation),
        (Phase::Decomposition, &s.decomposition),
        (Phase::Parameters, &s.parameters),
        (Phase::Planning, &s.plan),
    ];
    for (phase, schema) in expected {
        assert_eq!(b.reply_schema(phase), Some(schema), "{phase}");
    }
    for phase in [
        Phase::Judge { member: None },
        Phase::Implementation,
        Phase::Primitive { stage: None },
    ] {
        assert_eq!(b.reply_schema(phase), None, "{phase}");
    }
}

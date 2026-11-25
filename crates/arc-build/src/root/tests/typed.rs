//! M5/08b (D67 a): Stage 2 checks T's values against Phase 3's contracts before the root
//! runs (B4), and builds T's specs with the one `From<&Parameter>` mapping (B3).

use super::*;
use crate::artifacts::{Condition, Relation};

/// B4: a T value that breaks its contract fails the round before dispatch: no root run (only
/// Stage 1's J call), no re-ask of T although retries are allowed, the problem names the slot,
/// and the failure keeps T's values.
#[tokio::test]
async fn stage2_fails_a_round_whose_t_value_breaks_the_contract() {
    let cases = [
        (
            extracted(-3, 0.5),
            "parameter {{1}} is \"-3\", below the minimum 0",
        ),
        (
            extracted(2.5, 0.5),
            "parameter {{1}} is \"2.5\", not an integer within ±2^53",
        ),
        (
            extracted("twenty", 0.5),
            "parameter {{1}} is \"\\\"twenty\\\"\", not of kind integer",
        ),
        (
            extracted(9_007_199_254_740_993_u64, 0.5),
            "not an integer within ±2^53",
        ),
        (
            extracted(24, -0.5),
            "parameter {{2}} is \"-0.5\", below the minimum 0",
        ),
    ];
    for (t, needle) in cases {
        let o = validate(&[&t], &[PASS], cfg(3, 2), &env()).await;
        let f = failed(o.result);
        assert_eq!(f.stage, RootStage::Extraction { round: 0 }, "{needle}");
        let RootFailReason::ExtractionInvalid { problems } = &f.reason else {
            panic!("expected ExtractionInvalid, got {:?}", f.reason)
        };
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains(needle),
            "{problems:?} lacks {needle:?}"
        );
        assert!(f.extracted.is_some(), "{needle}");
        assert_eq!(
            (o.t.len(), o.j.len()),
            (1, 1),
            "{needle}: no re-ask, no run"
        );
    }
}

/// B4 (Codex B4): a listed condition T's values break (40 apples × 0.33 is not whole) fails
/// the round before the root runs; values that meet it pass.
#[tokio::test]
async fn stage2_fails_a_round_whose_values_break_a_condition() {
    let mut case = Case::default();
    case.analysis.contracts.conditions = vec![Condition {
        relation: Relation::IntegralProduct,
        first: 1,
        second: 2,
    }];
    let t = extracted(40, 0.33);
    let o = validate_case(&case, &[&t], &[PASS], cfg(1, 0), &env()).await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Extraction { round: 0 });
    let RootFailReason::ExtractionInvalid { problems } = &f.reason else {
        panic!("expected ExtractionInvalid, got {:?}", f.reason)
    };
    assert_eq!(
        problems,
        &["the values break condition 1 integral_product({{1}}, {{2}})"]
    );
    assert_eq!((o.t.len(), o.j.len()), (1, 1));
    let t = phase3_reply();
    let o = validate_case(&case, &[&t], &[PASS], cfg(1, 0), &env()).await;
    passed(o.result);
}

/// B2 at root validation: an analysis whose contracts break Phase 3's rules is a caller
/// error, refused before any call.
#[tokio::test]
async fn contracts_phase3_would_refuse_are_invalid_input() {
    let mut case = Case::default();
    case.analysis.contracts.parameters[0].min = Some(30.into());
    let o = validate_case(&case, &[], &[], cfg(1, 0), &env()).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => assert!(
            problems.iter().any(|p| p.contains("below the minimum 30")),
            "{problems:?}"
        ),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

/// B3: the one mapping keeps the description and format example, canonicalises the range
/// (D57 h) and drops the value; Stage 2's request carries exactly those specs.
#[test]
fn parameter_spec_from_a_phase3_parameter() {
    let mut a = root_analysis();
    a.parameters.parameters[1].valid_range = " \n".into();
    let specs: Vec<ParameterSpec> = a.parameters.parameters.iter().map(Into::into).collect();
    assert_eq!(
        specs,
        [
            spec(MORNING, "3"),
            ParameterSpec {
                valid_range: String::new(),
                ..spec(FRACTION, "0.5")
            },
        ]
    );
    let json = serde_json::to_value(&specs).unwrap();
    assert!(json[0].get("value").is_none(), "{json}");
}

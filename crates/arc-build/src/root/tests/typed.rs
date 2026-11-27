//! M5/08b (D67 a): Stage 2 checks T's values against Phase 3's contracts before the root
//! runs (B4), and builds T's specs with the one `From<&Parameter>` mapping (B3).

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::artifacts::{Condition, Relation};
use crate::validate::contract::ViolationKind;

/// An `lm` primitive that counts its calls: `root_lm_rs` calls it once per dispatch whose
/// morning amount is not 24, so the count is the number of such guest runs (Codex m7).
#[derive(Debug, Default)]
struct Counting(AtomicUsize);

impl arc_host::Primitives for Counting {
    fn lm(&self, _prompt: &str) -> Result<String, arc_host::PrimitiveError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok("yes".to_owned())
    }
    fn extract(&self, text: &str, d: &str) -> Result<String, arc_host::PrimitiveError> {
        arc_host::NoPrimitives.extract(text, d)
    }
    fn smart_convert_fallback(
        &self,
        value: &Value,
        target: &str,
    ) -> Result<String, arc_host::PrimitiveError> {
        arc_host::NoPrimitives.smart_convert_fallback(value, target)
    }
    fn invoke_tool(&self, name: &str, args: &Value) -> Result<String, arc_host::PrimitiveError> {
        arc_host::NoPrimitives.invoke_tool(name, args)
    }
}

/// The library with `root_lm_rs` as the root and a counting `lm`, and the seed case with the
/// morning amount 26 (so Stage 1's run calls `lm` once).
fn counted() -> (Env, Arc<Counting>, Case<'static>) {
    let host = HostConfig::default();
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(256).unwrap());
    let root = crate::test_support::root_lm_rs();
    let count = Arc::new(Counting::default());
    let env = crate::test_support::env_primitives(
        &host,
        &host,
        embedder,
        &[
            (MULTIPLY_DESC, MULTIPLY_RS, &[], &[]),
            (ADD_DESC, ADD_RS, &[], &[]),
            (ROOT_DESC, &root, &[], &[TOTAL]),
        ],
        Arc::clone(&count) as Arc<dyn arc_host::Primitives>,
    );
    let mut case = Case::default();
    case.analysis.parameters.parameters[0].value = json!(26);
    // The query this seed gives back (D68 d), leaked so the case can be returned.
    case.query = Box::leak(seed_query(&case.analysis).into_boxed_str());
    (env, count, case)
}

/// The violations of a `ContractBroken` failure at `round`.
#[track_caller]
fn broken(f: &RootFailure, round: u8) -> &[Violation] {
    assert_eq!(f.stage, RootStage::Extraction { round });
    let RootFailReason::ContractBroken { violations } = &f.reason else {
        panic!("expected ContractBroken, got {:?}", f.reason)
    };
    violations
}

/// B4: a T value that breaks its contract fails the round before dispatch: the guest runs only
/// for Stage 1 (counted), T is not re-asked although retries are allowed, J only judges Stage
/// 1, the violation names the slot and its kind, and the failure keeps T's values.
#[tokio::test]
async fn stage2_fails_a_round_whose_t_value_breaks_the_contract() {
    let cases = [
        (
            extracted(-3, 0.5),
            ViolationKind::Range,
            "parameter {{1}} is \"-3\", below the minimum 0",
        ),
        (
            extracted(2.5, 0.5),
            ViolationKind::Type,
            "parameter {{1}} is \"2.5\", not an integer",
        ),
        (
            extracted("twenty", 0.5),
            ViolationKind::Type,
            "not of kind integer",
        ),
        (
            extracted(9_007_199_254_740_993_u64, 0.5),
            ViolationKind::Type,
            "not an integer within ±2^53",
        ),
        (
            extracted(25, -0.5),
            ViolationKind::Range,
            "parameter {{2}} is \"-0.5\", below the minimum 0",
        ),
    ];
    for (t, kind, needle) in cases {
        let (env, count, case) = counted();
        let o = validate_case(&case, &[&t], &[PASS], cfg(3, 2), &env).await;
        let f = failed(o.result);
        let v = broken(&f, 0);
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(v[0].kind, kind, "{needle}");
        assert!(v[0].message.contains(needle), "{v:?} lacks {needle:?}");
        assert!(f.extracted.is_some(), "{needle}");
        assert_eq!((o.t.len(), o.j.len()), (1, 1), "{needle}: no re-ask");
        assert_eq!(
            count.0.load(Ordering::SeqCst),
            1,
            "{needle}: only Stage 1 ran"
        );
    }
}

/// Tests m4: the check runs in every round: round 0 passes (the guest runs), round 1 breaks
/// the contract and fails before its dispatch.
#[tokio::test]
async fn stage2_checks_the_contract_in_a_later_round() {
    let (env, count, case) = counted();
    let (ok, bad) = (extracted(26, 0.5), extracted(-3, 0.5));
    let o = validate_case(&case, &[&ok, &bad], &[PASS, PASS], cfg(2, 0), &env).await;
    let f = failed(o.result);
    assert_eq!(broken(&f, 1)[0].kind, ViolationKind::Range);
    assert_eq!(o.t.len(), 2);
    assert_eq!(
        count.0.load(Ordering::SeqCst),
        2,
        "Stage 1 and round 0 only"
    );
}

/// B4 (Codex B4, Codex blocker 1): a listed condition T's values break fails the round before
/// the root runs: 40 apples × 0.33, and 1000000001 ÷ 2 (exactly 500000000.5, which a
/// relative tolerance passed); values that meet it pass.
#[tokio::test]
async fn stage2_fails_a_round_whose_values_break_a_condition() {
    for (relation, t) in [
        (Relation::IntegralProduct, extracted(40, 0.33)),
        (Relation::IntegralQuotient, extracted(1_000_000_001_u64, 2)),
    ] {
        let (env, count, mut case) = counted();
        let condition = Condition {
            relation,
            first: 1,
            second: 2,
        };
        case.analysis.contracts.conditions = vec![condition];
        case.analysis.parameters.parameters[1].value = json!(2);
        let query = seed_query(&case.analysis);
        case.query = &query;
        let o = validate_case(&case, &[&t], &[PASS], cfg(1, 0), &env).await;
        let f = failed(o.result);
        let v = broken(&f, 0);
        let name = relation.name();
        let want = format!("the values break condition 1 {name}({{{{1}}}}, {{{{2}}}})");
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(
            (v[0].kind, v[0].message.as_str()),
            (ViolationKind::Condition, &*want)
        );
        assert_eq!((o.t.len(), o.j.len()), (1, 1));
        assert_eq!(
            count.0.load(Ordering::SeqCst),
            1,
            "{name}: only Stage 1 ran"
        );
    }
    let mut case = Case::default();
    case.analysis.contracts.conditions = vec![Condition {
        relation: Relation::IntegralProduct,
        first: 1,
        second: 2,
    }];
    let t = phase3_reply();
    let o = validate_case(&case, &[&t], &[PASS], cfg(1, 0), &env()).await;
    passed(o.result);
}

/// Security M2: an integer slot T writes as `24.0` is dispatched as `24`: the run's evidence
/// equals Stage 1's byte for byte, so J's pass is reused (D56) and no J call is made.
#[tokio::test]
async fn an_integer_written_as_a_float_is_dispatched_as_an_integer() {
    for t in [
        extracted(24.0, 0.5),
        json!({"values": [2.4e1, 0.5]}).to_string(),
    ] {
        let o = validate(&[&t], &[PASS], cfg(1, 0), &env()).await;
        let root = passed(o.result);
        assert_eq!(root.record().parameters.len(), 2);
        assert_eq!(
            (o.t.len(), o.j.len()),
            (1, 1),
            "{t}: the evidence was Stage 1's"
        );
    }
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

//! The round-1 reviewer-tests kill and probe tests (PR #186), adopted as written.
#![allow(
    clippy::many_single_char_names,
    clippy::doc_markdown,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "adopted as the reviewer wrote them"
)]

use serde_json::{Value, json};

use super::*;

fn c(kind: Kind, shape: Shape, min: Option<f64>, max: Option<f64>) -> Contract {
    let n = |x: Option<f64>| x.and_then(Number::from_f64);
    Contract {
        kind,
        shape,
        min: n(min),
        max: n(max),
    }
}
fn cs(parameters: Vec<Contract>, conditions: Vec<Condition>, answer: Contract) -> Contracts {
    Contracts {
        parameters,
        answer,
        conditions,
        other_conditions: false,
    }
}
fn cond(relation: Relation, first: usize, second: usize) -> Vec<Condition> {
    vec![Condition {
        relation,
        first,
        second,
    }]
}
fn kinds(c: &Contracts, values: &[Value]) -> Vec<ViolationKind> {
    let refs: Vec<&Value> = values.iter().collect();
    check(c, &refs).into_iter().map(|v| v.kind).collect()
}
fn int() -> Contract {
    c(Kind::Integer, Shape::Scalar, Some(0.0), None)
}
fn num() -> Contract {
    c(Kind::Number, Shape::Scalar, None, None)
}
fn iso(expected: &str) -> Isolation {
    Isolation {
        input: "Ann picks 3 apples.".into(),
        expected_output: expected.into(),
    }
}
fn params(values: &[Value]) -> Parameters {
    Parameters {
        template: "t".into(),
        parameters: values
            .iter()
            .enumerate()
            .map(|(i, v)| Parameter {
                description: format!("p{i}"),
                value: v.clone(),
                format_example: "1".into(),
                valid_range: String::new(),
            })
            .collect(),
    }
}

/// R1: the relative 1e-9 tolerance makes integral_product vacuous above ~5e8.
#[test]
fn r1_integral_product_large_magnitude_half_is_not_whole() {
    let product = cs(
        vec![int(), num()],
        cond(Relation::IntegralProduct, 1, 2),
        int(),
    );
    // 1_000_000_001 x 0.5 = 500_000_000.5
    assert_eq!(
        kinds(&product, &[json!(1_000_000_001_u64), json!(0.5)]),
        [ViolationKind::Condition]
    );
}

#[test]
fn r1b_integral_quotient_large_magnitude() {
    let q = cs(
        vec![int(), int()],
        cond(Relation::IntegralQuotient, 1, 2),
        int(),
    );
    // 3_000_000_001 / 2 = 1_500_000_000.5
    assert_eq!(
        kinds(&q, &[json!(3_000_000_001_u64), json!(2)]),
        [ViolationKind::Condition]
    );
}

/// R2: an integer answer contract accepts "3/4" as the Phase 1 expected output.
#[test]
fn r2_integer_answer_vs_fraction_expected_output() {
    let c = cs(vec![int()], vec![], int());
    let p = contracts(&c, &params(&[json!(3)]), &iso("3/4 of a pizza"));
    assert!(!p.is_empty(), "an integer answer contract fits 3/4");
}

/// R3: a minus before a currency sign is lost, min 0 fits a negative output.
#[test]
fn r3_negative_money_expected_output() {
    let c = cs(
        vec![int()],
        vec![],
        c(Kind::Money, Shape::Scalar, Some(0.0), None),
    );
    let p = contracts(&c, &params(&[json!(3)]), &iso("-\u{24}5.00"));
    assert!(!p.is_empty(), "min 0 fits a negative money output");
}

/// Probes that should hold.
#[test]
fn probes() {
    let am = cs(vec![int(), int()], cond(Relation::AtMost, 2, 1), int());
    assert_eq!(kinds(&am, &[json!(5), json!(3)]), []);
    assert_eq!(
        kinds(&am, &[json!(3), json!(5)]),
        [ViolationKind::Condition]
    );
    let q = cs(
        vec![int(), int()],
        cond(Relation::IntegralQuotient, 2, 1),
        int(),
    );
    assert_eq!(kinds(&q, &[json!(4), json!(24)]), []);
    assert_eq!(
        kinds(&q, &[json!(24), json!(4)]),
        [ViolationKind::Condition]
    );
    let q2 = cs(
        vec![num(), num()],
        cond(Relation::IntegralQuotient, 1, 2),
        int(),
    );
    assert_eq!(kinds(&q2, &[json!(-24), json!(4)]), []);
    assert_eq!(
        kinds(&q2, &[json!(-24), json!(-0.0)]),
        [ViolationKind::Condition]
    );
    let free = c(Kind::Integer, Shape::Scalar, None, None);
    assert!(check_value(&free, &json!(9_007_199_254_740_992.0_f64), "x").is_none());
    assert!(check_value(&free, &json!(-9_007_199_254_740_992.0_f64), "x").is_none());
    assert!(check_value(&free, &json!(1.8e16_f64), "x").is_some());
    assert!(check_value(&free, &json!(-1.8e16_f64), "x").is_some());
    let mx = c(Kind::Integer, Shape::Scalar, None, Some(10.0));
    assert!(check_value(&mx, &json!(10), "x").is_none());
    assert_eq!(
        check_value(&mx, &json!(11), "x").map(|v| v.kind),
        Some(ViolationKind::Range)
    );
    let tt = c(Kind::Text, Shape::Table, None, None);
    assert!(check_value(&tt, &json!([["a", "b"], ["c"]]), "x").is_none());
    assert!(check_value(&tt, &json!([["a", ""]]), "x").is_some());
    assert!(check_value(&tt, &json!(vec![vec!["a"]; 65]), "x").is_some());
    let rec = c(Kind::Integer, Shape::Record, None, None);
    let mut m = serde_json::Map::new();
    for i in 0..65 {
        m.insert(format!("f{i}"), json!(1));
    }
    assert!(check_value(&rec, &Value::Object(m.clone()), "x").is_some());
    m.remove("f0");
    assert!(check_value(&rec, &Value::Object(m), "x").is_none());
    let t = c(Kind::Text, Shape::Scalar, None, None);
    assert!(check_value(&t, &json!("\u{e9}".repeat(128)), "x").is_none());
    assert!(check_value(&t, &json!("\u{e9}".repeat(129)), "x").is_some());
    assert!(
        check_value(&t, &json!("\u{3000}"), "x").is_some(),
        "unicode blank"
    );
    let tx = cs(vec![int(), t.clone()], cond(Relation::AtMost, 1, 2), int());
    let p = contracts(&tx, &params(&[json!(1), json!("a")]), &iso("3"));
    assert_eq!(p.len(), 1, "{p:?}");
    let lst = cs(
        vec![int(), c(Kind::Integer, Shape::List, None, None)],
        cond(Relation::AtMost, 2, 1),
        int(),
    );
    let p = contracts(&lst, &params(&[json!(1), json!([1])]), &iso("3"));
    assert_eq!(p.len(), 1, "{p:?}");
    let a = cs(
        vec![int()],
        vec![],
        c(Kind::Number, Shape::Scalar, None, Some(10.0)),
    );
    assert_eq!(contracts(&a, &params(&[json!(1)]), &iso("10")).len(), 0);
    assert_eq!(contracts(&a, &params(&[json!(1)]), &iso("10.5")).len(), 1);
    let a = cs(vec![int()], vec![], int());
    assert_eq!(
        contracts(&a, &params(&[json!(1)]), &iso("9007199254740992")).len(),
        0
    );
    assert_eq!(
        contracts(&a, &params(&[json!(1)]), &iso("9007199254740993")).len(),
        1
    );
    let mut bad = cs(
        vec![c(Kind::Integer, Shape::Scalar, Some(5.0), Some(1.0))],
        vec![],
        c(Kind::Integer, Shape::Scalar, Some(5.0), Some(1.0)),
    );
    assert_eq!(contracts(&bad, &params(&[json!(3)]), &iso("3")).len(), 2);
    bad.answer = int();
    assert_eq!(contracts(&bad, &params(&[json!(3)]), &iso("3")).len(), 1);
}

/// R4: with the percent convention (33 for "33%"), integral_product(count, percent) checks
/// 40 x 33 = 1320, always whole for a whole count: 33% of 40 apples (13.2) passes.
#[test]
fn r4_integral_product_with_a_percent_slot_is_vacuous() {
    let pct = c(Kind::Percent, Shape::Scalar, Some(0.0), Some(100.0));
    let k = cs(
        vec![int(), pct],
        cond(Relation::IntegralProduct, 1, 2),
        int(),
    );
    assert_eq!(
        kinds(&k, &[json!(40), json!(33)]),
        [ViolationKind::Condition]
    );
}

/// R5: a record or table whose leaves have different kinds (a text column and a count, as in
/// many section 2.2.1 tables) fits no contract: Phase 3 re-asks until the attempt fails.
#[test]
fn r5_mixed_kind_record_and_table_fit_some_contract() {
    let record = json!({"name": "Ann", "apples": 3});
    let table = json!([["apples", 3], ["pears", 4]]);
    let fits = |shape: Shape, v: &Value| {
        Kind::ALL
            .iter()
            .any(|&k| check_value(&c(k, shape, None, None), v, "x").is_none())
    };
    assert!(
        fits(Shape::Record, &record),
        "no kind admits a mixed record"
    );
    assert!(fits(Shape::Table, &table), "no kind admits a mixed table");
}

/// K1 (survivor 241:49, product as quotient): 3 x 0.5 = 1.5 is not whole, 3 / 0.5 is.
#[test]
fn k1_product_is_a_product() {
    let k = cs(
        vec![int(), num()],
        cond(Relation::IntegralProduct, 1, 2),
        int(),
    );
    assert_eq!(
        kinds(&k, &[json!(3), json!(0.5)]),
        [ViolationKind::Condition]
    );
    let q = cs(
        vec![int(), num()],
        cond(Relation::IntegralQuotient, 1, 2),
        int(),
    );
    assert_eq!(kinds(&q, &[json!(3), json!(2)]), [ViolationKind::Condition]);
}

/// K2 (survivor 249:66, tolerance divided by the magnitude): a product that is whole in exact
/// arithmetic but rounds in f64 at a large magnitude still counts as whole.
#[test]
fn k2_tolerance_scales_with_magnitude() {
    let (a, b) = (10_280_u64, 0.7_f64);
    let x = a as f64 * b;
    assert!(
        x != x.round(),
        "pick operands whose f64 product rounds: {x}"
    );
    let k = cs(
        vec![int(), num()],
        cond(Relation::IntegralProduct, 1, 2),
        int(),
    );
    assert_eq!(kinds(&k, &[json!(10_280), json!(0.7)]), []);
}

/// K3 (survivor 284:28 / 284:49): a condition on a text slot is a contract problem, not
/// reported as a seed value problem.
#[test]
fn k3_condition_on_text_slot_is_not_a_seed_problem() {
    let t = c(Kind::Text, Shape::Scalar, None, None);
    let tx = cs(vec![int(), t], cond(Relation::AtMost, 1, 2), int());
    let p = contracts(&tx, &params(&[json!(1), json!("a")]), &iso("3"));
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(!p[0].starts_with("seed value"), "{p:?}");
    let lst = cs(
        vec![int(), c(Kind::Integer, Shape::List, None, None)],
        cond(Relation::AtMost, 1, 2),
        int(),
    );
    let p = contracts(&lst, &params(&[json!(1), json!([1])]), &iso("3"));
    assert!(!p[0].starts_with("seed value"), "{p:?}");
}

/// K4 (survivor 334:16): min == max is a valid (pinned) bound.
#[test]
fn k4_equal_bounds_are_consistent() {
    let k = cs(
        vec![c(Kind::Integer, Shape::Scalar, Some(5.0), Some(5.0))],
        vec![],
        c(Kind::Integer, Shape::Scalar, Some(36.0), Some(36.0)),
    );
    assert_eq!(
        contracts(&k, &params(&[json!(5)]), &iso("36")),
        Vec::<String>::new()
    );
}

/// K5 (survivor 356:44): an expected output equal to the answer minimum fits.
#[test]
fn k5_answer_min_is_inclusive() {
    let k = cs(
        vec![int()],
        vec![],
        c(Kind::Integer, Shape::Scalar, Some(36.0), None),
    );
    assert_eq!(
        contracts(&k, &params(&[json!(5)]), &iso("36")),
        Vec::<String>::new()
    );
}

/// K6 (survivor 380:29): a percent in the FIRST slot on the float path is divided by 100:
/// 33.5% of 2 is 0.67, not whole (times 100 would give 6700).
#[test]
fn k6_percent_first_slot_float_path() {
    let pct = c(Kind::Percent, Shape::Scalar, None, None);
    let k = cs(
        vec![pct, int()],
        cond(Relation::IntegralProduct, 1, 2),
        int(),
    );
    assert_eq!(
        kinds(&k, &[json!(33.5), json!(2)]),
        [ViolationKind::Condition]
    );
    assert_eq!(kinds(&k, &[json!(12.5), json!(8)]), []);
}

/// K7 (survivor 382:35): a float-path quotient is a quotient: 6.0 / 4 = 1.5 (6.0 % 4 = 2).
#[test]
fn k7_float_path_quotient() {
    let q = cs(
        vec![num(), num()],
        cond(Relation::IntegralQuotient, 1, 2),
        int(),
    );
    assert_eq!(
        kinds(&q, &[json!(6.0), json!(4)]),
        [ViolationKind::Condition]
    );
    assert_eq!(kinds(&q, &[json!(0.3), json!(0.1)]), []);
}

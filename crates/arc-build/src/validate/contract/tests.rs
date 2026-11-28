//! The contract check (D67 a, B4) and Phase 3's contract rules (B2), unit by unit. The
//! end-to-end refusals through B's structured reply path are in `phases::tests`.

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

fn int_min0() -> Contract {
    c(Kind::Integer, Shape::Scalar, Some(0.0), None)
}

fn number() -> Contract {
    c(Kind::Number, Shape::Scalar, None, None)
}

fn contracts(parameters: Vec<Contract>, conditions: Vec<Condition>) -> Contracts {
    Contracts {
        parameters,
        answer: int_min0(),
        conditions,
        other_conditions: false,
    }
}

fn cond(relation: Relation, first: usize, second: usize) -> Condition {
    Condition {
        relation,
        first,
        second,
    }
}

/// The kinds of the violations [`check`] finds for `values`.
fn kinds(c: &Contracts, values: &[Value]) -> Vec<ViolationKind> {
    let refs: Vec<&Value> = values.iter().collect();
    check(c, &refs).into_iter().map(|v| v.kind).collect()
}

fn one(contract: &Contract, value: &Value) -> Option<ViolationKind> {
    check_value(contract, value, "parameter {{1}}").map(|v| v.kind)
}

const TYPE: Option<ViolationKind> = Some(ViolationKind::Type);
const RANGE: Option<ViolationKind> = Some(ViolationKind::Range);

#[test]
fn integer_leaves() {
    let k = int_min0();
    assert_eq!(one(&k, &json!(3)), None);
    assert_eq!(one(&k, &json!(3.0)), None, "a whole float is an integer");
    assert_eq!(one(&k, &json!(0)), None, "bounds are inclusive");
    assert_eq!(one(&k, &json!(-3)), RANGE);
    assert_eq!(one(&k, &json!(2.5)), TYPE);
    assert_eq!(one(&k, &json!("twenty")), TYPE);
    assert_eq!(one(&k, &json!(null)), TYPE);
    assert_eq!(one(&k, &json!(true)), TYPE);
    let free = c(Kind::Integer, Shape::Scalar, None, None);
    assert_eq!(one(&free, &json!(9_007_199_254_740_992_u64)), None, "2^53");
    assert_eq!(
        one(&free, &json!(-9_007_199_254_740_992_i64)),
        None,
        "-2^53"
    );
    assert_eq!(
        one(&free, &json!(9_007_199_254_740_993_u64)),
        TYPE,
        "2^53 + 1"
    );
    assert_eq!(one(&free, &json!(-9_007_199_254_740_993_i64)), TYPE);
    assert_eq!(one(&free, &json!(u64::MAX)), TYPE);
    assert_eq!(one(&free, &json!(1e300)), TYPE, "a whole float beyond 2^53");
}

#[test]
fn numeric_kinds_and_bounds() {
    for kind in [Kind::Number, Kind::Money, Kind::Percent] {
        let k = c(kind, Shape::Scalar, Some(0.0), Some(100.0));
        assert_eq!(one(&k, &json!(2.5)), None, "{kind:?}");
        assert_eq!(one(&k, &json!(100)), None, "{kind:?} max is inclusive");
        assert_eq!(one(&k, &json!(100.5)), RANGE, "{kind:?}");
        assert_eq!(one(&k, &json!(-0.01)), RANGE, "{kind:?}");
        assert_eq!(one(&k, &json!("25%")), TYPE, "{kind:?}");
    }
}

#[test]
fn text_and_boolean_leaves() {
    let t = c(Kind::Text, Shape::Scalar, None, None);
    assert_eq!(one(&t, &json!("Ann")), None);
    assert_eq!(one(&t, &json!("x".repeat(MAX_TEXT_BYTES))), None);
    assert_eq!(one(&t, &json!("x".repeat(MAX_TEXT_BYTES + 1))), TYPE);
    assert_eq!(one(&t, &json!("  ")), TYPE);
    assert_eq!(one(&t, &json!("a {{1}}")), TYPE);
    assert_eq!(one(&t, &json!(3)), TYPE);
    let b = c(Kind::Boolean, Shape::Scalar, None, None);
    assert_eq!(one(&b, &json!(false)), None);
    assert_eq!(one(&b, &json!("false")), TYPE);
}

#[test]
fn shapes_and_sizes() {
    let list = c(Kind::Integer, Shape::List, Some(0.0), None);
    assert_eq!(one(&list, &json!([1, 2, 3])), None);
    assert_eq!(one(&list, &json!([])), TYPE);
    assert_eq!(one(&list, &json!(vec![1; MAX_ELEMENTS])), None);
    assert_eq!(one(&list, &json!(vec![1; MAX_ELEMENTS + 1])), TYPE);
    assert_eq!(
        one(&list, &json!([1, -2])),
        RANGE,
        "bounds apply per element"
    );
    assert_eq!(one(&list, &json!([1, [2]])), TYPE);
    assert_eq!(one(&list, &json!(3)), TYPE);
    let table = c(Kind::Number, Shape::Table, None, None);
    assert_eq!(one(&table, &json!([[1, 2], [3]])), None);
    assert_eq!(one(&table, &json!([[1], []])), TYPE);
    assert_eq!(one(&table, &json!([[1], 2])), TYPE);
    assert_eq!(one(&table, &json!(vec![vec![1; MAX_ELEMENTS + 1]])), TYPE);
    assert_eq!(one(&table, &json!([1, 2])), TYPE);
    let record = c(Kind::Money, Shape::Record, Some(0.0), None);
    assert_eq!(one(&record, &json!({"apple": 0.5, "pear": 1})), None);
    assert_eq!(one(&record, &json!({})), TYPE);
    assert_eq!(one(&record, &json!({"apple": -1})), RANGE);
    assert_eq!(one(&record, &json!({"apple": [1]})), TYPE);
    assert_eq!(one(&record, &json!([0.5])), TYPE);
    let scalar = number();
    assert_eq!(one(&scalar, &json!([1])), TYPE);
    assert_eq!(one(&scalar, &json!({"a": 1})), TYPE);
}

#[test]
fn arity_is_one_type_violation() {
    let cs = contracts(vec![number(), number()], vec![]);
    assert_eq!(kinds(&cs, &[json!(1)]), [ViolationKind::Type]);
    assert_eq!(
        kinds(&cs, &[json!(1), json!(2), json!(3)]),
        [ViolationKind::Type]
    );
    assert_eq!(kinds(&cs, &[json!(1), json!(2)]), []);
}

#[test]
fn conditions() {
    let two = |r| contracts(vec![int_min0(), number()], vec![cond(r, 1, 2)]);
    let product = two(Relation::IntegralProduct);
    assert_eq!(kinds(&product, &[json!(24), json!(0.5)]), []);
    assert_eq!(
        kinds(&product, &[json!(30), json!(0.1)]),
        [],
        "within the tolerance"
    );
    // Codex B4: 40 × 0.33 = 13.2 apples.
    assert_eq!(
        kinds(&product, &[json!(40), json!(0.33)]),
        [ViolationKind::Condition]
    );
    let quotient = two(Relation::IntegralQuotient);
    assert_eq!(kinds(&quotient, &[json!(24), json!(4)]), []);
    assert_eq!(
        kinds(&quotient, &[json!(24), json!(5)]),
        [ViolationKind::Condition]
    );
    assert_eq!(
        kinds(&quotient, &[json!(24), json!(0)]),
        [ViolationKind::Condition],
        "no division by zero"
    );
    let at_most = two(Relation::AtMost);
    assert_eq!(kinds(&at_most, &[json!(3), json!(3)]), [], "inclusive");
    assert_eq!(
        kinds(&at_most, &[json!(4), json!(3)]),
        [ViolationKind::Condition]
    );
    // A slot whose value already failed is not also a broken condition.
    assert_eq!(
        kinds(&at_most, &[json!(-4), json!(3)]),
        [ViolationKind::Range]
    );
}

#[test]
fn a_malformed_condition_fails_closed() {
    let out = contracts(vec![number()], vec![cond(Relation::AtMost, 1, 2)]);
    let v = check(&out, &[&json!(1)]);
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].kind, ViolationKind::Condition);
    assert!(v[0].message.contains("outside 1..=1"), "{v:?}");
    let text = c(Kind::Text, Shape::Scalar, None, None);
    let on_text = contracts(vec![text, number()], vec![cond(Relation::AtMost, 1, 2)]);
    let v = check(&on_text, &[&json!("a"), &json!(1)]);
    assert!(v[0].message.contains("not a numeric scalar"), "{v:?}");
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
        parameters: (values.iter().enumerate())
            .map(|(i, v)| Parameter {
                description: format!("p{i}"),
                value: v.clone(),
                format_example: "1".into(),
                valid_range: String::new(),
            })
            .collect(),
    }
}

#[track_caller]
fn one_rule(problems: &[String], needle: &str) {
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains(needle),
        "{problems:?} lacks {needle:?}"
    );
}

#[test]
fn phase3_rules() {
    let ok = contracts(vec![int_min0(), number()], vec![]);
    let seeds = params(&[json!(24), json!(0.5)]);
    assert_eq!(
        super::contracts(&ok, &seeds, &iso("36")),
        Vec::<String>::new()
    );

    let mut bad = ok.clone();
    bad.parameters[0] = c(Kind::Text, Shape::Scalar, Some(0.0), None);
    one_rule(
        &super::contracts(&bad, &seeds, &iso("36")),
        "kind text has no bounds",
    );

    let mut bad = ok.clone();
    bad.parameters[1] = c(Kind::Number, Shape::Scalar, Some(5.0), Some(1.0));
    one_rule(
        &super::contracts(&bad, &seeds, &iso("36")),
        "greater than its max",
    );

    // The seed value must fit its own contract (re-asked in Phase 3).
    let mut bad = ok.clone();
    bad.parameters[0] = c(Kind::Integer, Shape::Scalar, Some(30.0), None);
    one_rule(&super::contracts(&bad, &seeds, &iso("36")), "seed value");

    // A condition the seed values break.
    let mut bad = ok.clone();
    bad.conditions = vec![cond(Relation::AtMost, 1, 2)];
    one_rule(
        &super::contracts(&bad, &seeds, &iso("36")),
        "break condition 1 at_most",
    );

    let mut bad = ok.clone();
    bad.conditions = vec![cond(Relation::AtMost, 0, 2)];
    one_rule(&super::contracts(&bad, &seeds, &iso("36")), "outside 1..=2");

    let few = contracts(vec![int_min0()], vec![]);
    one_rule(
        &super::contracts(&few, &seeds, &iso("36")),
        "1 parameter contracts for 2",
    );
}

#[test]
fn answer_contract_against_the_expected_output() {
    let seeds = params(&[json!(24)]);
    let with = |answer: Contract| Contracts {
        answer,
        ..contracts(vec![int_min0()], vec![])
    };
    let rules = |answer, expected| super::contracts(&with(answer), &seeds, &iso(expected));
    assert_eq!(rules(int_min0(), "36 apples"), Vec::<String>::new());
    assert_eq!(rules(int_min0(), "1,000 apples"), Vec::<String>::new());
    one_rule(
        &rules(int_min0(), "36.5 apples"),
        "breaks the answer's kind",
    );
    one_rule(
        &rules(int_min0(), "-2 apples"),
        "breaks the answer's kind or bounds",
    );
    one_rule(&rules(int_min0(), "thirty-six"), "holds no number");
    let money = c(Kind::Money, Shape::Scalar, Some(0.0), None);
    assert_eq!(rules(money.clone(), "$2.50"), Vec::<String>::new());
    let percent = c(Kind::Percent, Shape::Scalar, None, Some(100.0));
    assert_eq!(rules(percent.clone(), "25%"), Vec::<String>::new());
    one_rule(&rules(percent, "250%"), "bounds");
    let text = c(Kind::Text, Shape::Scalar, None, None);
    assert_eq!(rules(text, "Ann"), Vec::<String>::new(), "text is not read");
    one_rule(
        &rules(c(Kind::Boolean, Shape::Scalar, None, Some(1.0)), "yes"),
        "the answer has max",
    );
    one_rule(
        &rules(c(Kind::Integer, Shape::Scalar, Some(9.0), Some(1.0)), "36"),
        "the answer min 9.0 is greater",
    );
}

fn reply(kind: &str, shape: &str, relation: &str, first: &Value) -> ParametersReply {
    let p = json!({"description": "d", "value": 3, "format_example": "3", "valid_range": "",
                   "kind": kind, "shape": shape, "min": 0, "max": null});
    serde_json::from_value(json!({
        "template": "Ann picks {{1}} apples.",
        "parameters": [p],
        "answer": {"kind": "integer", "shape": "scalar", "min": null, "max": null},
        "conditions": [{"name": relation, "first": first, "second": 1}],
        "other_conditions": true,
    }))
    .unwrap()
}

#[test]
fn split_reads_every_closed_name() {
    let (p, c, problems) = split(reply("integer", "scalar", "at_most", &json!(1)));
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(p.parameters[0].value, json!(3));
    let c = c.unwrap();
    assert_eq!(c.parameters[0].kind, Kind::Integer);
    assert_eq!(c.conditions, [cond(Relation::AtMost, 1, 1)]);
    assert!(c.other_conditions);
    for (kind, shape, relation, first, needle) in [
        (
            "float",
            "scalar",
            "at_most",
            json!(1),
            "parameter {{1}} kind \"float\"",
        ),
        (
            "integer",
            "matrix",
            "at_most",
            json!(1),
            "parameter {{1}} shape \"matrix\"",
        ),
        (
            "integer",
            "scalar",
            "less_than",
            json!(1),
            "condition 1 name \"less_than\"",
        ),
        (
            "integer",
            "scalar",
            "at_most",
            json!(1.5),
            "condition 1 slot 1.5",
        ),
        (
            "integer",
            "scalar",
            "at_most",
            json!(-1),
            "condition 1 slot -1",
        ),
    ] {
        let (_, c, problems) = split(reply(kind, shape, relation, &first));
        assert!(c.is_none(), "{needle}");
        one_rule(&problems, needle);
    }
}

#[test]
fn every_name_round_trips() {
    for k in Kind::ALL {
        assert_eq!(serde_json::to_value(k).unwrap(), json!(k.name()));
    }
    for s in Shape::ALL {
        assert_eq!(serde_json::to_value(s).unwrap(), json!(s.name()));
    }
    for r in Relation::ALL {
        assert_eq!(serde_json::to_value(r).unwrap(), json!(r.name()));
    }
}

mod at_most;
mod round1;

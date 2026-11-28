//! Roun-1 review fixes (PR #186): exact conditions and bounds, percent slots, `mixed`,
//! canonical integers, record names, control characters, the condition cap, contracts-only
//! rules, the payload helper and the expected-output reading.

use super::*;

/// Codex blocker 1, security M1, tests m1: the whole-number test admits only rounding error.
#[test]
fn integral_conditions_admit_no_half_unit() {
    let two = |r, a: Contract, b: Contract| contracts(vec![a, b], vec![cond(r, 1, 2)]);
    let free_int = || c(Kind::Integer, Shape::Scalar, None, None);
    let product = two(Relation::IntegralProduct, free_int(), number());
    let quotient = two(Relation::IntegralQuotient, free_int(), free_int());
    let broke = [ViolationKind::Condition];
    // Exact for integer operands.
    assert_eq!(
        kinds(&quotient, &[json!(1_000_000_001_u64), json!(2)]),
        broke
    );
    assert_eq!(kinds(&quotient, &[json!(3_000_000_000_u64), json!(2)]), []);
    assert_eq!(kinds(&quotient, &[json!(-24), json!(4)]), []);
    // Non-integer operands, decided in exact decimal arithmetic.
    assert_eq!(
        kinds(&product, &[json!(1_000_000_001_u64), json!(0.5)]),
        broke
    );
    assert_eq!(
        kinds(&product, &[json!(1_500_000_001_u64), json!(0.5)]),
        broke
    );
    assert_eq!(kinds(&product, &[json!(10_280), json!(0.7)]), []);
    assert_eq!(kinds(&product, &[json!(30), json!(0.1)]), []);
    let fq = two(Relation::IntegralQuotient, number(), free_int());
    assert_eq!(
        kinds(&fq, &[json!(0.5), json!(1_000_000_001_u64)]),
        broke,
        "5e-10 is not 0"
    );
    assert_eq!(kinds(&fq, &[json!(1_500_000_000.4), json!(1)]), broke);
    // Whole results stay whole at any size.
    let big = two(Relation::IntegralProduct, number(), number());
    assert_eq!(kinds(&big, &[json!(1_i64 << 52), json!(3)]), []);
    let big_q = two(Relation::IntegralQuotient, number(), number());
    assert_eq!(kinds(&big_q, &[json!((1_i64 << 53) + 2), json!(1)]), []);
    // Round 2: decided in exact decimal arithmetic, so a whole result is whole at any size.
    assert_eq!(kinds(&product, &[json!(1_i64 << 52), json!(1.0)]), []);
    assert_eq!(kinds(&product, &[json!(1_i64 << 51), json!(1.5)]), []);
}

/// Round 2 (tests, spec, security): no float tolerance and no cutoff: each operand is read
/// as the shortest decimal JSON writes (`0.33` = 33/100) and the condition is decided exactly.
#[test]
fn integral_conditions_are_exact_decimals() {
    let two = |r| contracts(vec![number(), number()], vec![cond(r, 1, 2)]);
    let (product, quotient) = (
        two(Relation::IntegralProduct),
        two(Relation::IntegralQuotient),
    );
    let broke = [ViolationKind::Condition];
    for (a, b) in [
        (json!((1_u64 << 50) + 1), json!(0.5)),
        (json!(1_000_000_000_000_000.5), json!(1.0)),
        (json!(700_000_000_000_000.5), json!(1.0)),
        (json!(1e-10), json!(1e-10)),
    ] {
        assert_eq!(kinds(&product, &[a.clone(), b.clone()]), broke, "{a} × {b}");
    }
    assert_eq!(
        kinds(&quotient, &[json!(0.5), json!(1e17)]),
        broke,
        "0.5 ÷ 1e17"
    );
    for (a, b) in [
        (json!(40), json!(0.5)),
        (json!(0.33), json!(300)),
        (json!(1e20), json!(1e-3)),
    ] {
        assert_eq!(kinds(&product, &[a.clone(), b.clone()]), [], "{a} × {b}");
    }
    assert_eq!(kinds(&quotient, &[json!(1e20), json!(4)]), []);
    assert_eq!(kinds(&quotient, &[json!(0.3), json!(0.1)]), []);
    assert_eq!(
        kinds(&quotient, &[json!(0), json!(0.7)]),
        [],
        "0 ÷ x is whole"
    );
    let pct = c(Kind::Percent, Shape::Scalar, None, None);
    let of = contracts(
        vec![pct, number()],
        vec![cond(Relation::IntegralProduct, 1, 2)],
    );
    assert_eq!(kinds(&of, &[json!(25), json!(40)]), [], "25% of 40");
    // More than 18 significant digits breaks the condition.
    let nineteen = json!(1_234_567_890_123_456_789_u64);
    assert_eq!(kinds(&product, &[nineteen, json!(1)]), broke);
    let decimal = |n: &Number| Decimal::parse(n).and_then(|d| d.bounded());
    assert_eq!(decimal(&Number::from(1_000_u64)), Some((1, 3)));
    assert_eq!(decimal(&Number::from_f64(0.33).unwrap()), Some((33, -2)));
    assert_eq!(
        decimal(&Number::from_f64(-2.5e-7).unwrap()),
        Some((-25, -8))
    );
}

/// Rust MAJOR (round 2): `i64::MIN` is refused as an integer, not an overflow, wherever it
/// comes from: a seed, T's payload, a condition slot.
#[test]
fn i64_min_is_refused_without_overflow() {
    let min = json!(i64::MIN);
    let int = c(Kind::Integer, Shape::Scalar, None, None);
    let cs = contracts(vec![int.clone(), int], vec![cond(Relation::AtMost, 1, 2)]);
    let v = check(&cs, &[&min, &json!(1)]);
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].kind, ViolationKind::Type);
    let mut out: Outputs = serde_json::from_value(json!({"a": i64::MIN, "b": 1})).unwrap();
    let v = check_outputs(&cs, &["a", "b"], &mut out);
    assert_eq!(v.len(), 1, "{v:?}");
    let seeds = params(&[min.clone(), json!(1)]);
    let p = super::super::contracts(&cs, &seeds, &iso("3"));
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].starts_with("seed value: parameter {{1}}"), "{p:?}");
    let product = contracts(
        vec![number(), number()],
        vec![cond(Relation::IntegralProduct, 1, 2)],
    );
    let broke = [ViolationKind::Condition];
    assert_eq!(
        kinds(&product, &[min, json!(2)]),
        broke,
        "19 digits: breaks, no overflow"
    );
}

/// Security R2-N2: a `mixed` seed must hold a number and a text; otherwise one kind would do.
#[test]
fn a_mixed_seed_holds_a_number_and_a_text() {
    let mixed = c(Kind::Mixed, Shape::List, None, None);
    let cs = contracts(vec![mixed], vec![]);
    let rules = |v: Value| super::super::contracts(&cs, &params(&[v]), &iso("3"));
    assert_eq!(rules(json!(["a", 1])), Vec::<String>::new());
    let table = contracts(vec![c(Kind::Mixed, Shape::Table, None, None)], vec![]);
    let p = super::super::contracts(&table, &params(&[json!([["a", 1], ["b", 2]])]), &iso("3"));
    assert_eq!(p, Vec::<String>::new());
    one_rule(
        &rules(json!([1, 2])),
        "does not hold both a number and a text",
    );
    one_rule(
        &rules(json!(["a", "b"])),
        "does not hold both a number and a text",
    );
    let rec = contracts(vec![c(Kind::Mixed, Shape::Record, None, None)], vec![]);
    let p = super::super::contracts(&rec, &params(&[json!({"n": 1})]), &iso("3"));
    one_rule(&p, "parameter {{1}} has kind mixed");
}

/// Tests M1: a percent slot counts as value / 100 in a condition: 33% of 40 apples is 13.2.
#[test]
fn a_percent_slot_is_divided_by_100() {
    let pct = || c(Kind::Percent, Shape::Scalar, Some(0.0), Some(100.0));
    let product = contracts(
        vec![int_min0(), pct()],
        vec![cond(Relation::IntegralProduct, 1, 2)],
    );
    assert_eq!(
        kinds(&product, &[json!(40), json!(33)]),
        [ViolationKind::Condition]
    );
    assert_eq!(kinds(&product, &[json!(40), json!(25)]), []);
    assert_eq!(kinds(&product, &[json!(40), json!(12.5)]), []);
    assert_eq!(
        kinds(&product, &[json!(40), json!(33.3)]),
        [ViolationKind::Condition]
    );
    let at_most = contracts(vec![number(), pct()], vec![cond(Relation::AtMost, 1, 2)]);
    assert_eq!(kinds(&at_most, &[json!(0.5), json!(50)]), [], "0.5 ≤ 50%");
    assert_eq!(
        kinds(&at_most, &[json!(0.6), json!(50)]),
        [ViolationKind::Condition]
    );
}

/// Codex M2: bounds and `at_most` compare JSON integers exactly, beyond 2^53 too.
#[test]
fn bounds_and_at_most_are_exact() {
    let big = |n: u64| Number::from(n);
    let reversed = Contract {
        kind: Kind::Number,
        shape: Shape::Scalar,
        min: Some(big(9_007_199_254_740_993)),
        max: Some(big(9_007_199_254_740_992)),
    };
    let cs = contracts(vec![reversed.clone()], vec![]);
    one_rule(
        &cs.problems(),
        "min 9007199254740993 is greater than its max",
    );
    let below = Contract {
        max: None,
        ..reversed
    };
    let v = check_value(&below, &json!(9_007_199_254_740_992_u64), "x");
    assert_eq!(v.map(|v| v.kind), Some(ViolationKind::Range));
    let at_most = contracts(vec![number(), number()], vec![cond(Relation::AtMost, 1, 2)]);
    let (a, b) = (
        json!(9_007_199_254_740_993_u64),
        json!(9_007_199_254_740_992_u64),
    );
    assert_eq!(
        kinds(&at_most, &[a.clone(), b.clone()]),
        [ViolationKind::Condition]
    );
    assert_eq!(kinds(&at_most, &[b, a]), []);
    // An integer against a float without rounding the integer.
    let a = json!(9_007_199_254_740_993_u64);
    assert_eq!(
        kinds(&at_most, &[a, json!(9_007_199_254_740_992.0)]),
        [ViolationKind::Condition]
    );
    assert_eq!(kinds(&at_most, &[json!(3), json!(3.5)]), []);
    assert_eq!(
        kinds(&at_most, &[json!(3.5), json!(3)]),
        [ViolationKind::Condition]
    );
}

/// Tests M2, spec m1: `mixed` admits numbers and texts in a list, table or record, no bounds,
/// never on a scalar.
#[test]
fn mixed_kind_for_collections() {
    let mixed = |shape| c(Kind::Mixed, shape, None, None);
    assert_eq!(
        one(
            &mixed(Shape::Table),
            &json!([["apples", 3], ["pears", 4.5]])
        ),
        None
    );
    assert_eq!(
        one(&mixed(Shape::Record), &json!({"name": "Ann", "apples": 3})),
        None
    );
    assert_eq!(one(&mixed(Shape::List), &json!(["a", 1, true])), TYPE);
    assert_eq!(one(&mixed(Shape::List), &json!(["a", null])), TYPE);
    assert_eq!(one(&mixed(Shape::List), &json!(["a {{1}}", 1])), TYPE);
    one_rule(
        &contracts(vec![mixed(Shape::Scalar)], vec![]).problems(),
        "kind mixed, which is only for a list, table or record",
    );
    let bounded = c(Kind::Mixed, Shape::List, Some(0.0), None);
    one_rule(
        &contracts(vec![bounded], vec![]).problems(),
        "kind mixed has no bounds",
    );
    let on_mixed = contracts(
        vec![number(), mixed(Shape::List)],
        vec![cond(Relation::AtMost, 1, 2)],
    );
    one_rule(&on_mixed.problems(), "which is not a numeric scalar");
}

/// Security M2: accepted integer leaves become JSON integers; other kinds are untouched.
#[test]
fn integer_leaves_are_canonical() {
    let mut v = json!(3.0);
    canonicalize(&int_min0(), &mut v);
    assert!(v.is_i64() && v == json!(3), "{v}");
    for (written, want) in [("1e2", 100), ("-0", 0), ("-0.0", 0), ("24.0", 24)] {
        let mut v: Value = serde_json::from_str(written).unwrap();
        canonicalize(&c(Kind::Integer, Shape::Scalar, None, None), &mut v);
        assert_eq!(v.as_i64(), Some(want), "{written}");
    }
    let mut table = json!([[1.0, 2], [3.0]]);
    canonicalize(&c(Kind::Integer, Shape::Table, None, None), &mut table);
    assert_eq!(table.to_string(), "[[1,2],[3]]");
    let mut record = json!({"a": 5.0});
    canonicalize(&c(Kind::Integer, Shape::Record, None, None), &mut record);
    assert_eq!(record.to_string(), r#"{"a":5}"#);
    let mut n = json!(3.0);
    canonicalize(&number(), &mut n);
    assert_eq!(n.to_string(), "3.0", "a number stays as written");
}

/// Rust m4, security M2: the payload helper reads slots by description, checks, and
/// canonicalises only values that fit.
#[test]
fn check_outputs_reads_slots_and_canonicalises() {
    let cs = contracts(vec![int_min0(), number()], vec![]);
    let mut out: Outputs = serde_json::from_value(json!({"b": 0.5, "a": 24.0})).unwrap();
    assert_eq!(check_outputs(&cs, &["a", "b"], &mut out), []);
    assert_eq!(serde_json::to_string(&out).unwrap(), r#"{"a":24,"b":0.5}"#);
    let mut missing: Outputs = serde_json::from_value(json!({"a": 2.0})).unwrap();
    let v = check_outputs(&cs, &["a", "b"], &mut missing);
    assert_eq!(v.len(), 1, "{v:?}");
    assert!(
        v[0].message.starts_with("parameter {{2}} is \"null\""),
        "{v:?}"
    );
    assert_eq!(
        missing["a"].to_string(),
        "2.0",
        "not rewritten when the values break"
    );
}

/// Security M3, N1: record field names and text leaves follow the text rules.
#[test]
fn record_names_and_texts_follow_the_text_rules() {
    let rec = c(Kind::Integer, Shape::Record, None, None);
    let long = "n".repeat(MAX_TEXT_BYTES + 1);
    for name in [
        "",
        " ",
        "{{2}}",
        "\u{1b}[31mred",
        "a\u{202e}b",
        long.as_str(),
    ] {
        let v = Value::Object([(name.to_owned(), json!(1))].into_iter().collect());
        let got = check_value(&rec, &v, "parameter {{1}}");
        let got = got.unwrap_or_else(|| panic!("{name:?} passed"));
        assert_eq!(got.kind, ViolationKind::Type);
        assert!(got.message.contains("has a field name that"), "{got:?}");
    }
    let t = c(Kind::Text, Shape::Scalar, None, None);
    for bad in ["\u{1b}]0;pwn\u{7} x", "a \u{202e} b", "tab\there"] {
        assert_eq!(one(&t, &json!(bad)), TYPE, "{bad:?}");
    }
}

/// Security N2: at most 16 conditions.
#[test]
fn at_most_16_conditions() {
    let mut cs = contracts(
        vec![number(), number()],
        vec![cond(Relation::AtMost, 1, 2); 16],
    );
    assert_eq!(cs.problems(), Vec::<String>::new());
    cs.conditions.push(cond(Relation::AtMost, 1, 2));
    one_rule(
        &cs.problems(),
        "there are 17 conditions, more than the cap of 16",
    );
}

/// Rust m1: the contracts-only rules a loader can run; a deserialised contract Phase 3 would
/// refuse is reported there, not blamed on a value.
#[test]
fn contracts_alone_are_checkable() {
    let c: Contracts = serde_json::from_value(json!({
        "parameters": [{"kind": "integer", "shape": "scalar", "min": 10, "max": 1}],
        "answer": {"kind": "boolean", "shape": "scalar", "min": 3, "max": null},
        "conditions": [{"relation": "at_most", "first": 1, "second": 5}],
        "other_conditions": false
    }))
    .unwrap();
    let p = c.problems();
    assert_eq!(p.len(), 3, "{p:?}");
    assert!(p[0].contains("min 10 is greater than its max 1"), "{p:?}");
    assert!(p[1].contains("names slot {{5}}, outside 1..=1"), "{p:?}");
    assert!(
        p[2].contains("the answer has min, but kind boolean has no bounds"),
        "{p:?}"
    );
}

/// Rust m3: a non-finite number cannot reach the rules: the parser refuses it (a reply error).
#[test]
fn non_finite_numbers_do_not_parse() {
    assert!(serde_json::from_str::<Value>("1e400").is_err());
    assert!(serde_json::from_str::<Value>(r#"{"min": -1e400}"#).is_err());
}

/// Codex M5, tests m2: the expected output is read finitely, as a whole number for an integer
/// answer, and with its sign before a currency symbol.
#[test]
fn expected_output_reading() {
    let seeds = params(&[json!(24)]);
    let with = |answer: Contract| Contracts {
        answer,
        ..contracts(vec![int_min0()], vec![])
    };
    let rules = |answer, expected| super::super::contracts(&with(answer), &seeds, &iso(expected));
    one_rule(
        &rules(number(), "1e400"),
        "breaks the answer's kind or bounds",
    );
    one_rule(&rules(int_min0(), "3/4 of a pizza"), "reads as a fraction");
    one_rule(&rules(int_min0(), "3 / 4"), "reads as a fraction");
    one_rule(&rules(int_min0(), "1\u{bd} pizzas"), "reads as a fraction");
    assert_eq!(
        rules(number(), "3/4 of a pizza"),
        Vec::<String>::new(),
        "a number may be 3/4"
    );
    assert_eq!(
        rules(int_min0(), "24 apples and/or 3 pears"),
        Vec::<String>::new()
    );
    let money = || c(Kind::Money, Shape::Scalar, Some(0.0), None);
    one_rule(&rules(money(), "-$5.00"), "its number -5 breaks");
    one_rule(&rules(money(), "\u{2212}5"), "its number -5 breaks");
    assert_eq!(rules(money(), "$5.00"), Vec::<String>::new());
    assert_eq!(
        rules(int_min0(), "4-5 apples"),
        Vec::<String>::new(),
        "a range is not negative"
    );
}

/// Codex M6: a slot number spelled `1.0` is slot 1; `1.5` and `-1` are not slot numbers.
#[test]
fn slot_numbers_by_value() {
    let (_, c, problems) = split(reply("integer", "scalar", "at_most", &json!(1.0)));
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(c.unwrap().conditions, [cond(Relation::AtMost, 1, 1)]);
}

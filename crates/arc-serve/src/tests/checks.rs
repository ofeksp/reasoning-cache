//! D3–D7: contracts, accounting, render and fast accept, coverage, the served-answer path.

use arc_build::{Kind, Relation, Shape};
use serde_json::json;

use super::{contract, entry, outputs, scalar};
use crate::check::Equivalence;
use crate::render::render;
use crate::{Coverage, Fallback, MAX_ANSWER_BYTES, Reason, check};

const CAP: usize = 32 * 1024;

fn reason(r: Result<crate::Checked, Fallback>) -> Reason {
    r.expect_err("expected a fallback").reason
}

fn apples() -> std::sync::Arc<arc_build::EntryRecord> {
    let n = contract(Kind::Integer, Shape::Scalar, Some(0), None);
    entry(
        "Tom has {{1}} apples and buys {{2}} more. How many apples does he have?",
        vec![n.clone(), n],
    )
    .tested(vec![vec![json!(5), json!(3)]])
    .build()
}

const SEED: &str = "Tom has 5 apples and buys 3 more. How many apples does he have?";

// ---- D3 ----

#[test]
fn a_negative_count_for_min_zero_is_value_range() {
    let r = check(
        &apples(),
        "Tom has -3 apples and buys 3 more.",
        outputs(&[json!(-3), json!(3)]),
        CAP,
    );
    assert_eq!(reason(r), Reason::ValueRange);
}

#[test]
fn wrong_kinds_are_value_type() {
    let e = apples();
    for bad in [
        json!("twenty"),
        json!(2.5),
        json!(9_007_199_254_740_993_u64),
        json!(null),
        json!([5]),
    ] {
        let r = check(&e, SEED, outputs(&[bad.clone(), json!(3)]), CAP);
        assert_eq!(reason(r), Reason::ValueType, "{bad}");
    }
    // A missing value is a type error too.
    let r = check(&e, SEED, outputs(&[json!(5)]), CAP);
    assert_eq!(reason(r), Reason::ValueType);
}

#[test]
fn a_broken_integral_product_is_condition() {
    // 40 apples, 33% of them: 13.2 apples.
    let e = entry(
        "Of {{1}} apples, {{2}}% are red. How many are red?",
        vec![scalar(Kind::Integer), scalar(Kind::Percent)],
    )
    .condition(Relation::IntegralProduct, 1, 2)
    .build();
    let q = "Of 40 apples, 33% are red. How many are red?";
    assert_eq!(
        reason(check(&e, q, outputs(&[json!(40), json!(33)]), CAP)),
        Reason::Condition
    );
    let q = "Of 40 apples, 25% are red. How many are red?";
    assert!(check(&e, q, outputs(&[json!(40), json!(25)]), CAP).is_ok());
}

#[test]
fn an_extrapolated_tuple_on_an_other_conditions_entry_is_unchecked_condition() {
    let n = scalar(Kind::Integer);
    let e = entry("Pack {{1}} eggs in boxes of {{2}}.", vec![n.clone(), n])
        .other_conditions()
        .tested(vec![vec![json!(30), json!(6)], vec![json!(12), json!(6)]])
        .build();
    let r = check(
        &e,
        "Pack 40 eggs in boxes of 6.",
        outputs(&[json!(40), json!(6)]),
        CAP,
    );
    assert_eq!(reason(r), Reason::UncheckedCondition);
    // A tested tuple (the second one, written as 12.0) is served.
    let c = check(
        &e,
        "Pack 12 eggs in boxes of 6.",
        outputs(&[json!(12.0), json!(6)]),
        CAP,
    )
    .unwrap();
    assert_eq!(c.coverage(), Coverage::Witnessed);
}

#[test]
fn integer_leaves_are_canonicalised() {
    let c = check(&apples(), SEED, outputs(&[json!(5.0), json!(3)]), CAP).unwrap();
    assert_eq!(c.values(), &[json!(5), json!(3)]);
    assert!(c.values()[0].is_i64());
}

// ---- D6 ----

#[test]
fn coverage_is_witnessed_by_value_and_extrapolated_otherwise() {
    let e = entry("A pen costs ${{1}}.", vec![scalar(Kind::Money)])
        .tested(vec![vec![json!(2.5)]])
        .build();
    let c = check(&e, "A pen costs $2.50.", outputs(&[json!(2.50)]), CAP).unwrap();
    assert_eq!(c.coverage(), Coverage::Witnessed);
    let c = check(&e, "A pen costs $3.", outputs(&[json!(3)]), CAP).unwrap();
    assert_eq!(
        c.coverage(),
        Coverage::Extrapolated,
        "extrapolated is not a miss by itself"
    );
    let c = check(&apples(), SEED, outputs(&[json!(5), json!(3)]), CAP).unwrap();
    assert_eq!(c.coverage(), Coverage::Witnessed);
    let q = "Tom has 6 apples and buys 3 more. How many apples does he have?";
    let c = check(&apples(), q, outputs(&[json!(6), json!(3)]), CAP).unwrap();
    assert_eq!(c.coverage(), Coverage::Extrapolated);
}

// ---- D4 ----

#[test]
fn money_percent_and_thousands_are_matched_by_value() {
    let e = entry(
        "A pen costs ${{1}}; {{2}}% off on {{3}} pens.",
        vec![
            scalar(Kind::Money),
            scalar(Kind::Percent),
            scalar(Kind::Integer),
        ],
    )
    .build();
    let q = "A pen costs $2.50; 25% off on 1,000 pens.";
    let c = check(&e, q, outputs(&[json!(2.5), json!(25), json!(1000)]), CAP).unwrap();
    assert_eq!(c.accounting().question_numbers, 3);
    assert!(
        !c.fast_accept(),
        "$2.5 is not $2.50: no normalisation beyond whitespace"
    );
}

#[test]
fn half_is_a_number_word() {
    let e = entry(
        "Tom eats {{1}} of his {{2}} apples.",
        vec![scalar(Kind::Number), scalar(Kind::Integer)],
    )
    .build();
    let q = "Tom eats half of his 12 apples.";
    let c = check(&e, q, outputs(&[json!(0.5), json!(12)]), CAP).unwrap();
    assert_eq!(
        (c.accounting().question_numbers, c.accounting().number_words),
        (2, 1)
    );
    // A number word in the template's own text is partnered by the question's.
    let e = entry(
        "Tom has {{1}} apples and eats half of them.",
        vec![scalar(Kind::Integer)],
    )
    .build();
    assert!(
        check(
            &e,
            "Tom has 12 apples and eats HALF of them.",
            outputs(&[json!(12)]),
            CAP
        )
        .is_ok()
    );
}

/// M5/13 A4 (the sweep's test-average): the unvalued words `score` and `scores` partner each
/// other, so "average score" reworded as "mean of his scores" accounts; the texts differ, so
/// it never reaches the fast accept (T decides). `scores` with no `score` in the template is
/// still unexplained, and other plurals still partner only themselves.
#[test]
fn score_and_scores_partner_each_other() {
    let e = entry(
        "Tom got {{1}} and {{2}} points on two tests. What is his average score?",
        vec![scalar(Kind::Integer), scalar(Kind::Integer)],
    )
    .build();
    let q = "Tom got 80 and 90 points on two tests. What is the mean of his scores?";
    let checked = check(&e, q, outputs(&[json!(80), json!(90)]), CAP).unwrap();
    let counts = checked.accounting();
    assert_eq!((counts.unexplained, counts.not_in_question), (0, 0));
    assert!(
        !checked.fast_accept(),
        "the texts differ: T's equivalence call decides"
    );

    // Codex pre-ready #7: with every other word kept, the exact rendering fast-accepts and the
    // one-word change `score` -> `scores` still accounts but no longer fast-accepts.
    let exact = "Tom got 80 and 90 points on two tests. What is his average score?";
    let rendered = check(&e, exact, outputs(&[json!(80), json!(90)]), CAP).unwrap();
    assert!(rendered.fast_accept());
    let one_word = "Tom got 80 and 90 points on two tests. What is his average scores?";
    let changed = check(&e, one_word, outputs(&[json!(80), json!(90)]), CAP).unwrap();
    assert_eq!(changed.accounting().not_in_question, 0);
    assert!(!changed.fast_accept());

    // Case-insensitive (review round 1, tests N2): `Scores` opening a sentence, against
    // `score` in the template, still partners.
    let capital = "Tom got 80 and 90 points on two tests. Scores: what is their mean?";
    let capped = check(&e, capital, outputs(&[json!(80), json!(90)]), CAP).unwrap();
    let counts = capped.accounting();
    assert_eq!((counts.unexplained, counts.not_in_question), (0, 0));
    assert!(!capped.fast_accept());

    let plain = entry(
        "Tom got {{1}} and {{2}} points on two tests. What is his average?",
        vec![scalar(Kind::Integer), scalar(Kind::Integer)],
    )
    .build();
    let f = check(&plain, q, outputs(&[json!(80), json!(90)]), CAP).unwrap_err();
    assert_eq!(f.reason, Reason::UnexplainedNumber);
    assert_eq!(f.accounting.unwrap().unexplained, 1);

    // Only this pair: `hundred` and `hundreds` (or `pair` and `pairs`) still differ.
    for (one, many) in [
        ("hundred", "hundreds"),
        ("pair", "pairs"),
        ("dozen", "dozens"),
    ] {
        let e = entry(
            &format!("Tom has {{{{1}}}} apples and a {one} pears."),
            vec![scalar(Kind::Integer)],
        )
        .build();
        let q = format!("Tom has 5 apples and {many} of pears.");
        let f = check(&e, &q, outputs(&[json!(5)]), CAP).unwrap_err();
        assert_eq!(f.reason, Reason::ValueNotInQuestion, "{one}/{many}");
    }
}

#[test]
fn a_hallucinated_value_is_not_in_question() {
    let q = "Tom has 5 apples and buys 3 more. How many apples does he have?";
    let f = check(&apples(), q, outputs(&[json!(7), json!(3)]), CAP).unwrap_err();
    assert_eq!(f.reason, Reason::ValueNotInQuestion);
    let a = f.accounting.unwrap();
    assert_eq!((a.not_in_question, a.unexplained), (1, 1));
}

#[test]
fn an_extra_quantity_is_unexplained() {
    let q = "Tom has 5 apples and buys 3 more, then gives away 2. How many apples does he have?";
    let f = check(&apples(), q, outputs(&[json!(5), json!(3)]), CAP).unwrap_err();
    assert_eq!(f.reason, Reason::UnexplainedNumber);
    assert_eq!(f.accounting.unwrap().unexplained, 1);
}

#[test]
fn extra_quantity_equal_to_existing_slot_falls_back() {
    let q = "Tom has 24 apples and buys 6 more, then gives away 24. How many apples does he have?";
    let f = check(&apples(), q, outputs(&[json!(24), json!(6)]), CAP).unwrap_err();
    assert_eq!(f.reason, Reason::UnexplainedNumber);
}

#[test]
fn an_extra_quantity_in_words_is_unexplained() {
    let q = "Tom has 5 apples and buys 3 more, then gives away Two. How many apples does he have?";
    let f = check(&apples(), q, outputs(&[json!(5), json!(3)]), CAP).unwrap_err();
    assert_eq!(f.reason, Reason::UnexplainedNumber);
    assert_eq!(f.accounting.unwrap().number_words, 1);
    // Every table word counts; parts of words do not ("someone", "often").
    for word in [
        "one", "seven", "twenty", "dozen", "twice", "double", "half", "Thirteen",
    ] {
        let q = format!("Tom has 5 apples and buys 3 more, {word}. How many apples does he have?");
        assert_eq!(
            reason(check(&apples(), &q, outputs(&[json!(5), json!(3)]), CAP)),
            Reason::UnexplainedNumber,
            "{word}"
        );
    }
    let q = "Someone often has 5 apples and buys 3 more. How many apples does he have?";
    assert!(check(&apples(), q, outputs(&[json!(5), json!(3)]), CAP).is_ok());
}

#[test]
fn a_literal_template_number_must_be_in_the_question() {
    let e = entry(
        "Tom has {{1}} apples and 2 pears.",
        vec![scalar(Kind::Integer)],
    )
    .build();
    assert!(
        check(
            &e,
            "Tom has 5 apples and 2 pears.",
            outputs(&[json!(5)]),
            CAP
        )
        .is_ok()
    );
    let r = check(
        &e,
        "Tom has 5 apples and some pears.",
        outputs(&[json!(5)]),
        CAP,
    );
    assert_eq!(reason(r), Reason::ValueNotInQuestion);
}

#[test]
fn text_leaves_must_be_standalone_tokens_and_booleans_are_exempt() {
    let e = entry(
        "{{1}} has {{2}} apples. Shared: {{3}}.",
        vec![
            scalar(Kind::Text),
            scalar(Kind::Integer),
            scalar(Kind::Boolean),
        ],
    )
    .build();
    let q = "ALICE has 5 apples. Is it shared?";
    let c = check(
        &e,
        q,
        outputs(&[json!("Alice"), json!(5), json!(true)]),
        CAP,
    )
    .unwrap();
    assert_eq!(c.rendered(), "Alice has 5 apples. Shared: true.");
    let r = check(
        &e,
        "Alicent has 5 apples.",
        outputs(&[json!("Alice"), json!(5), json!(false)]),
        CAP,
    );
    assert_eq!(reason(r), Reason::ValueNotInQuestion);
}

#[test]
fn every_slot_occurrence_counts() {
    let e = entry("{{1}} boxes of {{1}} eggs.", vec![scalar(Kind::Integer)]).build();
    assert!(check(&e, "6 boxes of 6 eggs.", outputs(&[json!(6)]), CAP).is_ok());
    assert_eq!(
        reason(check(&e, "6 boxes of eggs.", outputs(&[json!(6)]), CAP)),
        Reason::ValueNotInQuestion
    );
}

// ---- D5 ----

#[test]
fn the_seed_question_is_a_fast_accept_and_a_rewording_is_not() {
    // D68 e: only whitespace at the ends is ignored; an inner run of another kind is not.
    let spaced = format!("  {SEED}\n ");
    let c = check(&apples(), &spaced, outputs(&[json!(5), json!(3)]), CAP).unwrap();
    assert!(c.fast_accept());
    let inner = "Tom has 5 apples\tand buys 3   more.\nHow many apples does he have?";
    let i = check(&apples(), inner, outputs(&[json!(5), json!(3)]), CAP).unwrap();
    assert!(!i.fast_accept());
    assert_eq!(c.rendered(), SEED);
    let reworded = "Tom owns 5 apples and gets 3 more. How many apples now?";
    let c = check(&apples(), reworded, outputs(&[json!(5), json!(3)]), CAP).unwrap();
    assert!(!c.fast_accept());
    let case = SEED.to_lowercase();
    assert!(
        !check(&apples(), &case, outputs(&[json!(5), json!(3)]), CAP)
            .unwrap()
            .fast_accept()
    );
}

#[test]
fn values_render_in_their_shortest_form() {
    let values = [
        json!([1, 2, 3]),
        json!([["a", 1], ["b", 2.5]]),
        json!({"w": 2.0, "h": 0.25}),
        json!(false),
        json!(1e300),
    ];
    let r = render(
        "L {{1}} T {{2}} R {{3}} B {{4}} N {{5}} {{6}} {x}} {{0}}",
        &values,
        CAP,
    )
    .unwrap();
    assert_eq!(
        r.text,
        r#"L [1,2,3] T [["a",1],["b",2.5]] R {"h":0.25,"w":2} B false N 1e+300 {{6}} {x}} {{0}}"#
    );
}

#[test]
fn repeated_list_slot_stops_at_render_byte_cap() {
    let items: Vec<i64> = (100..164).collect();
    let template = "{{1}} ".repeat(10_000);
    let list = [json!(items)];
    assert_eq!(
        render(&template, &list, 1000).unwrap_err(),
        Reason::RenderTooLarge
    );
    // Exactly at the cap renders; one byte more does not.
    let cd = [json!("cd")];
    assert_eq!(render("ab{{1}}", &cd, 4).unwrap().text, "abcd");
    assert_eq!(
        render("ab{{1}}", &cd, 3).unwrap_err(),
        Reason::RenderTooLarge
    );
    assert_eq!(render("abcd", &[], 3).unwrap_err(), Reason::RenderTooLarge);
    // Through check, before accounting.
    let e = entry(
        &template,
        vec![contract(Kind::Integer, Shape::List, None, None)],
    )
    .build();
    let f = check(&e, "x", outputs(&[json!(items)]), 1000).unwrap_err();
    assert_eq!((f.reason, f.accounting), (Reason::RenderTooLarge, None));
}

// ---- D7 ----

fn root(answer: serde_json::Value) -> arc_core::Outputs {
    std::iter::once(("answer".to_owned(), answer)).collect()
}

#[test]
fn the_answer_must_exist_and_fit_its_contract() {
    let checked = || check(&apples(), SEED, outputs(&[json!(5), json!(3)]), CAP).unwrap();
    let served = checked()
        .answer(&root(json!(8)))
        .unwrap()
        .accept(None)
        .unwrap();
    assert_eq!(served.answer(), &json!(8));
    assert_eq!(served.checked().values(), &[json!(5), json!(3)]);
    let missing = std::iter::once(("other".to_owned(), json!(8))).collect();
    assert_eq!(
        checked().answer(&missing).unwrap_err().reason,
        Reason::AnswerMissing
    );
    for bad in [json!(-1), json!(8.5), json!("8"), json!([8])] {
        assert_eq!(
            checked().answer(&root(bad.clone())).unwrap_err().reason,
            Reason::AnswerKind,
            "{bad}"
        );
    }
    // No single answer output: every serve falls back.
    let e = entry("Tom has {{1}} apples.", vec![scalar(Kind::Integer)])
        .answer(scalar(Kind::Integer), None)
        .build();
    let c = check(&e, "Tom has 5 apples.", outputs(&[json!(5)]), CAP).unwrap();
    assert_eq!(
        c.answer(&root(json!(5))).unwrap_err().reason,
        Reason::AnswerMissing
    );
}

#[test]
fn a_fractional_answer_is_allowed_when_its_contract_allows_it_and_size_is_capped() {
    let e = entry("A pen costs ${{1}}.", vec![scalar(Kind::Money)])
        .answer(
            contract(Kind::Text, Shape::List, None, None),
            Some("answer"),
        )
        .build();
    let c = || check(&e, "A pen costs $2.", outputs(&[json!(2)]), CAP).unwrap();
    // Nine 100-byte texts and one of `last` bytes: 31 + 900 + last bytes of JSON.
    let answer = |last: usize| {
        let mut words: Vec<String> = (0..9).map(|_| "x".repeat(100)).collect();
        words.push("x".repeat(last));
        json!(words)
    };
    assert_eq!(answer(93).to_string().len(), MAX_ANSWER_BYTES);
    assert!(c().answer(&root(answer(93))).is_ok(), "1 KiB is allowed");
    assert_eq!(
        c().answer(&root(answer(94))).unwrap_err().reason,
        Reason::AnswerKind
    );

    let e = entry("A pen costs ${{1}}.", vec![scalar(Kind::Money)])
        .answer(scalar(Kind::Money), Some("answer"))
        .build();
    let c = check(&e, "A pen costs $2.", outputs(&[json!(2)]), CAP).unwrap();
    assert!(c.answer(&root(json!(7.25))).is_ok());
}

#[test]
fn acceptance_needs_the_fast_accept_or_ts_same_verdict() {
    let reworded = "Tom owns 5 apples and gets 3 more. How many apples now?";
    let answered = || {
        check(&apples(), reworded, outputs(&[json!(5), json!(3)]), CAP)
            .unwrap()
            .answer(&root(json!(8)))
            .unwrap()
    };
    assert!(answered().accept(Some(Equivalence::SAME)).is_ok());
    let r = |v| answered().accept(v).unwrap_err().reason;
    assert_eq!(r(Some(Equivalence::DIFFERENT)), Reason::NotEquivalent);
    assert_eq!(
        r(Some(Equivalence::UNCERTAIN)),
        Reason::EquivalenceUncertain
    );
    assert_eq!(r(None), Reason::EquivalenceUncertain);
    // The fast accept needs no verdict.
    let fast = check(&apples(), SEED, outputs(&[json!(5), json!(3)]), CAP)
        .unwrap()
        .answer(&root(json!(8)))
        .unwrap();
    assert!(fast.checked().fast_accept());
    assert!(fast.accept(None).is_ok());
}

#[test]
fn huge_numbers_are_compared_exactly_not_saturated() {
    let e = entry("A star weighs {{1}} kg.", vec![scalar(Kind::Number)]).build();
    let q = |w: &str| format!("A star weighs {w} kg.");
    // Beyond i128: two different values never meet.
    assert!(check(&e, &q("1e200"), outputs(&[json!(1e200)]), CAP).is_ok());
    let r = check(&e, &q("1e200"), outputs(&[json!(2e200)]), CAP);
    assert_eq!(reason(r), Reason::ValueNotInQuestion);
    // A whole float below 2^127 equals its integral numeral.
    let two_126 = "85070591730234615865843651857942052864";
    assert!(check(&e, &q(two_126), outputs(&[json!(2f64.powi(126))]), CAP).is_ok());
    // A float leaf compares by value, as D37 does: i128::MAX is 2^127 as an f64; an integer
    // leaf beyond 2^53 compares exactly.
    let max = i128::MAX.to_string();
    assert!(check(&e, &q(&max), outputs(&[json!(2f64.powi(127))]), CAP).is_ok());
    let r = check(
        &e,
        &q("9007199254740993"),
        outputs(&[json!(9_007_199_254_740_992_u64)]),
        CAP,
    );
    assert_eq!(reason(r), Reason::ValueNotInQuestion);
}

#[test]
fn an_empty_slot_marker_is_text() {
    let four = [json!(4)];
    let r = render("a {{}} b {{1}}", &four, CAP).unwrap();
    assert_eq!(r.text, "a {{}} b 4");
}

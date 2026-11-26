//! Regressions from the round-1 review of PR #192 (each failed on 3c1c5e3). The finding is
//! named on each test.

use arc_build::{Kind, Shape};
use serde_json::json;

use super::{PROFILE, contract, entry, outputs, scalar};
use crate::{Calibration, CalibrationError, Fallback, Reason, check};

const CAP: usize = 32 * 1024;

fn reason(r: Result<crate::Checked, Fallback>) -> Reason {
    r.expect_err("expected a fallback").reason
}

fn root(answer: serde_json::Value) -> arc_core::Outputs {
    std::iter::once(("answer".to_owned(), answer)).collect()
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

// ---- Codex B1, tests M, security M: the rendering must not hide a different extraction ----

#[test]
fn embedded_list_delimiter_cannot_fast_accept_wrong_count() {
    let e = entry(
        "How many names are in this comma-separated list: {{1}}?",
        vec![contract(Kind::Text, Shape::List, None, None)],
    )
    .build();
    let q = "How many names are in this comma-separated list: Alice, Bob, Eve?";
    let wrong = check(&e, q, outputs(&[json!(["Alice, Bob", "Eve"])]), CAP);
    assert_eq!(reason(wrong), Reason::ValueType);
    // The right extraction passes, but a list slot never takes the fast accept.
    let right = check(&e, q, outputs(&[json!(["Alice", "Bob", "Eve"])]), CAP).unwrap();
    assert!(!right.fast_accept());
    assert_eq!(
        right.rendered(),
        r#"How many names are in this comma-separated list: ["Alice","Bob","Eve"]?"#
    );
    let r = right.answer(&root(json!(3))).unwrap().accept(None);
    assert_eq!(r.unwrap_err().reason, Reason::EquivalenceUncertain);
}

#[test]
fn table_rows_stay_visible_and_must_match_the_seed_columns() {
    let e = entry(
        "Each line is a quantity and a price: {{1}}. What is the total?",
        vec![contract(Kind::Number, Shape::Table, Some(0), None)],
    )
    .tested(vec![vec![json!([[2, 3.5], [4, 1.25]])]])
    .build();
    let q = "Each line is a quantity and a price: 2, 3.5, 4, 1.25. What is the total?";
    let right = check(&e, q, outputs(&[json!([[2, 3.5], [4, 1.25]])]), CAP).unwrap();
    assert!(!right.fast_accept());
    assert_eq!(
        right.rendered(),
        "Each line is a quantity and a price: [[2,3.5],[4,1.25]]. What is the total?"
    );
    for bad in [json!([[2, 3.5, 4, 1.25]]), json!([[2], [3.5, 4], [1.25]])] {
        assert_eq!(
            reason(check(&e, q, outputs(std::slice::from_ref(&bad)), CAP)),
            Reason::ValueType,
            "{bad}"
        );
    }
}

#[test]
fn adjacent_list_slots_render_apart_and_never_fast_accept() {
    let list = contract(Kind::Integer, Shape::List, None, None);
    let e = entry(
        "Team A scored {{1}}, {{2}} were for team B.",
        vec![list.clone(), list],
    )
    .build();
    let q = "Team A scored 1, 2, 3 were for team B.";
    let one = check(&e, q, outputs(&[json!([1, 2]), json!([3])]), CAP).unwrap();
    let two = check(&e, q, outputs(&[json!([1]), json!([2, 3])]), CAP).unwrap();
    assert!(!one.fast_accept() && !two.fast_accept());
    assert_ne!(one.rendered(), two.rendered());
}

#[test]
fn a_text_value_cannot_carry_a_clause_a_quantity_or_a_list_boundary() {
    let n = contract(Kind::Integer, Shape::Scalar, Some(0), None);
    let e = entry(
        "{{1}} has {{2}} apples and buys {{3}} more. How many apples does {{1}} have?",
        vec![scalar(Kind::Text), n.clone(), n],
    )
    .tested(vec![vec![json!("Tom"), json!(5), json!(3)]])
    .build();
    for name in [
        "Tom, who first buys \u{FF17}\u{FF10} apples,",
        "Tom, who first buys a hundred apples,",
        "Tom (after 7dozen more arrive)",
        "Tom who first buys a hundred apples",
        "Tom who eats Seven",
        "Tom; Ann",
        "Tom\u{2028}Ann",
        "Agent 007",
    ] {
        let q = format!("{name} has 5 apples and buys 3 more. How many apples does {name} have?");
        let f = check(&e, &q, outputs(&[json!(name), json!(5), json!(3)]), CAP).unwrap_err();
        assert_eq!(f.reason, Reason::ValueType, "{name:?}");
        assert_eq!(
            (f.values.iter().map(|v| v.d3).collect::<Vec<_>>()),
            [false, true, true],
            "{name:?}: per-value D3"
        );
    }
    // The text rule holds in every shape (a record's values here).
    let e = entry(
        "Who is where: {{1}}?",
        vec![contract(Kind::Text, Shape::Record, None, None)],
    )
    .build();
    let r = check(
        &e,
        "Who is where: x?",
        outputs(&[json!({"a": "Room 5"})]),
        CAP,
    );
    assert_eq!(reason(r), Reason::ValueType);
}

#[test]
fn text_leaf_with_padding_is_found_trimmed() {
    let e = entry(
        "{{1}} has {{2}} apples.",
        vec![scalar(Kind::Text), scalar(Kind::Integer)],
    )
    .build();
    let c = check(
        &e,
        "Alice has 5 apples.",
        outputs(&[json!(" Alice "), json!(5)]),
        CAP,
    );
    assert!(c.is_ok());
}

#[test]
fn text_leaves_are_matched_in_one_pass_whatever_their_number() {
    // A 64 x 64 table of distinct text cells against a long question: every cell found.
    let rows: Vec<Vec<String>> = (0..64)
        .map(|r| {
            (0..64)
                .map(|c| format!("w{}x{}", letters(r), letters(c)))
                .collect()
        })
        .collect();
    let mut q = "Count: ".to_owned();
    for row in &rows {
        q.push_str(&row.join(" "));
        q.push(' ');
    }
    let e = entry(
        "Count: {{1}}",
        vec![contract(Kind::Text, Shape::Table, None, None)],
    )
    .build();
    let c = check(&e, &q, outputs(&[json!(rows)]), 1 << 20).unwrap();
    assert_eq!(c.accounting().not_in_question, 0);
    // One cell missing from the question is found missing.
    let q = q.replacen("wbaxba ", "", 1);
    assert_eq!(
        reason(check(&e, &q, outputs(&[json!(rows)]), 1 << 20)),
        Reason::ValueNotInQuestion
    );
}

/// `n` in base 26 with letters (no digits: text leaves hold none).
fn letters(mut n: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, char::from(b'a' + u8::try_from(n % 26).unwrap()));
        n /= 26;
        if n == 0 {
            return s;
        }
    }
}

// ---- security m1, tests m1: quantities D37 cannot read ----

#[test]
fn unread_quantities_are_unexplained() {
    for extra in [
        "then 7more",
        "then 4kg more",
        "then \u{FF17} more",
        "then \u{0667} more",
        "then \u{1D7D5} more",
        "then \u{00BD} more",
        "then a hundred more",
        "then thirty more",
        "then eats 2kg of them",
        "then triples them 3x",
        "then loses the 2nd",
    ] {
        let q = format!("Tom has 5 apples and buys 3 more, {extra}. How many apples does he have?");
        let f = check(&apples(), &q, outputs(&[json!(5), json!(3)]), CAP).unwrap_err();
        assert_eq!(f.reason, Reason::UnexplainedNumber, "{extra}");
        assert_eq!(f.accounting.unwrap().unexplained, 1, "{extra}");
    }
    // Recorded residual: lookalike letters (a Cyrillic o) pass D4; T's equivalence call guards.
    let q = "Tom has 5 apples and buys 3 more, then tw\u{043E} more. How many apples does he have?";
    let c = check(&apples(), q, outputs(&[json!(5), json!(3)]), CAP).unwrap();
    assert!(!c.fast_accept());
}

#[test]
fn unread_quantities_in_the_template_are_partnered_by_the_question() {
    let e = entry(
        "A hundred people put {{1}} apples on the 2nd shelf.",
        vec![scalar(Kind::Integer)],
    )
    .build();
    let q = "A hundred people put 5 apples on the 2nd shelf.";
    assert!(
        check(&e, q, outputs(&[json!(5)]), CAP)
            .unwrap()
            .fast_accept()
    );
    let q = "Ninety people put 5 apples on the 2nd shelf.";
    let f = check(&e, q, outputs(&[json!(5)]), CAP).unwrap_err();
    assert_eq!(f.reason, Reason::ValueNotInQuestion);
    assert_eq!(f.accounting.unwrap().unexplained, 1);
}

// ---- Codex M1, rust m1: keys compare as D37 does ----

#[test]
fn fractional_question_numeral_cannot_partner_integer_one() {
    let e = entry("Tom has {{1}} apples.", vec![scalar(Kind::Integer)]).build();
    let f = check(
        &e,
        "Tom has 1.0000000000000001 apples.",
        outputs(&[json!(1)]),
        CAP,
    )
    .unwrap_err();
    assert_eq!(f.reason, Reason::ValueNotInQuestion);
    assert_eq!(
        f.values.iter().map(|v| v.d4).collect::<Vec<_>>(),
        [Some(false)]
    );
}

#[test]
fn a_whole_float_leaf_matches_its_numeral_by_value() {
    let e = entry("A star weighs {{1}} kg.", vec![scalar(Kind::Number)]).build();
    let q = |w: &str| format!("A star weighs {w} kg.");
    for (written, value) in [
        ("1e23", 1e23),
        ("100000000000000000000000", 1e23),
        ("18446744073709551616", 2f64.powi(64)),
        ("9223372036854775808", 2f64.powi(63)),
        ("-9223372036854775808", -(2f64.powi(63))),
        ("-9223372036854777856", -(2f64.powi(63)) - 2048.0),
    ] {
        let c = check(&e, &q(written), outputs(&[json!(value)]), CAP);
        assert!(c.is_ok(), "{written}: {:?}", c.err());
    }
}

// ---- rust m4, spec M3: the served answer is canonical ----

#[test]
fn an_integer_answer_is_served_canonical() {
    let c = check(
        &apples(),
        "Tom has 5 apples and buys 3 more. How many apples does he have?",
        outputs(&[json!(5), json!(3)]),
        CAP,
    )
    .unwrap();
    let served = c.answer(&root(json!(8.0))).unwrap().accept(None).unwrap();
    assert_eq!(served.answer().to_string(), "8");
}

// ---- rust m6: per-value outcomes for 08f's log ----

#[test]
fn a_refusal_keeps_each_values_d3_and_d4() {
    let f = check(
        &apples(),
        "Tom has 5 apples and buys 3 more.",
        outputs(&[json!(-5), json!(3)]),
        CAP,
    )
    .unwrap_err();
    assert_eq!(f.reason, Reason::ValueRange);
    let got: Vec<(bool, Option<bool>)> = f.values.iter().map(|v| (v.d3, v.d4)).collect();
    assert_eq!(got, [(false, None), (true, None)]);
    let f = check(
        &apples(),
        "Tom has 5 apples and buys 3 more.",
        outputs(&[json!(5), json!(4)]),
        CAP,
    )
    .unwrap_err();
    assert_eq!(f.reason, Reason::ValueNotInQuestion);
    let got: Vec<(bool, Option<bool>)> = f.values.iter().map(|v| (v.d3, v.d4)).collect();
    assert_eq!(got, [(true, Some(true)), (true, Some(false))]);
}

// ---- calibration: Codex M2, M7, m1; rust m2; security m2 ----

fn file(profile: &str, min_score: &str, min_margin: &str) -> String {
    format!(
        r#"{{"format": "arc-serve-calibration", "version": 1, "profile": "{profile}", "min_score": {min_score}, "min_margin": {min_margin}}}"#
    )
}

#[test]
fn a_positional_array_is_not_a_calibration_file() {
    let array = format!(r#" ["arc-serve-calibration", 1, "{PROFILE}", 0.8, 0.1]"#);
    let err = Calibration::parse(array.as_bytes(), PROFILE).unwrap_err();
    assert!(matches!(err, CalibrationError::NotAnObject), "{err}");
}

#[test]
fn a_margin_that_rounds_to_two_is_refused() {
    let err = Calibration::parse(file(PROFILE, "0.5", "1.99999999").as_bytes(), PROFILE);
    assert!(
        matches!(err, Err(CalibrationError::MinMargin(_))),
        "{err:?}"
    );
    let ok = Calibration::parse(file(PROFILE, "0.5", "1.999").as_bytes(), PROFILE).unwrap();
    assert!(ok.min_margin() < 2.0);
}

#[test]
fn parse_errors_echo_nothing_from_the_file() {
    let bytes = b"{\"\\u001b[2J\\u001b]0;pwned\\u0007\\nFAKE: profile ok\": 1}";
    let err = Calibration::parse(bytes, PROFILE).unwrap_err();
    assert!(matches!(err, CalibrationError::Parse { .. }), "{err}");
    let shown = err.to_string();
    assert!(
        !shown.contains("FAKE") && !shown.chars().any(char::is_control),
        "{shown:?}"
    );
}

#[test]
fn a_bad_embedder_profile_is_refused_unechoed() {
    let err =
        Calibration::parse(file(PROFILE, "0.5", "0.1").as_bytes(), "bad\nprofile").unwrap_err();
    assert!(matches!(err, CalibrationError::EmbedderProfile), "{err}");
    assert!(!err.to_string().contains("bad"));
}

// ---- mutant kills for the new rules ----

#[test]
fn a_list_slot_never_fast_accepts_even_when_the_rendering_equals_the_question() {
    let e = entry(
        "Count {{1}}",
        vec![contract(Kind::Text, Shape::List, None, None)],
    )
    .build();
    let q = r#"Count ["a","b"]"#;
    let c = check(&e, q, outputs(&[json!(["a", "b"])]), CAP).unwrap();
    assert_eq!(c.rendered(), q);
    assert!(!c.fast_accept());
}

#[test]
fn a_ragged_table_is_refused_even_when_its_first_row_has_the_seed_width() {
    let table = || contract(Kind::Number, Shape::Table, None, None);
    let e = entry("Rows: {{1}}.", vec![table()])
        .tested(vec![vec![json!([[1, 2]])]])
        .build();
    let r = check(
        &e,
        "Rows: 2, 3.5, 4.",
        outputs(&[json!([[2, 3.5], [4]])]),
        CAP,
    );
    assert_eq!(reason(r), Reason::ValueType);
    // Without a seed table, only rectangularity is required.
    let e = entry("Rows: {{1}}.", vec![table()]).build();
    let r = check(
        &e,
        "Rows: 2, 3.5, 4.",
        outputs(&[json!([[2, 3.5, 4]])]),
        CAP,
    );
    assert!(r.is_ok());
}

#[test]
fn number_words_are_counted_but_unread_digits_are_not() {
    let count = |extra: &str| {
        let q = format!("Tom has 5 apples and buys 3 more, {extra}. How many apples does he have?");
        let f = check(&apples(), &q, outputs(&[json!(5), json!(3)]), CAP).unwrap_err();
        f.accounting.unwrap().number_words
    };
    assert_eq!(count("then 4kg"), 0);
    assert_eq!(count("then thirty"), 1);
    assert_eq!(count("then Twelve"), 1);
}

#[test]
fn one_to_twenty_partner_their_values() {
    let e = entry("Tom has {{1}} apples.", vec![scalar(Kind::Integer)]).build();
    for (word, n) in [("one", 1), ("seven", 7), ("Twelve", 12), ("twenty", 20)] {
        let q = format!("Tom has {word} apples.");
        assert!(check(&e, &q, outputs(&[json!(n)]), CAP).is_ok(), "{word}");
        let r = check(&e, &q, outputs(&[json!(n + 1)]), CAP);
        assert_eq!(reason(r), Reason::ValueNotInQuestion, "{word}");
    }
}

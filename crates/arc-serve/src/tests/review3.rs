//! Regressions from the round-3 reviews of PR #192 (security R3-F1, tests m1, m2, n1 at
//! 9b87208): D5 amended in round 3, the fast accept needs the entry's text values, taken
//! together, to equal the text values at the same slots of one tested tuple. No lexical rule
//! on a text value remains.

use arc_build::{Kind, Shape};
use serde_json::{Value, json};

use super::{contract, entry, outputs, scalar};
use crate::{Reason, check};

const CAP: usize = 32 * 1024;

const TEMPLATE: &str =
    "{{1}} has {{2}} apples and buys {{3}} more. How many apples does {{1}} have?";

fn named(tested: Vec<Vec<Value>>) -> std::sync::Arc<arc_build::EntryRecord> {
    let n = scalar(Kind::Integer);
    entry(TEMPLATE, vec![scalar(Kind::Text), n.clone(), n])
        .tested(tested)
        .build()
}

fn root() -> arc_core::Outputs {
    std::iter::once(("answer".to_owned(), json!(8))).collect()
}

fn question(name: &str, had: u32, bought: u32) -> String {
    format!("{name} has {had} apples and buys {bought} more. How many apples does {name} have?")
}

fn seed() -> Vec<Vec<Value>> {
    vec![vec![json!("Eve"), json!(2), json!(1)]]
}

/// Checks `name` on the seed-only entry: it must pass every check, not fast-accept, and
/// serve only through T's `Same` (no verdict is `equivalence-uncertain`).
fn takes_the_equivalence_call(name: &str) {
    let e = named(seed());
    let values = outputs(&[json!(name), json!(5), json!(3)]);
    let checked = check(&e, &question(name, 5, 3), values, CAP).unwrap();
    assert!(!checked.fast_accept(), "{name}");
    let answered = checked.answer(&root()).unwrap();
    assert_eq!(
        answered.accept(None).unwrap_err().reason,
        Reason::EquivalenceUncertain,
        "{name}"
    );
}

// ---- security R3-F1: hyphen chains, scripts without spaces, compatibility letters ----

#[test]
fn security_round_3_names_take_the_equivalence_call() {
    for name in [
        "Tom-who-ate-them",
        "Tom-whose-apples-were-all-stolen",
        "Tom-who-then-loses-all-of-them",
        "Tom's-sisters-who-share-them",
        "汤姆的苹果后来全被偷了",
        "トムは後で全部食べた",
        "Tom-then-buys-𝐭𝐰𝐞𝐧𝐭𝐲-more",
        "Tom-then-buys-ⓣⓦⓔⓝⓣⓨ-more",
        "Tom-then-buys-ᴛᴡᴇɴᴛʏ-more",
        "Tom-then-buys-tw\u{0435}nty-more",
    ] {
        takes_the_equivalence_call(name);
    }
}

#[test]
fn a_new_plain_name_takes_the_equivalence_call() {
    // The intended cost of the round-3 rule: one T call for a name the build never tested.
    for name in ["Ann", "Tom", "Jean-Luc", "O'Brien"] {
        takes_the_equivalence_call(name);
    }
}

// ---- positives ----

#[test]
fn the_seed_question_fast_accepts() {
    let e = named(seed());
    let values = outputs(&[json!("Eve"), json!(2), json!(1)]);
    let c = check(&e, &question("Eve", 2, 1), values, CAP).unwrap();
    assert!(c.fast_accept());
    assert!(c.answer(&root()).unwrap().accept(None).is_ok());
}

#[test]
fn witnessed_text_values_with_new_numbers_fast_accept() {
    // Eve was tested with (2, 1); serving her with (5, 3) is extrapolated but fast-accepts.
    let e = named(seed());
    let values = outputs(&[json!("Eve"), json!(5), json!(3)]);
    assert!(
        check(&e, &question("Eve", 5, 3), values, CAP)
            .unwrap()
            .fast_accept()
    );
    // Any tested tuple may witness, not only the seed.
    let name = "Tom-who-ate-them";
    let e = named(vec![
        vec![json!("Eve"), json!(2), json!(1)],
        vec![json!(name), json!(4), json!(4)],
    ]);
    let values = outputs(&[json!(name), json!(5), json!(3)]);
    assert!(
        check(&e, &question(name, 5, 3), values, CAP)
            .unwrap()
            .fast_accept()
    );
}

#[test]
fn entries_without_text_slots_are_unchanged() {
    let n = scalar(Kind::Integer);
    let e = entry(
        "Tom has {{1}} apples and buys {{2}} more. How many apples does he have?",
        vec![n.clone(), n],
    )
    .tested(vec![vec![json!(2), json!(1)]])
    .build();
    let q = "Tom has 5 apples and buys 3 more. How many apples does he have?";
    let c = check(&e, q, outputs(&[json!(5), json!(3)]), CAP).unwrap();
    assert!(c.fast_accept());
}

// ---- tests m1: two text slots joined by `-` ----

#[test]
fn hyphen_joined_text_slots_take_the_equivalence_call_either_split() {
    let (text, int) = (scalar(Kind::Text), scalar(Kind::Integer));
    let e = entry(
        "{{1}}-{{2}} owns {{3}} cars.",
        vec![text.clone(), text, int],
    )
    .tested(vec![vec![json!("Ann"), json!("Lee"), json!(1)]])
    .build();
    let q = "Jean-Luc-Picard owns 2 cars.";
    for (first, second) in [("Jean-Luc", "Picard"), ("Jean", "Luc-Picard")] {
        let values = outputs(&[json!(first), json!(second), json!(2)]);
        let c = check(&e, q, values, CAP).unwrap();
        assert!(!c.fast_accept(), "{first} / {second}");
    }
    // The tested pair itself, with a new number, still fast-accepts.
    let values = outputs(&[json!("Ann"), json!("Lee"), json!(2)]);
    let c = check(&e, "Ann-Lee owns 2 cars.", values, CAP).unwrap();
    assert!(c.fast_accept());
}

// ---- tests n1: the text values must come from one tuple ----

#[test]
fn text_slots_witnessed_by_different_tuples_take_the_equivalence_call() {
    let (text, int) = (scalar(Kind::Text), scalar(Kind::Integer));
    let e = entry(
        "{{1}} and {{2}} share {{3}} apples equally. How many apples does each get?",
        vec![text.clone(), text, int],
    )
    .tested(vec![
        vec![json!("Tom and Jerry"), json!("Eve"), json!(4)],
        vec![json!("Ann"), json!("Jerry and Bob"), json!(4)],
    ])
    .build();
    let q = |a: &str, b: &str| {
        format!("{a} and {b} share 6 apples equally. How many apples does each get?")
    };
    // One tuple witnesses both text values: fast accept.
    for (first, second) in [("Tom and Jerry", "Eve"), ("Ann", "Jerry and Bob")] {
        let values = outputs(&[json!(first), json!(second), json!(6)]);
        let c = check(&e, &q(first, second), values, CAP).unwrap();
        assert!(c.fast_accept(), "{first} / {second}");
    }
    // Each value witnessed at its slot, but by different tuples: the equivalence call.
    let (first, second) = ("Tom and Jerry", "Jerry and Bob");
    let values = outputs(&[json!(first), json!(second), json!(6)]);
    let c = check(&e, &q(first, second), values, CAP).unwrap();
    assert!(!c.fast_accept());
    // The cross-tuple splits of tests n1: neither fast-accepts.
    let question = q("Tom and Jerry", "Bob");
    for (first, second) in [("Tom and Jerry", "Bob"), ("Tom", "Jerry and Bob")] {
        let values = outputs(&[json!(first), json!(second), json!(6)]);
        let c = check(&e, &question, values, CAP).unwrap();
        assert!(!c.fast_accept(), "{first} / {second}");
    }
}

// ---- the witness is the tuple's values at the same slots, compared by value ----

#[test]
fn a_tuple_witness_is_by_value_and_by_slot() {
    let (text, int) = (scalar(Kind::Text), scalar(Kind::Integer));
    let e = entry(
        "{{1}} gives {{2}} {{3}} apples. How many apples does {{2}} have?",
        vec![text.clone(), text, int],
    )
    .tested(vec![vec![json!("Ann"), json!("Bob"), json!(1)]])
    .build();
    // The tested values swapped between the slots are no witness.
    let q = "Bob gives Ann 3 apples. How many apples does Ann have?";
    let values = outputs(&[json!("Bob"), json!("Ann"), json!(3)]);
    assert!(!check(&e, q, values, CAP).unwrap().fast_accept());
    // Case differs: no witness.
    let q = "ann gives Bob 3 apples. How many apples does Bob have?";
    let values = outputs(&[json!("ann"), json!("Bob"), json!(3)]);
    assert!(!check(&e, q, values, CAP).unwrap().fast_accept());
    let q = "Ann gives Bob 3 apples. How many apples does Bob have?";
    let values = outputs(&[json!("Ann"), json!("Bob"), json!(3)]);
    assert!(check(&e, q, values, CAP).unwrap().fast_accept());
}

// ---- M5/09c C2 (#223 Codex B2; D68 e) ----

/// The fast accept compares exactly, apart from leading and trailing whitespace: a question
/// whose whitespace run inside a quoted text differs (`"A B"` for the template's `"A  B"`) is
/// not fast-accepted, so it takes the equivalence call; the exact question and one with extra
/// whitespace at its ends are fast-accepted.
#[test]
fn quoted_whitespace_change_cannot_fast_accept() {
    let e = entry(
        "Is \"A  B\" the label of box {{1}}?",
        vec![scalar(Kind::Integer)],
    )
    .tested(vec![vec![json!(3)]])
    .build();
    let fast = |q: &str| {
        check(&e, q, outputs(&[json!(3)]), CAP)
            .unwrap()
            .fast_accept()
    };
    assert!(!fast("Is \"A B\" the label of box 3?"));
    assert!(!fast("Is \"A\nB\" the label of box 3?"));
    assert!(!fast("Is \"A \u{a0}B\" the label of box 3?"));
    assert!(fast("Is \"A  B\" the label of box 3?"));
    assert!(fast(" \n Is \"A  B\" the label of box 3?\t "));
}

// ---- M5/09c C1, round-1 triage (lead Codex #3, security M1; D68 d) ----

/// The entry `arc-build`'s `stage2_operator_cannot_witness_a_different_question` saves, field
/// for field as its build half asserts (`WITNESS_TEMPLATE` there): the picker's text value is
/// slot 3, after the two numbers, and the answer is a non-negative number.
const WITNESS_TEMPLATE: &str = "QUERY-SENTINEL {{3}} picks {{1}} apples in the morning and {{2}} \
                                times as many in the afternoon. How many apples does she pick?";

fn witness_entry(tested: Vec<Vec<Value>>) -> std::sync::Arc<arc_build::EntryRecord> {
    let non_negative = |kind| contract(kind, Shape::Scalar, Some(0), None);
    entry(
        WITNESS_TEMPLATE,
        vec![
            non_negative(Kind::Integer),
            non_negative(Kind::Number),
            scalar(Kind::Text),
        ],
    )
    .answer(non_negative(Kind::Number), Some("total apples picked"))
    .tested(tested)
    .build()
}

/// Serve's half of `arc-build`'s `stage2_operator_cannot_witness_a_different_question`, on the
/// entry that build saves (09c r2 G4, lead Codex r2 #2): a Stage 2 tuple holding a text the
/// seed question never says (`Ann` for the seed's `Maya`, at slot 3) made that text a witness,
/// so the `Ann` question was fast-accepted with an answer the root never computed for it. The
/// build now keeps only tuples that render the seed question back (the seed's own here), and
/// the same question, extracted in its real slot order, takes the equivalence call.
#[test]
fn stage2_operator_cannot_witness_a_different_question() {
    let q = "QUERY-SENTINEL Ann picks 24 apples in the morning and 0.5 times as many in the \
             afternoon. How many apples does she pick?";
    let values = || outputs(&[json!(24), json!(0.5), json!("Ann")]);
    let seed = || vec![vec![json!(24), json!(0.5), json!("Maya")]];
    let answer: arc_core::Outputs =
        std::iter::once(("total apples picked".to_owned(), json!(36))).collect();
    // Before 09c's witness rule: the seed tuple and T's wrong extraction.
    let mut before = seed();
    before.push(vec![json!(24), json!(0.5), json!("Ann")]);
    assert!(
        check(&witness_entry(before), q, values(), CAP)
            .unwrap()
            .fast_accept()
    );
    // What the build writes now: the seed's tuple alone.
    let checked = check(&witness_entry(seed()), q, values(), CAP).unwrap();
    assert!(!checked.fast_accept());
    assert_eq!(
        checked
            .answer(&answer)
            .unwrap()
            .accept(None)
            .unwrap_err()
            .reason,
        Reason::EquivalenceUncertain
    );
}

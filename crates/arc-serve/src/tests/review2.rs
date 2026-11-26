//! Regressions from the round-2 review of PR #192 (the reviewer proofs of concept failed on
//! 0de8f43): D5's fast accept needed single-word or witnessed text values (round 3 dropped the
//! single-word path: see `review3`, whose rule the assertions here now follow); D4 folds
//! full-width letters and knows more quantity words.

use arc_build::Kind;
use serde_json::{Value, json};

use super::{entry, outputs, scalar};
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

fn question(name: &str) -> String {
    format!("{name} has 5 apples and buys 3 more. How many apples does {name} have?")
}

/// The fast accept for `name` on an entry that tested `tested`, or the refusal.
fn fast(name: &str, tested: Vec<Vec<Value>>) -> Result<bool, Reason> {
    let e = named(tested);
    let values = outputs(&[json!(name), json!(5), json!(3)]);
    check(&e, &question(name), values, CAP)
        .map(|c| c.fast_accept())
        .map_err(|f| f.reason)
}

fn seed() -> Vec<Vec<Value>> {
    vec![vec![json!("Ann"), json!(2), json!(1)]]
}

// ---- security R2-F1: a text slot absorbs a clause, so the rendering equals the question ----

#[test]
fn a_clause_in_a_text_value_never_serves_without_t() {
    for name in [
        "Tom (whose apples are then all stolen)",
        "Tom (who already ate the ones he bought)",
    ] {
        let e = named(seed());
        let values = outputs(&[json!(name), json!(5), json!(3)]);
        let checked = check(&e, &question(name), values, CAP).unwrap();
        assert!(!checked.fast_accept(), "{name}");
        let served = checked.answer(&root()).unwrap().accept(None);
        assert_eq!(
            served.unwrap_err().reason,
            Reason::EquivalenceUncertain,
            "{name}"
        );
    }
}

#[test]
fn a_clause_with_a_quantity_word_is_refused_outright() {
    // `couple` is now an out-of-table number word; full-width `ｔｗｅｎｔｙ` folds to `twenty`.
    for name in [
        "Tom (who first buys a couple of crates)",
        "Tom (who then buys ｔｗｅｎｔｙ more)",
    ] {
        assert_eq!(fast(name, seed()), Err(Reason::ValueType), "{name}");
    }
}

#[test]
fn single_words_no_longer_fast_accept_without_a_witness() {
    // Inverted in round 3 (D5 amended): the single-word path is gone, so a name the build
    // never tested takes the equivalence call however short it is.
    for name in [
        "Tom",
        "Jean-Luc",
        "O'Brien",
        "Zoë",
        "Ｔｏｍ",
        "Jean－Luc",
        "O＇Brien",
        &"a".repeat(32),
    ] {
        assert_eq!(fast(name, seed()), Ok(false), "{name}");
    }
}

#[test]
fn anything_else_needs_the_equivalence_call() {
    let long = "a".repeat(33);
    for name in [
        "Mary Ann",
        "-Tom",
        "Tom-",
        "O''Brien",
        "Jean--Luc",
        "Tom.",
        "Tom_Lee",
        "(Tom)",
        "Tom ",
        long.as_str(),
    ] {
        assert_eq!(fast(name, seed()), Ok(false), "{name:?}");
    }
}

#[test]
fn a_witnessed_text_value_fast_accepts_only_at_its_own_slot() {
    let witnessed = vec![vec![json!("Mary Ann"), json!(2), json!(1)]];
    assert_eq!(fast("Mary Ann", witnessed), Ok(true));
    // Equal by value, case included.
    let other_case = vec![vec![json!("mary ann"), json!(2), json!(1)]];
    assert_eq!(fast("Mary Ann", other_case), Ok(false));
    // The same string at another slot is no witness.
    let e = entry(
        "{{1}} gives {{2}} {{3}} apples. How many apples does {{2}} have?",
        vec![
            scalar(Kind::Text),
            scalar(Kind::Text),
            scalar(Kind::Integer),
        ],
    )
    .tested(vec![vec![json!("Mary Ann"), json!("Bob"), json!(1)]])
    .build();
    let q = "Bob gives Mary Ann 3 apples. How many apples does Mary Ann have?";
    let values = outputs(&[json!("Bob"), json!("Mary Ann"), json!(3)]);
    assert!(!check(&e, q, values, CAP).unwrap().fast_accept());
}

// ---- security R2-F2: quantity spellings D4 did not read ----

#[test]
fn more_quantity_spellings_are_unexplained_numbers() {
    let n = scalar(Kind::Integer);
    let e = entry(
        "Tom has {{1}} apples and buys {{2}} more. How many apples does he have?",
        vec![n.clone(), n],
    )
    .tested(vec![vec![json!(5), json!(3)]])
    .build();
    for extra in [
        "ｔｗｏ",
        "Ｔｗｅｌｖｅ",
        "a couple",
        "a pair",
        "a score",
        "several",
        "tenfold",
        "TWOFOLD",
        "XII",
        "IV",
        "MCM",
    ] {
        let q = format!(
            "Tom has 5 apples and buys 3 more, then {extra} more. How many apples does he have?"
        );
        let r = check(&e, &q, outputs(&[json!(5), json!(3)]), CAP);
        assert_eq!(
            r.map(|_| ()).unwrap_err().reason,
            Reason::UnexplainedNumber,
            "{extra}"
        );
    }
}

#[test]
fn quantity_lookalikes_that_stay_plain_words() {
    // Bounded false misses: `-fold` needs a number-word stem, Roman numerals are upper case
    // and two letters or more.
    let n = scalar(Kind::Integer);
    let e = entry(
        "Tom has {{1}} apples and buys {{2}} more. How many apples does he have?",
        vec![n.clone(), n],
    )
    .tested(vec![vec![json!(5), json!(3)]])
    .build();
    for word in [
        "unfold", "scaffold", "tenders", "fold", "mild", "civil", "I", "Mix", "V",
    ] {
        let q = format!("Tom has 5 apples and buys 3 more {word}. How many apples does he have?");
        assert!(
            check(&e, &q, outputs(&[json!(5), json!(3)]), CAP).is_ok(),
            "{word}"
        );
    }
}

#[test]
fn a_full_width_number_word_partners_its_value() {
    let n = scalar(Kind::Integer);
    let e = entry(
        "Tom has {{1}} apples and buys {{2}} more. How many apples does he have?",
        vec![n.clone(), n],
    )
    .tested(vec![vec![json!(5), json!(3)]])
    .build();
    let q = "Tom has ｆｉｖｅ apples and buys 3 more. How many apples does he have?";
    let c = check(&e, q, outputs(&[json!(5), json!(3)]), CAP).unwrap();
    assert_eq!(c.accounting().number_words, 1);
    assert!(!c.fast_accept());
}

#[test]
fn the_four_security_names_never_fast_accept() {
    // R2-F1 as reported: each name, read off the question, must not fast-accept (either the
    // equivalence call or a `value-type` refusal).
    for name in [
        "Tom (whose apples are then all stolen)",
        "Tom (who already ate the ones he bought)",
        "Tom (who first buys a couple of crates)",
        "Tom (who then buys ｔｗｅｎｔｙ more)",
    ] {
        assert_ne!(fast(name, seed()), Ok(true), "{name}");
    }
}

#[test]
fn a_witnessed_clause_still_fast_accepts() {
    // The case the spec allows: a multi-word value a tested tuple already holds at this slot
    // was seen by the build, so it fast-accepts.
    let name = "Tom (whose apples are then all stolen)";
    let witnessed = vec![vec![json!(name), json!(2), json!(1)]];
    assert_eq!(fast(name, witnessed), Ok(true));
}

#[test]
fn quantity_spellings_in_a_text_leaf_are_value_type() {
    for name in [
        "ｔｗｏ",
        "ｔｗｅｎｔｙ",
        "couple",
        "pair",
        "score",
        "several",
        "tenfold",
        "XII",
        "Tom XII",
    ] {
        assert_eq!(fast(name, seed()), Err(Reason::ValueType), "{name}");
    }
}

#[test]
fn upper_case_words_made_of_roman_letters_are_read_as_numerals() {
    // D5 amended: Roman numerals of two letters or more. The rule reads any upper-case token
    // of I V X L C D M letters, so `MIX`, `DID`, `CIVIL` are refused like `XII`: a bounded
    // false miss towards S. The single letter `I` (the pronoun) and lower or mixed case
    // (`mix`, `Did`, `civil`) stay plain words.
    let n = scalar(Kind::Integer);
    let e = entry(
        "Tom has {{1}} apples and buys {{2}} more. How many apples does he have?",
        vec![n.clone(), n],
    )
    .tested(vec![vec![json!(5), json!(3)]])
    .build();
    let q =
        |w: &str| format!("Tom has 5 apples and buys 3 more {w}. How many apples does he have?");
    for word in ["MIX", "DID", "CIVIL"] {
        let r = check(&e, &q(word), outputs(&[json!(5), json!(3)]), CAP);
        assert_eq!(
            r.map(|_| ()).unwrap_err().reason,
            Reason::UnexplainedNumber,
            "{word}"
        );
        assert_eq!(fast(word, seed()), Err(Reason::ValueType), "{word}");
    }
    for word in ["I", "mix", "Did", "civil"] {
        let r = check(&e, &q(word), outputs(&[json!(5), json!(3)]), CAP);
        assert!(r.is_ok(), "{word}");
    }
    assert_eq!(
        fast("Did", seed()),
        Ok(false),
        "round 3: no single-word path"
    );
}

// ---- tests reviewer r2 MINOR 1: adjacent text slots trade words ----

#[test]
fn adjacent_text_slots_that_trade_words_take_the_equivalence_call() {
    let (text, int) = (scalar(Kind::Text), scalar(Kind::Integer));
    let e = entry(
        "{{1}} and {{2}} share {{3}} apples equally. How many apples does each get?",
        vec![text.clone(), text.clone(), int.clone()],
    )
    .tested(vec![vec![json!("Ann"), json!("Eve"), json!(4)]])
    .build();
    let q = "Tom and Jerry and Bob share 6 apples equally. How many apples does each get?";
    for (first, second) in [("Tom and Jerry", "Bob"), ("Tom", "Jerry and Bob")] {
        let c = check(
            &e,
            q,
            outputs(&[json!(first), json!(second), json!(6)]),
            CAP,
        )
        .unwrap();
        assert!(!c.fast_accept(), "{first} / {second}");
    }

    let e = entry(
        "{{1}} {{2}} owns {{3}} cars.",
        vec![text.clone(), text, int],
    )
    .tested(vec![vec![json!("Ann"), json!("Lee"), json!(1)]])
    .build();
    let q = "Mary Ann Lee owns 2 cars.";
    for (first, second) in [("Mary Ann", "Lee"), ("Mary", "Ann Lee")] {
        let c = check(
            &e,
            q,
            outputs(&[json!(first), json!(second), json!(2)]),
            CAP,
        )
        .unwrap();
        assert!(!c.fast_accept(), "{first} / {second}");
    }
}

// ---- tests reviewer r2 MINOR 2: a slot glued to a unit ----

#[test]
fn a_slot_glued_to_a_unit_misses_safely() {
    // Lead's disposition: a safe miss towards S, pinned here; refusing such a template in
    // Phase 3 is deferred. The question's `5kg` is one unread token, the rendering's 5 a leaf,
    // so even the seed question never reaches the fast accept.
    let e = entry("A bag holds {{1}}kg of rice.", vec![scalar(Kind::Integer)])
        .tested(vec![vec![json!(5)]])
        .build();
    let r = check(&e, "A bag holds 5kg of rice.", outputs(&[json!(5)]), CAP);
    assert_eq!(
        r.map(|c| c.fast_accept()).unwrap_err().reason,
        Reason::ValueNotInQuestion
    );
}

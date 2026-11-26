//! Regressions from the round-2 review of PR #192 (the reviewer proofs of concept failed on 0de8f43): D5's fast
//! accept needs single-word or witnessed text values; D4 folds full-width letters and knows
//! more quantity words.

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
fn single_words_fast_accept() {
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
        assert_eq!(fast(name, seed()), Ok(true), "{name}");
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

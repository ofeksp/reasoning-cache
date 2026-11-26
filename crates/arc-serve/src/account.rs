//! D4: value accounting by occurrence (D67 c; user E2). The numbers of the question and the
//! numbers of the rendering must be equal as multisets of values, so the question holds no
//! quantity the cached reasoning ignores and T supplied no value the question lacks.

use std::collections::BTreeMap;

use arc_build::validate::{Numeral, contains_token, numerals};
use serde_json::Number;

use crate::check::Accounting;
use crate::render::Rendering;

/// The fixed number-word table (D4): standalone, case-insensitive.
const NUMBER_WORDS: [(&str, Key); 24] = [
    ("half", Key::Float(HALF)),
    ("twice", Key::Exact(2)),
    ("double", Key::Exact(2)),
    ("dozen", Key::Exact(12)),
    ("one", Key::Exact(1)),
    ("two", Key::Exact(2)),
    ("three", Key::Exact(3)),
    ("four", Key::Exact(4)),
    ("five", Key::Exact(5)),
    ("six", Key::Exact(6)),
    ("seven", Key::Exact(7)),
    ("eight", Key::Exact(8)),
    ("nine", Key::Exact(9)),
    ("ten", Key::Exact(10)),
    ("eleven", Key::Exact(11)),
    ("twelve", Key::Exact(12)),
    ("thirteen", Key::Exact(13)),
    ("fourteen", Key::Exact(14)),
    ("fifteen", Key::Exact(15)),
    ("sixteen", Key::Exact(16)),
    ("seventeen", Key::Exact(17)),
    ("eighteen", Key::Exact(18)),
    ("nineteen", Key::Exact(19)),
    ("twenty", Key::Exact(20)),
];

/// The bits of 0.5 (`half`).
const HALF: u64 = 0.5f64.to_bits();

/// A number's value as a multiset key: exact when it is an integer that fits an `i128`, else
/// its `f64` bits (a whole `f64` is always exact, so `-0.0` is `0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Exact(i128),
    Float(u64),
}

impl Key {
    fn of_f64(x: f64) -> Self {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "x is whole and within ±2^127 (exclusive), where the cast is exact"
        )]
        if x.fract() == 0.0 && x.abs() < 2f64.powi(127) {
            return Key::Exact(x as i128);
        }
        Key::Float(x.to_bits())
    }

    fn of_numeral(n: Numeral) -> Self {
        n.exact.map_or_else(|| Self::of_f64(n.value), Key::Exact)
    }

    fn of_number(n: &Number) -> Self {
        let exact = (n.as_i64().map(i128::from)).or_else(|| n.as_u64().map(i128::from));
        exact.map_or_else(|| Self::of_f64(n.as_f64().unwrap_or(f64::NAN)), Key::Exact)
    }
}

/// The question's numbers: D37's numerals, then the standalone number words; and how many were
/// words.
fn question_numbers(question: &str) -> (Vec<Key>, usize) {
    let mut keys: Vec<Key> = numerals(question)
        .into_iter()
        .map(Key::of_numeral)
        .collect();
    let digits = keys.len();
    keys.extend(words(question));
    let words = keys.len() - digits;
    (keys, words)
}

/// The number words of `text`: tokens split at every character that is not alphanumeric or
/// `_`, compared ignoring case.
fn words(text: &str) -> impl Iterator<Item = Key> + '_ {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter_map(|token| {
            let token = token.to_lowercase();
            NUMBER_WORDS
                .iter()
                .find(|(w, _)| *w == token)
                .map(|&(_, k)| k)
        })
}

/// Counts each key of `a` that has no partner in `b` (multiset difference size).
fn unpartnered(a: &[Key], b: &[Key]) -> usize {
    let mut counts: BTreeMap<Key, usize> = BTreeMap::new();
    for k in b {
        *counts.entry(*k).or_default() += 1;
    }
    a.iter()
        .filter(|k| match counts.get_mut(k) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
        .count()
}

/// D4 on `question` and `rendering`: question numbers (numerals and words), rendering numbers
/// (the template's literal numerals and words, plus every numeric leaf of every slot
/// occurrence), compared as multisets; and every text leaf as a standalone case-insensitive
/// token of the question. Booleans are exempt.
pub(crate) fn account(question: &str, rendering: &Rendering) -> Accounting {
    let (asked, number_words) = question_numbers(question);
    let literal = question_numbers(&rendering.literal).0;
    let leaves = rendering.numbers.iter().map(Key::of_number);
    let rendered: Vec<Key> = literal.into_iter().chain(leaves).collect();
    let lower = question.to_lowercase();
    let missing_text = (rendering.texts.iter())
        .filter(|t| !contains_token(&lower, t.trim().to_lowercase().as_str()))
        .count();
    Accounting {
        question_numbers: asked.len(),
        number_words,
        unexplained: unpartnered(&asked, &rendered),
        not_in_question: unpartnered(&rendered, &asked) + missing_text,
    }
}

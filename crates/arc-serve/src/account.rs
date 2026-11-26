//! D4: value accounting by occurrence (D67 c; user E2). The numbers of the question and the
//! numbers of the rendering must be equal as multisets of values, so the question holds no
//! quantity the cached reasoning ignores and T supplied no value the question lacks.

use std::collections::BTreeMap;

use aho_corasick::AhoCorasick;
use arc_build::validate::{Numeral, is_standalone, numerals};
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

/// Number words outside the table (D4 amended): quantities D4 cannot value, so each is kept as
/// itself (partnered only by the same word in the template's text).
const OTHER_NUMBER_WORDS: [&str; 23] = [
    "zero",
    "thirty",
    "forty",
    "fifty",
    "sixty",
    "seventy",
    "eighty",
    "ninety",
    "hundred",
    "hundreds",
    "thousand",
    "thousands",
    "million",
    "millions",
    "billion",
    "billions",
    "trillion",
    "dozens",
    "thrice",
    "triple",
    "quarter",
    "quarters",
    "halves",
];

/// The bits of 0.5 (`half`).
const HALF: u64 = 0.5f64.to_bits();

/// A number's value as a multiset key, compared as D37 compares (D4 amended): `Exact` for a
/// JSON integer, a numeral that is exactly an integer a JSON integer can hold, and a whole
/// float leaf in that range; else the `f64` bits; `Unread` for a token D4 cannot value (a
/// numeric character outside a numeral, a number word outside the table), lower-cased.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Exact(i128),
    Float(u64),
    Unread(String),
}

/// The range of a JSON integer leaf (`i64` or `u64`), as floats: [-2^63, 2^64).
const JSON_INTEGERS: std::ops::Range<f64> =
    -9_223_372_036_854_775_808.0..18_446_744_073_709_551_616.0;

impl Key {
    fn of_numeral(n: &Numeral) -> Self {
        match n.exact {
            Some(i) if i64::try_from(i).is_ok() || u64::try_from(i).is_ok() => Key::Exact(i),
            // A fraction (`1.0000000000000001` is not the integer 1), or beyond any JSON
            // integer: only an equal float leaf matches.
            _ => Key::Float(n.value.to_bits()),
        }
    }

    fn of_number(n: &Number) -> Self {
        if let Some(i) = (n.as_i64().map(i128::from)).or_else(|| n.as_u64().map(i128::from)) {
            return Key::Exact(i);
        }
        let x = n.as_f64().unwrap_or(f64::NAN);
        #[allow(
            clippy::cast_possible_truncation,
            reason = "x is whole and within [-2^63, 2^64), where the cast is exact"
        )]
        if x.fract() == 0.0 && JSON_INTEGERS.contains(&x) {
            return Key::Exact(x as i128);
        }
        Key::Float(x.to_bits())
    }
}

/// What a word token (split at every character that is not alphanumeric or `_`) of text
/// outside the numerals counts as: a table word's value, or itself when it holds a numeric
/// character (`2kg`, `７`, `½`) or is a number word outside the table; else nothing.
fn token_key(token: &str) -> Option<Key> {
    if token.chars().any(char::is_numeric) {
        return Some(Key::Unread(token.to_lowercase()));
    }
    if let Some((_, key)) = NUMBER_WORDS
        .iter()
        .find(|(w, _)| w.eq_ignore_ascii_case(token))
    {
        return Some(key.clone());
    }
    (OTHER_NUMBER_WORDS
        .iter()
        .any(|w| w.eq_ignore_ascii_case(token)))
    .then(|| Key::Unread(token.to_ascii_lowercase()))
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
}

/// Whether a text leaf could move part of the question, or a list boundary, into a value (D4
/// amended, `value-type`): a numeric character, a number word of either list, `,`, `;` or a
/// line break.
pub(crate) fn text_leaf_refused(s: &str) -> bool {
    s.contains([',', ';', '\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'])
        || tokens(s).any(|t| token_key(t).is_some())
}

/// The numbers of `text` (a question or a literal piece of the template): D37's numerals, and
/// [`token_key`] of every word token outside them; and how many were number words.
fn numbers(text: &str) -> (Vec<Key>, usize) {
    let found = numerals(text);
    let mut keys: Vec<Key> = found.iter().map(Key::of_numeral).collect();
    let mut words = 0;
    let mut from = 0;
    let gaps = (found.iter().map(|n| (n.start, n.end))).chain([(text.len(), text.len())]);
    for (start, end) in gaps {
        for key in tokens(text.get(from..start).unwrap_or_default()).filter_map(token_key) {
            words +=
                usize::from(!matches!(&key, Key::Unread(t) if t.chars().any(char::is_numeric)));
            keys.push(key);
        }
        from = end;
    }
    (keys, words)
}

/// A key and the slot it came from (`None` for the question and the template's text).
type Tagged = (Key, Option<usize>);

/// The items of `a` with no partner in `b` (multiset difference), as their tags.
fn unmatched(a: &[Tagged], b: &[Tagged]) -> Vec<Option<usize>> {
    let mut counts: BTreeMap<&Key, usize> = BTreeMap::new();
    for (k, _) in b {
        *counts.entry(k).or_default() += 1;
    }
    (a.iter())
        .filter(|(k, _)| match counts.get_mut(k) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
        .map(|(_, tag)| *tag)
        .collect()
}

/// The slots of the text leaves that are not standalone case-insensitive tokens of
/// `question`, trimmed: the distinct leaves are found in one pass over the question
/// (Aho-Corasick; overlapping matches are at most one per leaf length, ≤ 256, per position).
fn missing_texts(question: &str, texts: &[(&str, usize)]) -> Vec<usize> {
    let wanted: Vec<String> = texts.iter().map(|(t, _)| t.trim().to_lowercase()).collect();
    let mut distinct = wanted.clone();
    distinct.sort_unstable();
    distinct.dedup();
    let mut found = vec![false; distinct.len()];
    let lower = question.to_lowercase();
    // A build failure finds nothing, so every leaf is missing (fails closed).
    if let Some(ac) = (!distinct.is_empty())
        .then(|| AhoCorasick::new(&distinct).ok())
        .flatten()
    {
        for m in ac.find_overlapping_iter(&lower) {
            if is_standalone(&lower, m.start(), m.end()) {
                found[m.pattern().as_usize()] = true;
            }
        }
    }
    (wanted.iter().zip(texts))
        .filter(|(w, _)| !distinct.binary_search(w).is_ok_and(|i| found[i]))
        .map(|(_, &(_, slot))| slot)
        .collect()
}

/// D4 on `question` and `rendering` (of `slots` values): question numbers against rendering
/// numbers (the template's literal numbers plus every numeric leaf of every slot occurrence)
/// as multisets, and every text leaf as a standalone token of the question. Booleans are
/// exempt. Returns the counts and, per slot, whether all its leaves were found.
pub(crate) fn account(
    question: &str,
    rendering: &Rendering<'_>,
    slots: usize,
) -> (Accounting, Vec<bool>) {
    let (asked, number_words) = numbers(question);
    let asked: Vec<Tagged> = asked.into_iter().map(|k| (k, None)).collect();
    let literal = rendering.literal.iter().flat_map(|piece| numbers(piece).0);
    let leaves = (rendering.numbers.iter()).map(|&(n, slot)| (Key::of_number(n), Some(slot)));
    let rendered: Vec<Tagged> = literal.map(|k| (k, None)).chain(leaves).collect();
    let mut missing = unmatched(&rendered, &asked);
    missing.extend(
        missing_texts(question, &rendering.texts)
            .into_iter()
            .map(Some),
    );
    let mut found = vec![true; slots];
    for slot in missing.iter().flatten() {
        if let Some(f) = found.get_mut(*slot) {
            *f = false;
        }
    }
    let accounting = Accounting {
        question_numbers: asked.len(),
        number_words,
        unexplained: unmatched(&asked, &rendered).len(),
        not_in_question: missing.len(),
    };
    (accounting, found)
}

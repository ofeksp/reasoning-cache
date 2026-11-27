//! D4: value accounting by occurrence (D67 c; user E2). The numbers of the question and the
//! numbers of the rendering must be equal as multisets of values, so the question holds no
//! quantity the cached reasoning ignores and T supplied no value the question lacks.

use std::collections::BTreeMap;

use aho_corasick::AhoCorasick;
use arc_build::validate::{Numeral, is_standalone, numerals};
use serde_json::Number;

use crate::check::Accounting;
use crate::render::Rendering;

/// The fixed number-word table (D4): standalone, case-insensitive; `one`..`twenty` are 1..=20.
const ONE_TO_TWENTY: &str = "one two three four five six seven eight nine ten eleven twelve \
    thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty";

/// The rest of the table.
const NUMBER_WORDS: [(&str, Key); 4] = [
    ("half", Key::Float(0.5f64.to_bits())),
    ("twice", Key::Exact(2)),
    ("double", Key::Exact(2)),
    ("dozen", Key::Exact(12)),
];

/// Number words outside the table (D4 amended, again in round 2): quantities D4 cannot value,
/// so each is kept as itself (partnered only by the same word in the template's text). Also
/// out of the table: a number word of either list followed by `fold` (`tenfold`), and an
/// upper-case Roman numeral of two letters or more (`XII`; see [`roman`]).
const OTHER_NUMBER_WORDS: &str = "zero thirty forty fifty sixty seventy eighty ninety hundred \
    hundreds thousand thousands million millions billion billions trillion dozens thrice \
    triple quarter quarters halves couple couples pair pairs score scores several";

/// Spellings of one word of [`OTHER_NUMBER_WORDS`] that partner each other in D4's accounting
/// (§2.2.2 IS3; M5/13 A4, D72 a): the second is kept as the first. Only `scores`/`score`
/// ("average score" against "mean of his scores" in the M5/12 sweep's test-average); every
/// other word partners only itself
/// (`hundred` and `hundreds` name different quantities). The texts still differ, so such a
/// question never reaches the fast accept and T's equivalence check (§2.2.2 IS4) decides.
const PARTNERED_WORDS: [(&str, &str); 1] = [("score", "scores")];

/// A number's value as a multiset key, compared as D37 compares (D4 amended): `Exact` for a
/// JSON integer, a numeral that is exactly an integer a JSON integer can hold, and a whole
/// float leaf in that range; else the `f64` bits; `Unread` for a token D4 cannot value (a
/// numeric character outside a numeral, a number word outside the table), lower-cased.
/// Numerals beyond the JSON integer range compare by their rounded `f64`, so
/// `18446744073709551617` partners the float leaf `18446744073709551616.0` (no leaf can hold
/// that value exactly).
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

/// `c` with a full-width form (U+FF01..=U+FF5E) folded to its ASCII character (D5 amended in
/// round 2: `ｔｗｏ` is `two`).
pub(crate) fn fold_wide(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
        _ => c,
    }
}

/// Whether `token` is an upper-case Roman numeral of two letters or more (D4 amended in round
/// 2). Lower case and single letters are left alone (`mild`, `civil`, `I`, `V`), so the false
/// misses stay few; a two-letter capital word such as `CD` is a false miss towards S.
fn roman(token: &str) -> bool {
    token.len() >= 2 && token.bytes().all(|b| b"IVXLCDM".contains(&b))
}

/// A word of the table (its value) or of [`OTHER_NUMBER_WORDS`] (itself, lower-cased).
fn listed(token: &str) -> Option<Key> {
    let is = |w: &&str| w.eq_ignore_ascii_case(token);
    if let Some(n) = ONE_TO_TWENTY.split_whitespace().position(|w| is(&w)) {
        return Some(Key::Exact(i128::try_from(n).ok()? + 1));
    }
    if let Some((_, key)) = NUMBER_WORDS.iter().find(|(w, _)| is(w)) {
        return Some(key.clone());
    }
    if !OTHER_NUMBER_WORDS.split_whitespace().any(|w| is(&w)) {
        return None;
    }
    let word = (PARTNERED_WORDS.iter().find(|(_, other)| is(other))).map_or_else(
        || token.to_ascii_lowercase(),
        |(kept, _)| (*kept).to_owned(),
    );
    Some(Key::Unread(word))
}

/// The number word `token` (already folded) names: a [`listed`] word, a listed word followed
/// by `fold` (`tenfold`), or a [`roman`] numeral; the last two are kept as themselves.
fn word_key(token: &str) -> Option<Key> {
    let folds = |at: usize| {
        let (stem, tail) = (token.get(..at)?, token.get(at..)?);
        Some(tail.eq_ignore_ascii_case("fold") && listed(stem).is_some())
    };
    let fold = token.len().checked_sub(4).and_then(folds) == Some(true);
    listed(token)
        .or_else(|| (fold || roman(token)).then(|| Key::Unread(token.to_ascii_lowercase())))
}

/// What a word token (split at every character that is not alphanumeric or `_`) of text
/// outside the numerals counts as: itself when it holds a numeric character (`2kg`, `７`, `½`),
/// else, after folding full-width letters, its number word's key ([`word_key`]); else nothing.
fn token_key(token: &str) -> Option<Key> {
    if token.chars().any(char::is_numeric) {
        return Some(Key::Unread(token.to_lowercase()));
    }
    if token.is_ascii() {
        return word_key(token);
    }
    word_key(&token.chars().map(fold_wide).collect::<String>())
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
}

/// Whether a text leaf could move part of the question, or a list boundary, into a value (D4
/// amended, `value-type`): a numeric character, a number word of either list, `,` or `;`. Line
/// breaks are refused before, by the contract check (control and format characters, U+2028
/// and U+2029 included).
pub(crate) fn text_leaf_refused(s: &str) -> bool {
    s.contains([',', ';']) || tokens(s).any(|t| token_key(t).is_some())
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

//! The seed match (D68 d, 09c C1): §2.2.1 Phase 3's template `q(•1…•n)` is the input with
//! each parameter value replaced by its slot, and registration resolves both the template and
//! the original query to the entry. So the template filled with its own seed values must give
//! back the raw query: its literal pieces exactly (whitespace included, apart from the two
//! texts' own leading and trailing whitespace), a number slot on one numeral of equal value
//! however written (D57 o), any other slot on exactly the text [`render_value`] writes.

use crate::artifacts::Parameter;
use crate::render::render_value;
use arc_core::Value;

use super::{Capped, Numeral, SlotRef, is_currency, numeral_is, numerals, slot_number};

/// At most this many failure points per problem; a note says when there are more.
const MAX_POINTS: usize = 3;

/// Longest excerpt of the query or the template in a failure point, in bytes.
const EXCERPT_BYTES: usize = 64;

/// One piece of the (trimmed) template.
#[derive(Debug, Clone, Copy)]
enum Piece {
    /// Literal text `start..end`.
    Text { start: usize, end: usize },
    /// Slot `k` (1-based) whose `{{` is at `start`.
    Slot { k: usize, start: usize },
}

/// Pushes the seed-match problems of `template` with `params`' values over `query` into
/// `problems`: one per number slot after a literal sign (a glued sign), and one if the template
/// does not give back the query, with up to [`MAX_POINTS`] failure points.
pub(super) fn check(template: &str, params: &[Parameter], query: &str, problems: &mut Capped) {
    let values: Vec<&Value> = params.iter().map(|p| &p.value).collect();
    let t = template.trim();
    let pieces = pieces(t, values.len());
    for (i, piece) in pieces.iter().enumerate() {
        if let (Piece::Slot { k, .. }, Some(Piece::Text { start, end })) =
            (*piece, i.checked_sub(1).and_then(|j| pieces.get(j)))
            && matches!(values[k - 1], Value::Number(_))
            && ends_in_sign(&t[*start..*end])
        {
            problems.push(|| {
                format!(
                    "slot {{{{{k}}}}} holds a number but follows a literal sign (\"-\" or \
                     \"\u{2212}\", maybe before a currency symbol): leave the sign to the \
                     value, so a negative value is a negative number"
                )
            });
        }
    }
    if let Some(problem) = mismatch(t, &pieces, &values, query) {
        problems.push(|| problem);
    }
}

/// Whether `literal` ends in `-` or `\u{2212}`, optionally followed by one currency symbol.
fn ends_in_sign(literal: &str) -> bool {
    let mut back = literal.chars().rev().peekable();
    back.next_if(|&c| is_currency(c));
    matches!(back.next(), Some('-' | '\u{2212}'))
}

/// `t`'s literal pieces and its slots `1..=n` (any other `{{` is text, as [`render_value`]'s
/// renderer reads it). One pass.
fn pieces(t: &str, n: usize) -> Vec<Piece> {
    let mut out = Vec::new();
    let (mut text_from, mut from) = (0, 0);
    while let Some(i) = t[from..].find("{{") {
        let at = from + i;
        match slot_number(&t[at + 2..]).filter(|s| (1..=n).contains(&s.number)) {
            Some(SlotRef { number, len }) => {
                out.push(Piece::Text {
                    start: text_from,
                    end: at,
                });
                out.push(Piece::Slot {
                    k: number,
                    start: at,
                });
                (text_from, from) = (at + 2 + len, at + 2 + len);
            }
            None => from = at + 1,
        }
    }
    out.push(Piece::Text {
        start: text_from,
        end: t.len(),
    });
    out
}

/// Where the walk failed: offsets in the trimmed query and template, and the slot.
struct Failure {
    query_at: usize,
    template_at: usize,
    slot: Option<usize>,
}

/// The seed-match problem, if the template `t` (trimmed, cut into `pieces`) filled with
/// `values` does not give back `query`. One pass over both texts: a failure resumes at the
/// first occurrence of the template's next non-empty literal piece later in the query.
fn mismatch(t: &str, pieces: &[Piece], values: &[&Value], query: &str) -> Option<String> {
    let lead = query.len() - query.trim_start().len();
    let q = query.trim();
    let numerals = numerals(q);
    let (mut pos, mut i) = (0, 0);
    let mut points = Vec::new();
    let mut more = false;
    while let Some(failure) = walk(t, pieces, values, q, &numerals, &mut pos, &mut i) {
        if points.len() == MAX_POINTS {
            more = true;
            break;
        }
        points.push(describe(&failure, lead, q, t));
        // Resume at the next non-empty literal piece's first occurrence from here.
        let next = pieces.get(i + 1..).and_then(|rest| {
            rest.iter().enumerate().find_map(|(j, p)| match *p {
                Piece::Text { start, end } if end > start => Some((i + 1 + j, &t[start..end])),
                _ => None,
            })
        });
        let Some((j, text)) = next else { break };
        let Some(off) = q[pos..].find(text) else {
            break;
        };
        (pos, i) = (pos + off, j);
    }
    if points.is_empty() {
        return None;
    }
    let more = if more {
        "; and more differences follow"
    } else {
        ""
    };
    Some(format!(
        "the template filled with its parameter values does not give back the query (the \
         user's question exactly as asked, which may differ from the input you were given): \
         {}{more}. Write the template as that query with each value replaced by its slot, \
         keeping every other character, whitespace included; only a number under a number \
         slot may be written differently (2.50 for 2.5, 1,000 for 1000)",
        points.join("; ")
    ))
}

/// Walks `pieces` from piece `*i` and query offset `*pos` until a piece fails (its failure) or
/// both texts end (`None`). On a failure `*i` and `*pos` are the failing piece and where it
/// started in the query.
fn walk(
    t: &str,
    pieces: &[Piece],
    values: &[&Value],
    q: &str,
    numerals: &[Numeral],
    pos: &mut usize,
    i: &mut usize,
) -> Option<Failure> {
    loop {
        let rest = &q[*pos..];
        match pieces.get(*i) {
            None => {
                return (!rest.is_empty()).then_some(Failure {
                    query_at: *pos,
                    template_at: t.len(),
                    slot: None,
                });
            }
            Some(&Piece::Text { start, end }) => {
                let text = &t[start..end];
                if !rest.starts_with(text) {
                    let same = common_prefix(text, rest);
                    return Some(Failure {
                        query_at: *pos + same,
                        template_at: start + same,
                        slot: None,
                    });
                }
                *pos += text.len();
            }
            Some(&Piece::Slot { k, start }) => {
                let end = match values[k - 1] {
                    // The numeral whose text (sign included) starts here, if it has the value.
                    Value::Number(n) => numerals
                        .binary_search_by_key(pos, |m| m.from)
                        .ok()
                        .map(|at| &numerals[at])
                        .filter(|m| numeral_is(m, n))
                        .map(|m| m.end),
                    // A rendering longer than the rest of the query cannot match.
                    value => render_value(value, rest.len())
                        .ok()
                        .filter(|text| rest.starts_with(text.as_str()))
                        .map(|text| *pos + text.len()),
                };
                let Some(end) = end else {
                    return Some(Failure {
                        query_at: *pos,
                        template_at: start,
                        slot: Some(k),
                    });
                };
                *pos = end;
            }
        }
        *i += 1;
    }
}

/// The byte length of the longest common prefix of `a` and `b`, on a char boundary.
fn common_prefix(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map_or_else(|| a.len().min(b.len()), |((at, _), _)| at)
}

/// One failure point: its byte offset in the raw query, its slot, and capped excerpts of both
/// texts from there.
fn describe(f: &Failure, lead: usize, q: &str, t: &str) -> String {
    let slot = f.slot.map_or_default(|k| format!(" (slot {{{{{k}}}}})"));
    format!(
        "at query byte {}{slot}, the query has {} where the template has {}",
        lead + f.query_at,
        excerpt(&q[f.query_at..]),
        excerpt(&t[f.template_at..])
    )
}

/// The first [`EXCERPT_BYTES`] bytes of `s` (cut on a char boundary) as a JSON string, so
/// whitespace shows; `…` after it when cut, `nothing (its end)` when empty.
fn excerpt(s: &str) -> String {
    if s.is_empty() {
        return "nothing (its end)".to_owned();
    }
    let mut cut = s.len().min(EXCERPT_BYTES);
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    let quoted = serde_json::to_string(&s[..cut]).unwrap_or_default();
    if cut < s.len() {
        format!("{quoted}…")
    } else {
        quoted
    }
}

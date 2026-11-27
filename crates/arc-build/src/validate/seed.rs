//! The seed match (D68 d, 09c C1): §2.2.1 Phase 3's template `q(•1…•n)` is the input with
//! each parameter value replaced by its slot, and registration resolves both the template and
//! the original query to the entry. So the template filled with its own seed values must give
//! back the raw query: its literal pieces exactly (whitespace included, apart from the two
//! texts' own leading and trailing whitespace) and every slot, numbers included, exactly as the
//! text [`render_value`] (serve's renderer) writes for its value. So the template matches
//! exactly when its rendering equals the query under the fast accept's comparison (D68 e).
//! No numeral tolerance: a number's spelling can carry meaning its value loses (`2.50` has two
//! decimal places, 2.5 one), so a seed that writes a number otherwise cannot match (D68 d).

use crate::artifacts::Parameter;
use crate::render::{RenderTooLarge, render, render_value, same_text};
use arc_core::Value;

use super::{Capped, SlotRef, slot_number};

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

/// Pushes the seed-match problem of `template` with `params`' values over `query` into
/// `problems`, if any. The match itself is serve's: [`render`] under `max_bytes` (the cap
/// serve renders under, `max_query_bytes`), then [`same_text`]. Only a template that does not
/// match is walked, for up to [`MAX_POINTS`] failure points; an over-cap rendering the walk
/// cannot place is its own problem.
pub(super) fn check(
    template: &str,
    params: &[Parameter],
    query: &str,
    max_bytes: usize,
    quote_template: bool,
    problems: &mut Capped,
) {
    let owned: Vec<Value> = params.iter().map(|p| p.value.clone()).collect();
    let rendered = render(template, &owned, max_bytes);
    if rendered.as_ref().is_ok_and(|r| same_text(&r.text, query)) {
        return;
    }
    let values: Vec<&Value> = owned.iter().collect();
    let t = template.trim();
    let pieces = pieces(t, values.len());
    let problem = mismatch(t, &pieces, &values, query, quote_template).unwrap_or_else(|| {
        // The trimmed texts agree, so the rendering differs only in its length: serve would
        // refuse it as over cap (or, defensively, any other difference).
        match rendered {
            Err(RenderTooLarge { cap }) => format!(
                "the template filled with its parameter values is over the query cap of {cap} \
                 bytes (whitespace at its start and end included): remove that whitespace"
            ),
            Ok(_) => "the template filled with its parameter values does not give back the \
                      query"
                .to_owned(),
        }
    });
    problems.push(|| problem);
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
/// first occurrence of the template's next non-empty literal piece at or after the failure
/// point, so the reported points only move forward. `quote_template: false` withholds the
/// template's excerpts (it may hold a secret, D68 b).
fn mismatch(
    t: &str,
    pieces: &[Piece],
    values: &[&Value],
    query: &str,
    quote_template: bool,
) -> Option<String> {
    let lead = query.len() - query.trim_start().len();
    let q = query.trim();
    let mut at = Cursor::default();
    let mut points = Vec::new();
    let mut more = false;
    while let Some(failure) = walk(t, pieces, values, q, &mut at) {
        if points.len() == MAX_POINTS {
            more = true;
            break;
        }
        points.push(describe(&failure, lead, q, t, quote_template));
        // Resume at the next non-empty literal piece's first occurrence from the failure
        // point (never before it, so an earlier copy of that piece is not re-matched).
        let next = pieces.get(at.piece + 1..).and_then(|rest| {
            rest.iter().enumerate().find_map(|(j, p)| match *p {
                Piece::Text { start, end } if end > start => {
                    Some((at.piece + 1 + j, &t[start..end]))
                }
                _ => None,
            })
        });
        let Some((j, text)) = next else { break };
        let from = failure.query_at;
        let Some(off) = q[from..].find(text) else {
            break;
        };
        (at.pos, at.piece) = (from + off, j);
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
         keeping every other character, whitespace included. Each value must appear in the \
         query exactly as it renders: text as is, a list as compact JSON, a number in its \
         shortest form (2.5, not 2.50; 1000, not 1,000)",
        points.join("; ")
    ))
}

/// Where the walk stands. Every field only moves forward, so the walk is one pass over the
/// template and the query (spec Bounds).
#[derive(Default)]
struct Cursor {
    /// Offset in the (trimmed) query.
    pos: usize,
    /// Index into the template's pieces.
    piece: usize,
}

/// Walks `pieces` from `at` until a piece fails (its failure) or both texts end (`None`). On
/// a failure `at.piece` and `at.pos` are the failing piece and where it started in the query.
fn walk(t: &str, pieces: &[Piece], values: &[&Value], q: &str, at: &mut Cursor) -> Option<Failure> {
    loop {
        let rest = &q[at.pos..];
        match pieces.get(at.piece) {
            None => {
                return (!rest.is_empty()).then_some(Failure {
                    query_at: at.pos,
                    template_at: t.len(),
                    slot: None,
                });
            }
            Some(&Piece::Text { start, end }) => {
                let text = &t[start..end];
                if !rest.starts_with(text) {
                    let same = common_prefix(text, rest);
                    return Some(Failure {
                        query_at: at.pos + same,
                        template_at: start + same,
                        slot: None,
                    });
                }
                at.pos += text.len();
            }
            Some(&Piece::Slot { k, start }) => {
                // A rendering longer than the rest of the query cannot match.
                let end = render_value(values[k - 1], rest.len())
                    .ok()
                    .filter(|text| rest.starts_with(text.as_str()))
                    .map(|text| at.pos + text.len());
                let Some(end) = end else {
                    return Some(Failure {
                        query_at: at.pos,
                        template_at: start,
                        slot: Some(k),
                    });
                };
                at.pos = end;
            }
        }
        at.piece += 1;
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
/// `quote_template: false` withholds the template's excerpt (D68 b).
fn describe(f: &Failure, lead: usize, q: &str, t: &str, quote_template: bool) -> String {
    let slot = f.slot.map_or_default(|k| format!(" (slot {{{{{k}}}}})"));
    let template = if quote_template {
        excerpt(&t[f.template_at..])
    } else {
        "text not quoted here (it may hold a secret)".to_owned()
    };
    format!(
        "at query byte {}{slot}, the query has {} where the template has {template}",
        lead + f.query_at,
        excerpt(&q[f.query_at..]),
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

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
use crate::phases::LONE_PROBLEM_BYTES;
use crate::prompts::sent_text_len;
use crate::render::{RenderTooLarge, render, render_value, same_text};
use arc_core::Value;

use super::{Capped, SlotRef, slot_number};

/// At most this many failure points per problem; a note says when there are more.
const MAX_POINTS: usize = 3;

/// Longest excerpt of the query or the template in a failure point, in bytes.
const EXCERPT_BYTES: usize = 64;

/// What [`describe`] writes for an excerpt of an empty text.
const AT_END: &str = "nothing (its end)";

/// What [`describe`] writes for a withheld template excerpt (D68 b).
const WITHHELD: &str = "text not quoted here (it may hold a secret)";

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
    // Borrowed: the seed values are never copied (Codex r1 M2).
    let values: Vec<&Value> = params.iter().map(|p| &p.value).collect();
    let rendered = render(template, &values, max_bytes);
    if rendered.as_ref().is_ok_and(|r| same_text(&r.text, query)) {
        return;
    }
    let t = template.trim();
    let pieces = pieces(t, values.len());
    let walked = Walked {
        t,
        pieces: &pieces,
        values: &values,
        max_bytes,
    };
    let problem = mismatch(&walked, query, quote_template).unwrap_or_else(|| {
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

/// The template being walked: `t` (trimmed) cut into `pieces`, its seed `values`, and the cap
/// an edge slot's rendering is built under.
struct Walked<'a> {
    t: &'a str,
    pieces: &'a [Piece],
    values: &'a [&'a Value],
    max_bytes: usize,
}

/// The seed-match problem, if the walked template does not give back `query`. One pass over
/// both texts: a failure resumes at the first occurrence of the template's next non-empty
/// literal piece at or after the failure point, so the reported points only move forward.
/// `quote_template: false` withholds the template's excerpts (it may hold a secret, D68 b).
fn mismatch(w: &Walked<'_>, query: &str, quote_template: bool) -> Option<String> {
    let lead = query.len() - query.trim_start().len();
    let q = query.trim();
    let mut at = Cursor::default();
    let mut failures = Vec::new();
    let mut more = false;
    while let Some(failure) = walk(w, q, &mut at) {
        if failures.len() == MAX_POINTS {
            more = true;
            break;
        }
        // Resume at the next non-empty literal piece's first occurrence from the failure
        // point (never before it, so an earlier copy of that piece is not re-matched).
        let next = w.pieces.get(at.piece + 1..).and_then(|rest| {
            rest.iter().enumerate().find_map(|(j, p)| match *p {
                Piece::Text { start, end } if end > start => {
                    Some((at.piece + 1 + j, &w.t[start..end]))
                }
                _ => None,
            })
        });
        let from = failure.query_at;
        failures.push(failure);
        let Some((j, text)) = next else { break };
        let Some(off) = q[from..].find(text) else {
            break;
        };
        (at.pos, at.piece) = (from + off, j);
    }
    if failures.is_empty() {
        return None;
    }
    let points = Points {
        failures: &failures,
        more,
        lead,
        q,
        t: w.t,
        quote_template,
    };
    // The excerpts are budgeted by their size as sent (D57 c: JSON-escaped, `<` as six bytes),
    // so the problem fits the smallest `max_reply_bytes` and a re-ask never replaces it with
    // a count (Codex r1 M5): the frame is the problem with every excerpt empty, and the
    // excerpts share the room left.
    let frame = sent_text_len(&points.problem(0));
    let room = LONE_PROBLEM_BYTES.saturating_sub(frame);
    Some(points.problem(room / points.excerpts()))
}

/// The failure points of one problem, ready to write.
struct Points<'a> {
    failures: &'a [Failure],
    more: bool,
    /// The raw query's leading whitespace (offsets are reported in the raw query).
    lead: usize,
    q: &'a str,
    t: &'a str,
    quote_template: bool,
}

impl Points<'_> {
    /// How many excerpts the problem quotes (at least one per failure point).
    fn excerpts(&self) -> usize {
        self.failures.len() * (1 + usize::from(self.quote_template))
    }

    /// The problem, every excerpt at most `budget` bytes as sent.
    fn problem(&self, budget: usize) -> String {
        let points: Vec<String> = (self.failures.iter())
            .map(|f| describe(f, self, budget))
            .collect();
        let more = if self.more {
            "; and more differences follow"
        } else {
            ""
        };
        format!(
            "the template filled with its parameter values does not give back the query (the \
             user's question exactly as asked, which may differ from the input you were given): \
             {}{more}. Write the template as that query with each value replaced by its slot, \
             keeping every other character, whitespace included. Each value must appear in the \
             query exactly as it renders: text as is, a list as compact JSON, a number in its \
             shortest form (2.5, not 2.50; 1000, not 1,000)",
            points.join("; ")
        )
    }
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

/// Walks the pieces from `at` until a piece fails (its failure) or both texts end (`None`).
/// On a failure `at.piece` and `at.pos` are the failing piece and where it started in the
/// query.
fn walk(w: &Walked<'_>, q: &str, at: &mut Cursor) -> Option<Failure> {
    loop {
        let rest = &q[at.pos..];
        match w.pieces.get(at.piece) {
            None => {
                return (!rest.is_empty()).then_some(Failure {
                    query_at: at.pos,
                    template_at: w.t.len(),
                    slot: None,
                });
            }
            Some(&Piece::Text { start, end }) => {
                let text = &w.t[start..end];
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
                let Some(end) = slot_end(w, at, rest, k) else {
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

/// Where slot `k` (the piece at `at`) ends in the query, if its rendering starts `rest`. A
/// slot at an edge of the rendering loses its value's whitespace at that edge, as
/// [`same_text`] trims the whole rendering (Codex r1 M4): at the start when nothing was
/// rendered before it, at the end when only empty literal pieces follow it. Elsewhere a
/// rendering longer than the rest of the query cannot match and is not built in full.
fn slot_end(w: &Walked<'_>, at: &Cursor, rest: &str, k: usize) -> Option<usize> {
    let first = at.pos == 0;
    let last = (w.pieces.get(at.piece + 1..).unwrap_or_default())
        .iter()
        .all(|p| matches!(*p, Piece::Text { start, end } if start == end));
    let cap = if first || last {
        w.max_bytes
    } else {
        rest.len()
    };
    let text = render_value(w.values[k - 1], cap).ok()?;
    let text = if first { text.trim_start() } else { &text };
    let text = if last { text.trim_end() } else { text };
    rest.starts_with(text).then(|| at.pos + text.len())
}

/// The byte length of the longest common prefix of `a` and `b`, on a char boundary.
fn common_prefix(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map_or_else(|| a.len().min(b.len()), |((at, _), _)| at)
}

/// One failure point: its byte offset in the raw query, its slot, and excerpts of both texts
/// from there, each at most `budget` bytes as sent; a withheld template excerpt (D68 b) says
/// so instead.
fn describe(f: &Failure, p: &Points<'_>, budget: usize) -> String {
    let slot = f.slot.map_or_default(|k| format!(" (slot {{{{{k}}}}})"));
    let template = if p.quote_template {
        excerpt(&p.t[f.template_at..], budget)
    } else {
        WITHHELD.to_owned()
    };
    format!(
        "at query byte {}{slot}, the query has {} where the template has {template}",
        p.lead + f.query_at,
        excerpt(&p.q[f.query_at..], budget),
    )
}

/// The longest prefix of `s` of at most [`EXCERPT_BYTES`] bytes, cut on a char boundary, whose
/// JSON string takes at most `budget` bytes as sent ([`sent_text_len`]), written as that JSON
/// string so whitespace shows; `…` after it when cut, [`AT_END`] when `s` is empty.
fn excerpt(s: &str, budget: usize) -> String {
    if s.is_empty() {
        return AT_END.to_owned();
    }
    let json = |cut: usize| serde_json::to_string(&s[..cut]).unwrap_or_default();
    let mut cut = 0;
    for (at, c) in s.char_indices() {
        let end = at + c.len_utf8();
        if end > EXCERPT_BYTES || sent_text_len(&json(end)) > budget {
            break;
        }
        cut = end;
    }
    let quoted = json(cut);
    if cut < s.len() {
        format!("{quoted}…")
    } else {
        quoted
    }
}

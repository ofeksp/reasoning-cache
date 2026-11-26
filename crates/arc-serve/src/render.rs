//! D5: the template rendered with T's values, capped while it grows, and the fast accept
//! (D67 c; user E2). §2.2.1 Phase 3 writes the template `q(•1…•n)` with `{{k}}` slots.

use serde_json::{Number, Value};

use crate::Reason;

/// One piece of a template: literal text or a slot (0-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece<'a> {
    Text(&'a str),
    Slot(usize),
}

/// The template's pieces, in order; `{{k}}` with `k` in `1..=n` is a slot, anything else is
/// text. One pass, no backtracking.
fn pieces(template: &str, n: usize) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(at) = rest.find("{{") {
        let after = &rest[at + 2..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        // An empty digit run fails the parse, so `{{}}` is text.
        let slot = (after[digits..].starts_with("}}"))
            .then(|| after[..digits].parse::<usize>().ok())
            .flatten()
            .filter(|k| (1..=n).contains(k));
        if let Some(k) = slot {
            out.push(Piece::Text(&rest[..at]));
            out.push(Piece::Slot(k - 1));
            rest = &after[digits + 2..];
        } else {
            // A `{` that starts no slot is text; go on from the next byte.
            out.push(Piece::Text(&rest[..=at]));
            rest = &rest[at + 1..];
        }
    }
    out.push(Piece::Text(rest));
    out
}

/// The rendering of one template with one value tuple, and what D4 needs from it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Rendering {
    /// The rendered question.
    pub(crate) text: String,
    /// The template's literal text, slots replaced by a space (its numerals count, D4).
    pub(crate) literal: String,
    /// Every numeric leaf of every slot occurrence.
    pub(crate) numbers: Vec<Number>,
    /// Every text leaf of every slot occurrence.
    pub(crate) texts: Vec<String>,
}

/// Renders `template` with `values` (slot order): numbers in shortest JSON form (a whole
/// number within ±2^53 without a fraction), text raw, booleans `true`/`false`, lists and
/// table rows joined with `, `, a record as its values in key order (`serde_json`'s sorted map). Stops with
/// `render-too-large` as soon as the text passes `max_bytes` (a slot may repeat).
pub(crate) fn render(
    template: &str,
    values: &[Value],
    max_bytes: usize,
) -> Result<Rendering, Reason> {
    let mut r = Rendering {
        text: String::new(),
        literal: String::new(),
        numbers: Vec::new(),
        texts: Vec::new(),
    };
    for piece in pieces(template, values.len()) {
        match piece {
            Piece::Text(s) => {
                r.text.push_str(s);
                r.literal.push_str(s);
            }
            Piece::Slot(k) => {
                r.literal.push(' ');
                let mut first = true;
                push_value(&mut r, &values[k], &mut first, max_bytes)?;
            }
        }
        if r.text.len() > max_bytes {
            return Err(Reason::RenderTooLarge);
        }
    }
    Ok(r)
}

fn push_value(
    r: &mut Rendering,
    value: &Value,
    first: &mut bool,
    max_bytes: usize,
) -> Result<(), Reason> {
    match value {
        Value::Array(items) => {
            for item in items {
                push_value(r, item, first, max_bytes)?;
            }
        }
        Value::Object(fields) => {
            for item in fields.values() {
                push_value(r, item, first, max_bytes)?;
            }
        }
        leaf => {
            if !std::mem::take(first) {
                r.text.push_str(", ");
            }
            match leaf {
                Value::Number(n) => {
                    r.text.push_str(&shortest(n));
                    r.numbers.push(n.clone());
                }
                Value::String(s) => {
                    r.text.push_str(s);
                    r.texts.push(s.clone());
                }
                other => r.text.push_str(&other.to_string()),
            }
            if r.text.len() > max_bytes {
                return Err(Reason::RenderTooLarge);
            }
        }
    }
    Ok(())
}

/// `n` as JSON writes it, a whole float within ±2^53 as an integer (`3.0` → `3`).
fn shortest(n: &Number) -> String {
    match n.as_f64() {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "x is whole and within ±2^53, where the cast is exact"
        )]
        Some(x) if n.is_f64() && x.fract() == 0.0 && x.abs() <= 9_007_199_254_740_992.0 => {
            (x as i64).to_string()
        }
        _ => n.to_string(),
    }
}

/// The fast accept (D5): the rendering equals the question after trimming and collapsing
/// whitespace runs to one space; nothing else is normalised.
pub(crate) fn fast_accept(rendered: &str, question: &str) -> bool {
    rendered.split_whitespace().eq(question.split_whitespace())
}

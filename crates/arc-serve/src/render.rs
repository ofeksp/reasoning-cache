//! D5: the template rendered with T's values, capped while it grows, and the fast accept
//! (D67 c; user E2). §2.2.1 Phase 3 writes the template `q(•1…•n)` with `{{k}}` slots.

use arc_build::validate::{SlotRef, slot_number};
use serde_json::{Number, Value};

use crate::Reason;

/// The rendering of one template with one value tuple, and what D4 needs from it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Rendering<'a> {
    /// The rendered question.
    pub(crate) text: String,
    /// The template's literal pieces (their numerals and number words count, D4).
    pub(crate) literal: Vec<&'a str>,
    /// Every numeric leaf of every slot occurrence, with its slot (0-based).
    pub(crate) numbers: Vec<(&'a Number, usize)>,
    /// Every text leaf of every slot occurrence, with its slot.
    pub(crate) texts: Vec<(&'a str, usize)>,
}

/// Renders `template` with `values` (slot order; `{{k}}` with `k` in `1..=n` per arc-build's
/// slot scanner is a slot, anything else is text): a number in shortest JSON form (a whole
/// number within ±2^53 without a fraction), text raw, booleans `true`/`false`, a list, table or
/// record as compact JSON (keys in `serde_json`'s sorted order), so element and row boundaries
/// stay visible. Each piece is checked against `max_bytes` before it is copied
/// (`render-too-large`; a slot may repeat). One pass over the template.
pub(crate) fn render<'a>(
    template: &'a str,
    values: &'a [Value],
    max_bytes: usize,
) -> Result<Rendering<'a>, Reason> {
    let mut r = Rendering {
        text: String::new(),
        literal: Vec::new(),
        numbers: Vec::new(),
        texts: Vec::new(),
    };
    let (mut rest, mut from) = (template, 0);
    while let Some(i) = rest[from..].find("{{") {
        let at = from + i;
        let slot = slot_number(&rest[at + 2..]).filter(|s| (1..=values.len()).contains(&s.number));
        let Some(SlotRef { number: k, len }) = slot else {
            // A `{{` that starts no slot is text; look again from its second brace.
            from = at + 1;
            continue;
        };
        r.literal(&rest[..at], max_bytes)?;
        r.value(&values[k - 1], k - 1, true, max_bytes)?;
        (rest, from) = (&rest[at + 2 + len..], 0);
    }
    r.literal(rest, max_bytes)?;
    Ok(r)
}

impl<'a> Rendering<'a> {
    fn push(&mut self, s: &str, max_bytes: usize) -> Result<(), Reason> {
        if s.len() > max_bytes.saturating_sub(self.text.len()) {
            return Err(Reason::RenderTooLarge);
        }
        self.text.push_str(s);
        Ok(())
    }

    fn literal(&mut self, s: &'a str, max_bytes: usize) -> Result<(), Reason> {
        self.push(s, max_bytes)?;
        self.literal.push(s);
        Ok(())
    }

    /// One value; `top` is the slot's own value (a text slot renders raw, a nested text
    /// leaf as a JSON string).
    fn value(
        &mut self,
        value: &'a Value,
        slot: usize,
        top: bool,
        max_bytes: usize,
    ) -> Result<(), Reason> {
        match value {
            Value::Number(n) => {
                self.push(&shortest(n), max_bytes)?;
                self.numbers.push((n, slot));
            }
            Value::String(s) => {
                if top {
                    self.push(s, max_bytes)?;
                } else {
                    self.push(&value.to_string(), max_bytes)?;
                }
                self.texts.push((s, slot));
            }
            Value::Array(items) => {
                self.push("[", max_bytes)?;
                for (i, item) in items.iter().enumerate() {
                    self.push(if i == 0 { "" } else { "," }, max_bytes)?;
                    self.value(item, slot, false, max_bytes)?;
                }
                self.push("]", max_bytes)?;
            }
            Value::Object(fields) => {
                self.push("{", max_bytes)?;
                for (i, (name, item)) in fields.iter().enumerate() {
                    self.push(if i == 0 { "" } else { "," }, max_bytes)?;
                    self.push(&Value::String(name.clone()).to_string(), max_bytes)?;
                    self.push(":", max_bytes)?;
                    self.value(item, slot, false, max_bytes)?;
                }
                self.push("}", max_bytes)?;
            }
            Value::Bool(_) | Value::Null => self.push(&value.to_string(), max_bytes)?,
        }
        Ok(())
    }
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

/// The fast accept's comparison (D5): the rendering equals the question after trimming and
/// collapsing whitespace runs to one space; nothing else is normalised. [`crate::check`] uses
/// it only when every slot is a scalar and the text values are one tested tuple's.
pub(crate) fn same_words(rendered: &str, question: &str) -> bool {
    rendered.split_whitespace().eq(question.split_whitespace())
}

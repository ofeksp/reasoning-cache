//! The template rendered with values (D5, D67 c), shared by serve and the build's seed match
//! (D68 d), and the fast accept's comparison (D68 e). §2.2.1 Phase 3 writes the template
//! `q(•1…•n)` with `{{k}}` slots; rendering puts each value back in its slot.

use std::borrow::Borrow;

use serde_json::{Number, Value};

use crate::validate::{SlotRef, slot_number};

/// A rendering would pass its byte cap (serve refuses it as `render-too-large`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the rendering is over its cap of {cap} bytes")]
pub struct RenderTooLarge {
    /// The cap it would pass.
    pub cap: usize,
}

/// The rendering of one template with one value tuple, and what serve's value accounting (D4)
/// needs from it.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendering<'a> {
    /// The rendered question.
    pub text: String,
    /// The template's literal pieces (their numerals and number words count, D4).
    pub literal: Vec<&'a str>,
    /// Every numeric leaf of every slot occurrence, with its slot (0-based).
    pub numbers: Vec<(&'a Number, usize)>,
    /// Every text leaf of every slot occurrence, with its slot.
    pub texts: Vec<(&'a str, usize)>,
}

/// Renders `template` with `values` (slot order; `{{k}}` with `k` in `1..=n` per
/// [`slot_number`] is a slot, anything else is text): a number in shortest JSON form (a whole
/// number within ±2^53 without a fraction), text raw, booleans `true`/`false`, a list, table or
/// record as compact JSON (keys in `serde_json`'s sorted order), so element and row boundaries
/// stay visible. Each piece is checked against `max_bytes` before it is copied (a slot may
/// repeat). One pass over the template. `values` may be borrowed (`&[&Value]`): the build's
/// seed match renders B's values without copying them.
///
/// # Errors
/// [`RenderTooLarge`] when the rendering would pass `max_bytes`.
pub fn render<'a, V: Borrow<Value>>(
    template: &'a str,
    values: &'a [V],
    max_bytes: usize,
) -> Result<Rendering<'a>, RenderTooLarge> {
    let mut r = Builder::new(max_bytes);
    let (mut rest, mut from) = (template, 0);
    while let Some(i) = rest[from..].find("{{") {
        let at = from + i;
        let slot = slot_number(&rest[at + 2..]).filter(|s| (1..=values.len()).contains(&s.number));
        let Some(SlotRef { number: k, len }) = slot else {
            // A `{{` that starts no slot is text; look again from its second brace.
            from = at + 1;
            continue;
        };
        r.literal(&rest[..at])?;
        r.value(values[k - 1].borrow(), k - 1, true)?;
        (rest, from) = (&rest[at + 2 + len..], 0);
    }
    r.literal(rest)?;
    Ok(r.done())
}

/// The text [`render`] writes for one slot's `value`, within `max_bytes` (every slot of the
/// seed match's walk, D68 d).
///
/// # Errors
/// [`RenderTooLarge`] when the text would pass `max_bytes`.
pub(crate) fn render_value(value: &Value, max_bytes: usize) -> Result<String, RenderTooLarge> {
    let mut r = Builder::new(max_bytes);
    r.value(value, 0, true)?;
    Ok(r.done().text)
}

/// The fast accept's comparison (D68 e, amending D67 c): the rendering equals the question
/// exactly, apart from whitespace at the start and end of both (`str::trim`). A whitespace run
/// of another length or kind inside the question is a difference.
#[must_use]
pub fn same_text(rendered: &str, question: &str) -> bool {
    rendered.trim() == question.trim()
}

/// A rendering being built, with its cap.
struct Builder<'a> {
    r: Rendering<'a>,
    max_bytes: usize,
}

impl<'a> Builder<'a> {
    fn new(max_bytes: usize) -> Self {
        Self {
            r: Rendering {
                text: String::new(),
                literal: Vec::new(),
                numbers: Vec::new(),
                texts: Vec::new(),
            },
            max_bytes,
        }
    }

    fn done(self) -> Rendering<'a> {
        self.r
    }

    fn push(&mut self, s: &str) -> Result<(), RenderTooLarge> {
        let cap = self.max_bytes;
        if s.len() > cap.saturating_sub(self.r.text.len()) {
            return Err(RenderTooLarge { cap });
        }
        self.r.text.push_str(s);
        Ok(())
    }

    fn literal(&mut self, s: &'a str) -> Result<(), RenderTooLarge> {
        self.push(s)?;
        self.r.literal.push(s);
        Ok(())
    }

    /// One value; `top` is the slot's own value (a text slot renders raw, a nested text
    /// leaf as a JSON string).
    fn value(&mut self, value: &'a Value, slot: usize, top: bool) -> Result<(), RenderTooLarge> {
        match value {
            Value::Number(n) => {
                self.push(&shortest(n))?;
                self.r.numbers.push((n, slot));
            }
            Value::String(s) => {
                if top {
                    self.push(s)?;
                } else {
                    self.push(&value.to_string())?;
                }
                self.r.texts.push((s, slot));
            }
            Value::Array(items) => {
                self.push("[")?;
                for (i, item) in items.iter().enumerate() {
                    self.push(if i == 0 { "" } else { "," })?;
                    self.value(item, slot, false)?;
                }
                self.push("]")?;
            }
            Value::Object(fields) => {
                self.push("{")?;
                for (i, (name, item)) in fields.iter().enumerate() {
                    self.push(if i == 0 { "" } else { "," })?;
                    self.push(&Value::String(name.clone()).to_string())?;
                    self.push(":")?;
                    self.value(item, slot, false)?;
                }
                self.push("}")?;
            }
            Value::Bool(_) | Value::Null => self.push(&value.to_string())?,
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn same_text_trims_the_ends_only() {
        assert!(same_text("A  B", "A  B"));
        assert!(same_text("A  B", " \tA  B\n"));
        assert!(same_text(" A  B ", "A  B"));
        assert!(!same_text("A  B", "A B"));
        assert!(!same_text("A B", "A\nB"));
        assert!(!same_text("A B", "A\u{a0}B"));
    }

    /// Reviewer tests N1 (09c r1): the moved renderer's stray-brace and slot-index behaviour is
    /// guarded in its own crate too: a `{{` that starts no slot is text, and each leaf keeps its
    /// slot (0-based) whatever the slot order in the template.
    #[test]
    fn stray_braces_are_text_and_leaves_keep_their_slot() {
        let values = [json!(5), json!("x")];
        let r = render("a {{x } {{2}} {{1}}", &values, 64).unwrap();
        assert_eq!(r.text, "a {{x } x 5");
        let slots: Vec<usize> = r.numbers.iter().map(|&(_, k)| k).collect();
        assert_eq!(slots, vec![0]);
        assert_eq!(r.texts, vec![("x", 1)]);
    }

    #[test]
    fn render_value_writes_the_slot_text() {
        assert_eq!(render_value(&json!("a  b"), 64).unwrap(), "a  b");
        assert_eq!(render_value(&json!([3, "x"]), 64).unwrap(), r#"[3,"x"]"#);
        assert_eq!(render_value(&json!(3.0), 64).unwrap(), "3");
        assert_eq!(
            render_value(&json!("abcd"), 3).unwrap_err(),
            RenderTooLarge { cap: 3 }
        );
    }
}

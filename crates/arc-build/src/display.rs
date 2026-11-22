//! Untrusted text made safe to print (D46 g): queries, transcripts, entry keys, descriptions,
//! critiques, feedback, model output and paths reach a terminal only through
//! [`display_safe`].

use crate::validate::is_format_char;

/// Most bytes of escaped text one field keeps; [`CUT_MARKER`] follows a cut field.
pub const MAX_DISPLAY_BYTES: usize = 256;

/// Ends a field [`display_safe`] cut (not counted in [`MAX_DISPLAY_BYTES`]).
pub const CUT_MARKER: &str = "…[cut]";

/// `text` with every control character (C0, DEL, C1), every Unicode format character (Cf:
/// bidi overrides and isolates, zero-width characters, …, plus U+2028/U+2029; the D37 set) and
/// the backslash escaped as `\u{..}` / `\\`, cut to at most [`MAX_DISPLAY_BYTES`] bytes of
/// escaped text (never inside an escape) followed by [`CUT_MARKER`]. Slice 06b prints
/// everything untrusted through it. `Debug` output is not cut.
pub fn display_safe(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let escaped = if c == '\\' {
            "\\\\".to_owned()
        } else if c.is_control() || is_format_char(c) {
            format!("\\u{{{:x}}}", u32::from(c))
        } else {
            c.to_string()
        };
        if out.len() + escaped.len() > MAX_DISPLAY_BYTES {
            out.push_str(CUT_MARKER);
            break;
        }
        out.push_str(&escaped);
    }
    out
}

//! Untrusted text escaped for a terminal (D46 g, D58 d): the one copy of the character rule
//! that `arc_build::display_safe` and the D18 ledger's creation notice share (M4/15b, D57 n).

use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;

/// Characters that can hide, reorder or break text: every Unicode format character (general
/// category Cf: zero-width and bidi controls, BOM, tags, …; table from `icu_properties`, so
/// it follows the Unicode version of that crate) and the line and paragraph separators
/// U+2028/U+2029 (category Zl/Zp, not `char::is_control`). The D37 set.
pub fn is_format_char(c: char) -> bool {
    matches!(c, '\u{2028}' | '\u{2029}')
        || CodePointMapData::<GeneralCategory>::new().get(c) == GeneralCategory::Format
}

/// Appends `c` to `out`, escaped: a control character (C0, DEL, C1) or a format character
/// ([`is_format_char`]) as `\u{..}` (lower-case hex), the backslash as `\\`, anything else
/// as itself.
pub fn push_escaped(out: &mut String, c: char) {
    if c == '\\' {
        out.push_str("\\\\");
    } else if c.is_control() || is_format_char(c) {
        let _ = std::fmt::Write::write_fmt(out, format_args!("\\u{{{:x}}}", u32::from(c)));
    } else {
        out.push(c);
    }
}

/// `text` with every character escaped as [`push_escaped`] does, not cut.
pub fn escape_untrusted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        push_escaped(&mut out, c);
    }
    out
}

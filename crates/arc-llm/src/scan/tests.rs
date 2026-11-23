use super::*;
use crate::replay::RecordError;
use crate::replay::tests::{SECRET, escaped_secret, ok_body, record_one};
use serde_json::json;

/// M2-triage M7's quadratic shape: a text block holding nested JSON whose array items
/// inherit a long field name. It is scanned in linear work (or refused), never quadratic.
#[test]
fn scan_work_is_bounded() {
    let field = "f".repeat(16 * 1024);
    let items = vec!["a"; 16 * 1024];
    let nested = json!({ field: items }).to_string();
    let body = ok_body(&nested);
    assert!(body.len() > 64 * 1024, "{}", body.len());
    let limit = scan_limit(body.len() + 1024);

    // Linear: the work stays within the bound (old code: ~16 KiB copied per item).
    let mut scan = Scan::new(limit);
    scan.text(&body).unwrap();
    assert!(!scan.incomplete, "work {} > {limit}", scan.work);
    assert!(scan.work <= 8 * body.len(), "work {}", scan.work);
    // Memory is bounded by the same count.
    let names: usize = scan.fields.keys().map(String::len).sum();
    let fields = scan.by_field.iter().chain(scan.by_level.values());
    let held = scan.all.len() + names + fields.map(String::len).sum::<usize>();
    assert!(held <= scan.work, "held {held} > work {}", scan.work);

    // Over the bound: refused, before allocating past it.
    let mut tight = Scan::new(scan.work - 1);
    assert!(tight.text(&body).is_err());
    assert!(tight.incomplete);
    assert!(tight.work < scan.work);

    // Through the recorder: written, and so is a normal reply of similar size.
    let (errors, written, _) = record_one(&body, SECRET);
    assert_eq!(errors, [], "quadratic shape");
    assert!(written);
    let normal = ok_body(&"plain words ".repeat(6 * 1024));
    let (errors, written, _) = record_one(&normal, SECRET);
    assert_eq!(errors, [], "normal reply");
    assert!(written);
}

/// rust m1: the worst-case shape (object keys holding the next level, five levels deep)
/// is scanned within the bound, and is near the documented 25 units per byte.
#[test]
fn worst_case_scan_shape_is_recorded() {
    let mut body = "x".repeat(200 * 1024);
    for _ in 0..5 {
        body = json!({ body: "" }).to_string();
    }
    let mut scan = Scan::new(usize::MAX);
    scan.text(&body).unwrap();
    let ratio = scan.work / body.len();
    assert!(ratio >= 24, "ratio {ratio}: not the worst case");
    assert!(scan.work <= scan_limit(body.len()), "work {}", scan.work);
    let (errors, written, _) = record_one(&body, SECRET);
    assert_eq!(errors, []);
    assert!(written);
}

/// tests M1, m4: `may_contain` keeps a key-free body, and drops a non-JSON body that hides
/// an escaped key after the parse error.
#[test]
fn may_contain_branches() {
    let key = "KEY-abc-123";
    let bs = char::from(0x5c_u8);
    let enc = key.replace('-', &format!("{bs}u002d"));
    assert!(!may_contain(r#"{"a":"fine"}"#, key), "key-free JSON kept");
    assert!(
        !may_contain(r#"{"a": tru, "b": "fine"}"#, key),
        "key-free non-JSON kept"
    );
    assert!(
        may_contain(&format!(r#"{{"a": tru, "b": "{enc}"}}"#), key),
        "escaped key after a parse error"
    );
    assert!(may_contain(&format!(r#"{{"b": "{enc}"}}"#), key));
    assert!(may_contain(&format!("plain {key}"), key));
}

/// tests m1: embedded text that starts as JSON but breaks before a member holding an
/// escaped secret; security i1: an escaped secret in prose. Both are caught by the lenient
/// unescaped view, and neither code nor LaTeX with backslashes is refused.
#[test]
fn escaped_secret_in_broken_json_or_prose_is_caught() {
    let enc = escaped_secret();
    let bs = char::from(0x5c_u8);
    let marker = format!("key sk{bs}u002dant{bs}u002dapi03-abc");
    for (name, text) in [
        (
            "broken embedded JSON",
            format!(r#"{{"a": tru, "k": "{enc}"}}"#),
        ),
        ("prose", format!(r#"the value is "{enc}" as asked"#)),
        ("marker in prose", marker),
        (
            "surrogate pair before it",
            format!("{bs}ud83d{bs}ude00 then {enc}"),
        ),
    ] {
        let (errors, written, latched) = record_one(&ok_body(&text), SECRET);
        assert!(!written, "{name}: written");
        assert!(
            matches!(errors.as_slice(), [RecordError::SecretDetected { .. }]),
            "{name}: {errors:?}"
        );
        assert!(latched, "{name}");
        // The kept-body check looks for the configured key only, not the markers.
        let has_key = name != "marker in prose";
        assert_eq!(
            may_contain(&ok_body(&text), SECRET),
            has_key,
            "{name}: kept body"
        );
    }
    for (name, text) in [
        (
            "LaTeX",
            format!("{bs}frac{{a}}{{b}} + {bs}usepackage{{x}} {bs}u12"),
        ),
        (
            "code",
            format!(r#"printf("%d{bs}n", x); s = "a{bs}"b"; p = "C:{bs}{bs}dir""#),
        ),
    ] {
        let (errors, written, _) = record_one(&ok_body(&text), SECRET);
        assert_eq!(errors, [], "{name}");
        assert!(written, "{name}");
    }
    // Escapes built with `bs` at runtime, so no tooling unescapes them here.
    let input = format!("a{bs}u002db{bs}n{bs}q{bs}u12{bs}ud83d{bs}ude00{bs}{bs}");
    let expected = format!("a-b\n{bs}q{bs}u12{}{bs}", char::from_u32(0x1f600).unwrap());
    assert_eq!(unescape(&input), expected);
    let lone = format!("{bs}ud83d!");
    assert_eq!(unescape(&lone), lone, "a lone surrogate is kept as is");
}

/// Every simple JSON escape decodes (security: a configured secret may hold these).
#[test]
fn unescape_decodes_every_simple_escape() {
    let bs = char::from(0x5c_u8);
    let input: String = [b'"', b'/', 0x5c, b'b', b'f', b'n', b'r', b't']
        .map(|b| format!("{bs}{}", char::from(b)))
        .concat();
    let expected: String = [
        '"',
        '/',
        bs,
        char::from(8),
        char::from(12),
        '\n',
        '\r',
        '\t',
    ]
    .iter()
    .collect();
    assert_eq!(unescape(&input), expected);
}

/// The contrived worst case for the bound: broken JSON whose key holds the next level and
/// has a backslash, so every level is both visited and unescaped. It is recorded.
#[test]
fn unescape_worst_case_shape_is_recorded() {
    let mut text = format!("{}{}", "x".repeat(200 * 1024), char::from(0x5c_u8));
    for _ in 0..5 {
        text = format!("{{{}: tru", serde_json::to_string(&text).unwrap());
    }
    let body = ok_body(&text);
    let mut scan = Scan::new(usize::MAX);
    assert!(scan.text(&body).is_ok());
    let ratio = scan.work / body.len();
    assert!(ratio > 26, "ratio {ratio}: not past the old bound");
    assert!(scan.work <= scan_limit(body.len()), "work {}", scan.work);
    let (errors, written, _) = record_one(&body, SECRET);
    assert_eq!(errors, []);
    assert!(written);
}

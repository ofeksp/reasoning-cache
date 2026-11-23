use super::*;
use crate::replay::RecordError;
use crate::replay::tests::{
    HALVES, SECRET, blocks_body, escaped_secret, ok_body, raw_block, raw_body, reader_text,
    record_one, split_key,
};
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
    scan.body(&body).unwrap();
    assert!(!scan.incomplete, "work {} > {limit}", scan.work);
    assert!(scan.work <= 8 * body.len(), "work {}", scan.work);
    // Memory is bounded by the same count.
    let names: usize = scan.fields.keys().map(String::len).sum();
    let fields = scan.by_field.iter().chain(scan.by_level.values());
    let held = scan.all.len() + names + fields.map(String::len).sum::<usize>();
    assert!(held <= scan.work, "held {held} > work {}", scan.work);

    // Over the bound: refused, before allocating past it.
    let mut tight = Scan::new(scan.work - 1);
    assert!(tight.body(&body).is_err());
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
    scan.body(&body).unwrap();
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
    assert!(scan.body(&body).is_ok());
    let ratio = scan.work / body.len();
    assert!(ratio > 26, "ratio {ratio}: not past the old bound");
    assert!(scan.work <= scan_limit(body.len()), "work {}", scan.work);
    let (errors, written, _) = record_one(&body, SECRET);
    assert_eq!(errors, []);
    assert!(written);
}

// ---- quality/08: the reconstructed-text view (D50 b, d) ----

/// The scan work for one body, with or without the reconstructed-text view (tests).
pub(crate) fn body_work(body: &str, view: bool) -> usize {
    let mut scan = Scan::new(usize::MAX);
    let _ = if view {
        scan.body(body)
    } else {
        scan.parse(body, 0, 0, Role::Other)
    };
    scan.work
}

/// A kept `Decode` body is truncated, often mid-string: cut after the second half's
/// closing quote, or inside its string after the key's last character, the rebuilt text
/// still holds the key. No backslash anywhere, so the conservative rule does not apply.
/// Members in the API's order (`type` first), unlike `json!`'s sorted keys.
#[test]
fn may_contain_split_secret_in_truncated_body() {
    let [a, b] = HALVES;
    let body = format!(
        r#"{{"id":"msg_1","content":[{{"type":"text","text":"{a}"}},{{"type":"mystery","data":{{"text":"w"}}}},{{"type":"text","text":"{b}"}}],"usage":{{}}}}"#
    );
    assert!(serde_json::from_str::<serde_json::Value>(&body).is_ok());
    assert!(!body.contains(char::from(0x5c_u8)));
    let end = body.find(HALVES[1]).unwrap() + HALVES[1].len();
    for (name, cut) in [("after the quote", end + 1), ("inside the string", end)] {
        let kept = &body[..cut];
        assert!(serde_json::from_str::<serde_json::Value>(kept).is_err());
        assert!(may_contain(kept, &split_key()), "{name}");
    }
    // A cut before the key is complete does not invent it, nor does a cut inside a
    // non-string `text` member.
    assert!(!may_contain(&body[..end - 1], &split_key()));
    let nested = body.replace(r#""text":"nt"#, r#""text":{"x":"nt"#);
    let end = nested.find(HALVES[1]).unwrap() + HALVES[1].len();
    assert!(!may_contain(&nested[..end], &split_key()));
    // Tests minor 3: the thinking view of a cut body.
    let mid = r#"{"type":"mystery","data":{"thinking":"w"}}"#;
    let thinking = |s| raw_block("thinking", "thinking", s);
    let body = raw_body(&[thinking(a), mid.into(), thinking(b)].join(","));
    let end = body.find(b).unwrap() + b.len();
    assert!(may_contain(&body[..end], &split_key()), "thinking cut");
}

/// For bodies that decode, the rebuilt text is what `MessagesResponse::text()` returns,
/// and the thinking view joins the thinking blocks.
#[test]
fn rebuilt_text_agrees_with_the_reader() {
    let fallback = json!({"type": "fallback", "from": {"model": "a"}, "to": {"model": "b"},
        "trigger": {"type": "refusal"}, "text": "not text"});
    let bs = char::from(0x5c_u8);
    for (name, content, thinking) in [
        ("text only", json!([{"type": "text", "text": "one"}]), ""),
        (
            "mixed known and unknown",
            json!([
                {"type": "text", "text": "a", "meta": {"text": "no"}},
                {"type": "thinking", "thinking": "t1", "signature": "s", "text": "no"},
                {"type": "mystery", "text": "no", "content": [{"type": "text", "text": "no"}]},
                {"type": "text", "text": "b"},
                {"type": "thinking", "thinking": "t2", "signature": "s"},
                {"type": "redacted_thinking", "data": "no"},
            ]),
            "t1t2",
        ),
        (
            "fallback block",
            json!([{"type": "text", "text": "x"}, fallback, {"type": "text", "text": "y"}]),
            "",
        ),
        (
            "escapes and non-ASCII",
            json!([
                {"type": "text", "text": format!("q\"{bs}\n\u{e9}\u{1f600}")},
                {"type": "text", "text": "\t."},
            ]),
            "",
        ),
        ("no content", json!([]), ""),
    ] {
        let body = blocks_body(&content);
        let expected = reader_text(&body).unwrap_or_else(|| panic!("{name}: does not decode"));
        assert_eq!(
            rebuilt(&body),
            nonempty([expected, thinking.to_owned()]),
            "{name}"
        );
    }
    // Repeated members (raw JSON): the last `type` decides, the last member counts.
    for (name, content, thinking) in [
        ("text twice", r#"{"type":"text","text":"a","text":"b"}"#, ""),
        (
            "type text last",
            r#"{"type":"mystery","type":"text","text":"c"}"#,
            "",
        ),
        (
            "type text first",
            r#"{"type":"text","type":"mystery","text":"no"}"#,
            "",
        ),
        (
            "non-string type last",
            r#"{"type":"text","type":5,"text":"no"}"#,
            "",
        ),
        (
            "non-string text first",
            r#"{"type":"text","text":5,"text":"d"}"#,
            "",
        ),
        (
            "thinking twice",
            r#"{"type":"thinking","thinking":"no","thinking":"t","signature":"s"}"#,
            "t",
        ),
        (
            "thinking null last",
            r#"{"type":"thinking","thinking":"no","thinking":null,"signature":"s"}"#,
            "",
        ),
    ] {
        let body = raw_body(content);
        let expected = reader_text(&body).unwrap_or_else(|| panic!("{name}: does not decode"));
        assert_eq!(
            rebuilt(&body),
            nonempty([expected, thinking.to_owned()]),
            "{name}"
        );
    }
}

/// `views` without the empty ones (the scan keeps no empty view).
fn nonempty(views: [String; 2]) -> Vec<String> {
    views.into_iter().filter(|v| !v.is_empty()).collect()
}

/// The rebuilt `[text, thinking]` of a body that decodes (an empty view is not kept).
fn rebuilt(body: &str) -> Vec<String> {
    let mut scan = Scan::new(usize::MAX);
    scan.body(body).unwrap();
    scan.bodies
}

/// The worst case for the new view: one text block holding broken JSON whose key holds
/// the next level and has a backslash, four levels deep, so every level is decoded and
/// unescaped, both as the block's string and as the rebuilt text. It is near the
/// documented bound, past the bound before the view (35), and recorded.
#[test]
fn rebuilt_view_worst_case_shape_is_recorded() {
    let mut text = format!("{}{}", "x".repeat(200 * 1024), char::from(0x5c_u8));
    for _ in 0..4 {
        text = format!("{{{}: tru", serde_json::to_string(&text).unwrap());
    }
    let body = ok_body(&text);
    let mut scan = Scan::new(usize::MAX);
    assert!(scan.body(&body).is_ok());
    let ratio = scan.work / body.len();
    assert!(ratio >= 57, "ratio {ratio}: not the worst case");
    // Tests minor 1: the bound is tight (within 8 of the measured worst case).
    assert!(
        ratio + 8 >= SCAN_WORK_PER_BYTE,
        "ratio {ratio}: bound too loose"
    );
    assert!(scan.work <= scan_limit(body.len()), "work {}", scan.work);
    let (errors, written, _) = record_one(&body, SECRET);
    assert_eq!(errors, []);
    assert!(written);
}

/// `may_contain` is conservative when the view takes the scan over its bound.
#[test]
fn may_contain_is_conservative_when_the_view_overflows() {
    let body = blocks_body(&json!([
        {"type": "text", "text": "ordinary words, "},
        {"type": "text", "text": "more ordinary words"},
    ]));
    let (with, without) = (body_work(&body, true), body_work(&body, false));
    assert!(without < with);
    assert!(!may_contain_within(&body, SECRET, with));
    assert!(may_contain_within(
        &body,
        SECRET,
        without + (with - without) / 2
    ));
    assert!(may_contain_within(&body, SECRET, with - 1));
}

/// Codex 3, tests minor 5: locating a cut string is charged: the lines before the cut,
/// the whitespace before its opening quote and the cut prefix (pinned on a multi-line
/// body), and a scan over the bound is conservative.
#[test]
fn cut_member_charges_are_counted() {
    const CUT_WORK: usize = 166;
    let body = "{\n\"id\":\"msg_1\",\n\"content\":[{\"type\":\"text\",\"text\":\"abcdef";
    assert_eq!(body_work(body, true), CUT_WORK);
    assert!(!may_contain_within(body, SECRET, CUT_WORK));
    assert!(may_contain_within(body, SECRET, CUT_WORK - 1));
    // Whitespace before the opening quote of a string cut right after it.
    let pad = |n: usize| format!(r#"{{"content":[{{"type":"text","text":{}""#, " ".repeat(n));
    let limit = body_work(&pad(0), true);
    let mut padded = Scan::new(limit);
    assert!(padded.body(&pad(64 * 1024)).is_err());
    assert!(padded.incomplete, "whitespace walk not charged");
}

/// Codex 4: a body with nothing to rebuild retains nothing, even at a zero budget.
#[test]
fn empty_rebuilt_views_do_not_grow_at_zero_budget() {
    let mut scan = Scan::new(0);
    for _ in 0..100 {
        assert!(scan.body("{}").is_ok());
    }
    assert_eq!(scan.work, 0);
    assert!(scan.bodies.is_empty(), "{}", scan.bodies.len());
}

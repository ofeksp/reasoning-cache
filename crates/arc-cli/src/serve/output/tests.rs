//! G2's printing (M5/08g): caps, escaping, S's text window and the error messages.

#![allow(clippy::unwrap_used, clippy::panic)]

use serde_json::json;

use super::*;

fn printed(report: &Report<'_>) -> String {
    let mut out = Vec::new();
    write_report(report, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn lines_with<'a>(text: &'a str, label: &str) -> Vec<&'a str> {
    let prefix = format!("{label} ");
    text.lines().filter(|l| l.starts_with(&prefix)).collect()
}

fn cost() -> (MicroUsd, RoleCost) {
    (
        MicroUsd(1_500),
        RoleCost {
            target: MicroUsd(500),
            source: Some(MicroUsd(1_000)),
        },
    )
}

fn fallback<'a>(answer: Option<&'a str>, text: &'a str) -> Report<'a> {
    let (cost, role_cost) = cost();
    Report {
        outcome: Shown::Fallback {
            reason: Reason::BelowThreshold,
            answer,
            text,
        },
        matching: Some(Matching {
            best: Some(arc_serve::Score {
                entry: 0,
                score: 0.25,
            }),
            runner_up: None,
            margin: None,
        }),
        cost,
        role_cost,
    }
}

/// Every printed line is one of G2's labels, and no line holds a raw control or format
/// character (so a model, guest or cache string cannot move the cursor or reorder text).
fn assert_clean(text: &str) {
    for line in text.lines() {
        assert!(
            !line
                .chars()
                .any(|c| c.is_control() || arc_llm::escape::is_format_char(c)),
            "raw control character in {line:?}"
        );
    }
    for c in text.chars() {
        assert!(c == '\n' || !c.is_control(), "{c:?}");
    }
}

#[test]
fn a_hit_prints_its_labelled_lines_in_order() {
    let values = [json!(30), json!(0.5)];
    let outputs = json!({"total apples picked": 45});
    let narration = ["In the afternoon she picks 15 apples.".to_owned()];
    let report = Report {
        outcome: Shown::Hit {
            root: "compute the total",
            template: "Maya picks {{1}} apples",
            values: &values,
            outputs: &outputs,
            answer_output: "total apples picked",
            answer: &json!(45),
            narration: &narration,
            coverage: Coverage::Extrapolated,
        },
        matching: Some(Matching {
            best: Some(arc_serve::Score {
                entry: 0,
                score: 0.9,
            }),
            runner_up: Some(arc_serve::Score {
                entry: 1,
                score: 0.5,
            }),
            margin: Some(0.4),
        }),
        cost: MicroUsd(700),
        role_cost: RoleCost {
            target: MicroUsd(700),
            source: None,
        },
    };
    let text = printed(&report);
    let expected = "outcome hit\n\
        entry compute the total\n\
        template Maya picks {{1}} apples\n\
        scores best=0.9 (entry 0) runner-up=0.5 (entry 1) margin=0.4\n\
        values [30,0.5]\n\
        answer total apples picked = 45\n\
        coverage extrapolated\n\
        result total apples picked = 45\n\
        narration In the afternoon she picks 15 apples.\n\
        cost total=$0.000700 target=$0.000700\n";
    assert_eq!(text, expected);
}

/// G2's caps: 65 results print 64 and a count, a result over 1 KiB is cut (never inside an
/// escape), a narration over 64 lines prints 64 and a count, and control or format
/// characters in model, guest and cache text (root, template, values, results, narration,
/// S's answer and text) are escaped.
#[test]
fn output_caps_and_escaping() {
    let mut outputs = serde_json::Map::new();
    for i in 0..65 {
        outputs.insert(format!("r{i:02}"), json!(i));
    }
    outputs.insert("r00".to_owned(), json!("\u{1b}[31m".repeat(400)));
    let outputs = Value::Object(outputs);
    let narration: Vec<String> = (0..70).map(|i| format!("step {i}\u{202e}")).collect();
    let values = [json!("evil\u{7}"), json!(1)];
    let report = Report {
        outcome: Shown::Hit {
            root: "root\u{1b}]0;title\u{7}",
            template: "tmpl\r\n{{1}}",
            values: &values,
            outputs: &outputs,
            answer_output: "out\u{2028}",
            answer: &json!(1),
            narration: &narration,
            coverage: Coverage::Witnessed,
        },
        matching: None,
        cost: MicroUsd(0),
        role_cost: RoleCost {
            target: MicroUsd(0),
            source: None,
        },
    };
    let text = printed(&report);
    assert_clean(&text);
    assert!(text.starts_with("outcome hit\n"), "{text}");
    assert!(text.contains("entry root\\u{1b}]0;title\\u{7}\n"), "{text}");
    assert!(text.contains("template tmpl\\u{d}\\u{a}{{1}}\n"), "{text}");
    assert!(text.contains("answer out\\u{2028} = 1\n"), "{text}");
    // `serde_json` writes control characters in strings as JSON escapes; the backslash is
    // then escaped too, so nothing raw is left.
    assert!(text.contains("values [\"evil\\\\u0007\",1]\n"), "{text}");
    let results = lines_with(&text, "result");
    assert_eq!(results.len(), MAX_RESULTS);
    assert!(text.contains("results omitted 1\n"), "{text}");
    let long = results[0];
    assert!(long.ends_with(CUT_MARKER), "{long}");
    let body = long
        .strip_prefix("result ")
        .unwrap()
        .strip_suffix(CUT_MARKER)
        .unwrap();
    assert!(body.len() <= MAX_LINE_BYTES, "{}", body.len());
    assert!(body.len() > MAX_LINE_BYTES - 10, "{}", body.len());
    // Cut between escaped characters: the body is the escapes of a prefix of the item.
    let item = format!("r00 = {}", json(&outputs["r00"]));
    let mut prefix = String::new();
    for c in item.chars() {
        if prefix.len() >= body.len() {
            break;
        }
        push_escaped(&mut prefix, c);
    }
    assert_eq!(prefix, body);
    let narrated = lines_with(&text, "narration");
    assert_eq!(narrated.len(), MAX_LINES + 1, "64 lines and the count");
    assert!(narrated[0].ends_with("step 0\\u{202e}"), "{}", narrated[0]);
    assert!(text.contains("narration omitted 6\n"), "{text}");
    // A fallback's S answer and text are escaped too.
    let text = printed(&fallback(
        Some("4\u{1b}[2J"),
        "line\u{0}one\nThe answer is 4\u{1b}[2J",
    ));
    assert_clean(&text);
    assert!(text.contains("answer 4\\u{1b}[2J\n"), "{text}");
    assert!(text.contains("text line\\u{0}one\n"), "{text}");
}

/// The narration's byte bound: lines of 1 KiB stop at 16 KiB (16 lines), then a count.
#[test]
fn narration_stops_at_its_byte_bound() {
    let narration: Vec<String> = (0..20).map(|_| "x".repeat(MAX_LINE_BYTES)).collect();
    let mut out = Vec::new();
    write_narration(&narration, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(
        lines_with(&text, "narration").len(),
        16 + 1,
        "16 lines and the count"
    );
    assert!(text.ends_with("narration omitted 4\n"), "{text}");
}

/// Codex M8: S's reply without an answer line prints `answer none` and its text, and the
/// window keeps the **last** lines: a long reasoning's concluding line is printed after a
/// count of the omitted ones.
#[test]
fn fallback_without_answer_line_prints_concluding_text() {
    let mut reply: Vec<String> = (0..100).map(|i| format!("reasoning step {i}")).collect();
    reply.push("So the total is 45 apples.".to_owned());
    let reply = reply.join("\n");
    let text = printed(&fallback(None, &reply));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "outcome fallback reason=below-threshold");
    assert_eq!(
        lines[1],
        "scores best=0.25 (entry 0) runner-up=none margin=n/a"
    );
    assert_eq!(lines[2], "answer none");
    assert_eq!(lines[3], "text omitted 37");
    let shown = lines_with(&text, "text");
    assert_eq!(shown.len(), 1 + MAX_LINES);
    assert_eq!(shown[1], "text reasoning step 37");
    assert_eq!(shown[MAX_LINES], "text So the total is 45 apples.");
    assert_eq!(
        lines.last().copied(),
        Some("cost total=$0.001500 target=$0.000500 source=$0.001000")
    );
    // A short reply: every line, no count line.
    let text = printed(&fallback(None, "Paris.\n\nIt is the capital."));
    assert_eq!(
        lines_with(&text, "text"),
        ["text Paris.", "text ", "text It is the capital."]
    );
    assert!(!text.contains("text omitted"), "{text}");
}

/// Codex spec B3: text after the answer line (a correction) stays visible beside the answer.
#[test]
fn fallback_preserves_correction_after_answer_line() {
    let reply = "Work: 24 + 12.\nThe answer is 36.\nCorrection: she gave 6 away, so 30.";
    let text = printed(&fallback(Some("36"), reply));
    assert!(text.contains("\nanswer 36\n"), "{text}");
    assert_eq!(
        lines_with(&text, "text"),
        [
            "text Work: 24 + 12.",
            "text The answer is 36.",
            "text Correction: she gave 6 away, so 30."
        ]
    );
}

/// A source line longer than 1 KiB escaped is split into chunks of at most 1 KiB, each cut
/// between escapes and between UTF-8 characters, nothing dropped; the window's byte bound is
/// 16 KiB.
#[test]
fn long_text_lines_are_chunked_without_splitting_escapes() {
    let line = format!("{}{}", "é\u{1}".repeat(300), "end");
    let chunks = escaped_chunks(&line, MAX_LINE_BYTES);
    assert!(chunks.len() > 1);
    for chunk in &chunks {
        assert!(chunk.len() <= MAX_LINE_BYTES, "{}", chunk.len());
        assert!(
            chunk.starts_with('é') || chunk.starts_with("\\u{1}"),
            "{chunk}"
        );
    }
    assert_eq!(chunks.concat(), arc_llm::escape::escape_untrusted(&line));
    assert_eq!(escaped_chunks("", 8), [""]);
    // 40 lines of 1 KiB: only the last 16 fit 16 KiB.
    let reply: Vec<String> = (0..40)
        .map(|i| format!("{i:04}{}", "y".repeat(1020)))
        .collect();
    let mut out = Vec::new();
    write_text(&reply.join("\n"), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let shown = lines_with(&text, "text");
    assert_eq!(shown[0], "text omitted 24");
    assert_eq!(shown.len(), 17);
    assert!(shown[1].starts_with("text 0024"), "{}", shown[1]);
    assert!(shown[16].starts_with("text 0039"), "{}", shown[16]);
}

/// G2: `ServeError::Busy` has its own message; other errors print with their causes.
#[test]
fn busy_serve_error_has_its_own_message() {
    let busy = serve_error_message(&ServeError::Busy);
    assert!(busy.contains("still running an earlier serve"), "{busy}");
    assert!(busy.contains("try again"), "{busy}");
    assert_ne!(busy, ServeError::Busy.to_string());
    let input = ServeError::Input {
        problems: vec!["the question is empty\u{1b}".to_owned()],
    };
    assert_eq!(
        serve_error_message(&input),
        "the question: the question is empty\\u{1b}"
    );
}

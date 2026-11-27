//! M5/08g, the input-scan fix (D67 b, amended): `check_inputs` scans the caller's query,
//! transcript and golden label as prose (`LlmClient::may_contain_secret_in_prose`), so LaTeX
//! (`\frac{1}{2}`) passes a live-scanned client, while the markers and a live client's own key
//! are still refused in every form the response-body scan finds them (literal, JSON-escaped in
//! prose, inside a JSON-shaped text, split across a response body's text blocks), before any
//! call or file. A text over its size cap is refused for its size and not scanned.

use super::*;

/// A key only the keyed fake knows (not a marker), built at run time.
fn test_key() -> String {
    ["key", "prose", "SYNTHETIC", "4242"].concat()
}

/// A key-shaped marker (`has_secret_marker`), built at run time so no source line holds it.
fn marker() -> String {
    ["sk", "ant", "api03", "SYNTHETIC"].join("-")
}

/// A fake client over `fake` whose scan also finds `key` (as a live client finds its own).
fn keyed(fake: &Arc<FakeTransport>, key: &str) -> Arc<LlmClient> {
    let roles = RoleConfigs::defaults();
    Arc::new(LlmClient::fake_with_test_key(roles, Arc::clone(fake), key))
}

/// Which client of the build knows the key.
#[derive(Debug, Clone, Copy)]
enum Keyed {
    Models,
    Judge,
    Primitives,
}

/// A rig whose `which` client is live-scanned for `key`.
fn rig_keyed(which: Keyed, key: &str) -> Rig {
    let mut rig = Rig::new(cfg(1));
    match which {
        Keyed::Models => rig.env.models = keyed(&rig.models, key),
        Keyed::Judge => rig.env.judge = keyed(&rig.judge, key),
        Keyed::Primitives => {
            let p = LlmPrimitivesConfig::default();
            rig.env.primitives = Some((keyed(&rig.prims, key), p));
        }
    }
    rig
}

/// `s` with its first character written as a JSON `\uXXXX` escape.
fn first_escaped(s: &str) -> String {
    let mut chars = s.chars();
    let first = chars.next().unwrap();
    format!("\\u{:04x}{}", u32::from(first), chars.as_str())
}

/// Copied (not moved) from `secrets.rs`'s
/// `a_diagnostic_holding_a_key_split_across_text_blocks_is_withheld`: a response body whose
/// text blocks, joined as readers join them, spell `key` (one half each, a non-text block
/// between them).
fn split_body(key: &str) -> String {
    let (a, b) = key.split_at(key.len() / 2);
    format!(
        r#"{{"id":"msg_1","content":[{{"type":"text","text":"{a}"}},{{"type":"mystery","data":{{"text":"w"}}}},{{"type":"text","text":"{b}"}}],"usage":{{}}}}"#
    )
}

/// [`split_body`] as the contents of a JSON string (escaped, without the outer quotes).
fn escaped_split_body(key: &str) -> String {
    let quoted = serde_json::to_string(&split_body(key)).unwrap();
    quoted[1..quoted.len() - 1].to_owned()
}

/// 08g Codex r1a 3: [`split_body`] cut off inside its second text block, after an escaped
/// quote, so the scan's reconstruction of the unfinished member loses the second half.
fn cut_split_body(key: &str) -> String {
    let (a, b) = key.split_at(key.len() / 2);
    format!(
        r#"{{"id":"msg_1","content":[{{"type":"text","text":"{a}"}},{{"type":"text","text":"{b} said \"so"#
    )
}

/// LaTeX texts: every one holds backslashes and none is JSON.
const LATEX_QUERY: &str = r"Maya picks $24$ apples in the morning and $\frac{1}{2}$ times as many \
in the afternoon. How many apples does she pick in total?";
const LATEX_TRANSCRIPT: &str = r"In the afternoon she picks $24 \cdot \frac{1}{2} = 12$ apples.
\begin{align} 24 + 12 &= 36 \end{align} The answer is $\boxed{36}$.";
const LATEX_GOLDEN: &str = r"$\boxed{36}$";

/// The three texts with `slot` (0 query, 1 transcript, 2 golden label) replaced by `text`.
fn with_slot(slot: usize, text: &str) -> RootTexts<'_> {
    let seed = seed_texts();
    match slot {
        0 => RootTexts {
            query: text,
            ..seed
        },
        1 => RootTexts {
            transcript: text,
            ..seed
        },
        _ => RootTexts {
            golden: text,
            ..seed
        },
    }
}

/// One case's forms of a secret: a label and the text.
type Forms = Vec<(&'static str, String)>;

const SLOTS: [&str; 3] = ["query", "transcript", "golden label"];

/// The LaTeX query, transcript and golden label pass the input check of a build whose every
/// client (each in turn) is live-scanned: before the fix, any non-JSON text with a backslash
/// was refused as a possible key.
#[tokio::test(flavor = "multi_thread")]
async fn latex_inputs_pass_live_input_scan() {
    let key = test_key();
    for which in [Keyed::Models, Keyed::Judge, Keyed::Primitives] {
        let rig = rig_keyed(which, &key);
        let texts = RootTexts {
            query: LATEX_QUERY,
            transcript: LATEX_TRANSCRIPT,
            golden: LATEX_GOLDEN,
        };
        if let Err(e) = check_inputs(texts, &rig.env) {
            panic!("{which:?}: {e}");
        }
        for (slot, text) in [LATEX_QUERY, LATEX_TRANSCRIPT, LATEX_GOLDEN]
            .into_iter()
            .enumerate()
        {
            if let Err(e) = check_inputs(with_slot(slot, text), &rig.env) {
                panic!("{which:?} {}: {e}", SLOTS[slot]);
            }
        }
        // Brace-led LaTeX (a `{` first, then a backslash, not a `"`): not a cut-off body, so
        // read as prose (08g review S-m1/R-m1). A valid JSON text holding LaTeX (an escaped
        // backslash) parses, so its decoded form (`{"work":"\sqrt{2}"}`, no longer JSON) is
        // scanned for the key but not refused as a cut-off body (08g Codex round 2, C2-2).
        for text in [
            r"{\frac{1}{2}}",
            r" {\bf Step 1} x = \sqrt{2}",
            "{\n  \\bf Step 1} so \\frac{1}{2}",
            r#"{"work":"\\sqrt{2}"}"#,
            r#" { "work": "\\frac{1}{2} = 0.5", "answer": "$\\boxed{36}$" }"#,
            r#"[{"role":"assistant","text":"\\begin{align} x &= 1 \\end{align}"}]"#,
        ] {
            for (slot, what) in SLOTS.into_iter().enumerate() {
                if let Err(e) = check_inputs(with_slot(slot, text), &rig.env) {
                    panic!("{which:?} {what} {text:?}: {e}");
                }
            }
        }
    }
}

/// The key (a live client's own) and the marker (every client's) are still refused in each of
/// the three texts, before any call and before the store directory exists: written plainly in
/// prose, plainly inside LaTeX prose, JSON-escaped in prose (its first character as `\uXXXX`),
/// inside a JSON-shaped text (plain and escaped), and split across a response-shaped body's
/// text blocks. The error names the text and never echoes the secret.
#[tokio::test(flavor = "multi_thread")]
async fn test_key_in_prose_input_still_refused() {
    let key = test_key();
    let m = marker();
    let forms = |secret: &str| {
        vec![
            ("plain", format!("Maya's note {secret} says 24 apples.")),
            (
                "in LaTeX",
                format!(r"Maya picks $\frac{{1}}{{2}}$ of {secret} apples."),
            ),
            (
                "escaped in prose",
                format!(
                    r"Maya picks $\frac{{1}}{{2}}$ of {} apples.",
                    first_escaped(secret)
                ),
            ),
            (
                "JSON-shaped",
                serde_json::json!({"note": secret}).to_string(),
            ),
            (
                "escaped in JSON",
                format!(r#"{{"note": "{}"}}"#, first_escaped(secret)),
            ),
            ("split across text blocks", split_body(secret)),
            // r5 Codex 1: the split body copied out of a JSON string field, its quotes still
            // escaped (`{\"id\":…`).
            ("split, JSON-escaped", escaped_split_body(secret)),
            (
                "split, cut off after an escaped quote",
                cut_split_body(secret),
            ),
            // r6 Codex 1: the cut split body as a string inside a valid JSON transcript.
            (
                "split, cut off, inside a JSON string",
                serde_json::json!({"diagnostic": cut_split_body(secret)}).to_string(),
            ),
        ]
    };
    // The key through each keyed client, and the marker through a build with no key at all.
    let mut cases: Vec<(String, Rig, Forms)> = Vec::new();
    for which in [Keyed::Models, Keyed::Judge, Keyed::Primitives] {
        cases.push((
            format!("key, {which:?}"),
            rig_keyed(which, &key),
            forms(&key),
        ));
    }
    cases.push(("marker, no key".to_owned(), Rig::new(cfg(1)), forms(&m)));
    for (who, rig, forms) in &cases {
        for (form, text) in forms {
            for (slot, what) in SLOTS.into_iter().enumerate() {
                let label = format!("{who}, {form}, {what}");
                let e = err(
                    build_cache(with_slot(slot, text), &rig.store(), rig.key(), &rig.env).await,
                );
                let BuildError::InvalidInput { problems } = &e.error else {
                    panic!("{label}: {e:?}");
                };
                let expected = format!("the {what} may hold a secret (an API key)");
                assert_eq!(problems, &vec![expected], "{label}");
                assert_eq!(rig.requests(), (0, 0, 0), "{label}");
                assert!(!rig.store().exists(), "{label}");
                let shown = e.to_string();
                assert!(
                    !shown.contains(&key) && !shown.contains(&m),
                    "{label}: {shown}"
                );
            }
        }
    }
}

/// Codex spec M3: a transcript already over its size cap is refused for its size only; its
/// text is not scanned (the key it holds would otherwise add a secret problem).
#[tokio::test(flavor = "multi_thread")]
async fn oversized_transcript_is_not_scanned() {
    let key = test_key();
    let rig = rig_keyed(Keyed::Models, &key);
    let cap = rig.env.builder.max_transcript_bytes;
    let text = format!("{key} {} {}", "a".repeat(cap), marker());
    let e = check_inputs(with_slot(1, &text), &rig.env).unwrap_err();
    let BuildError::InvalidInput { problems } = &e else {
        panic!("{e:?}");
    };
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("the transcript is at least ")
            && problems[0].ends_with(&format!("bytes as sent, over the cap of {cap}")),
        "{problems:?}"
    );
    // At its cap, the same key is found.
    let text = format!("{key} {}", "a".repeat(cap - key.len() - 1));
    let e = check_inputs(with_slot(1, &text), &rig.env).unwrap_err();
    let BuildError::InvalidInput { problems } = &e else {
        panic!("{e:?}");
    };
    assert_eq!(
        problems,
        &vec!["the transcript may hold a secret (an API key)".to_owned()]
    );
}

/// The scan's work and depth bound still refuses (the verdict kept by the fix): a JSON-shaped
/// transcript nested deeper than the scan follows is refused as a possible secret, while the
/// same nesting as prose with a backslash, but within the bound, passes.
#[tokio::test(flavor = "multi_thread")]
async fn a_text_the_scan_cannot_finish_is_still_refused() {
    let rig = rig_keyed(Keyed::Models, &test_key());
    let deep = format!("{}{}", "[".repeat(150), "]".repeat(150));
    let e = check_inputs(with_slot(1, &deep), &rig.env).unwrap_err();
    let BuildError::InvalidInput { problems } = &e else {
        panic!("{e:?}");
    };
    assert_eq!(
        problems,
        &vec!["the transcript may hold a secret (an API key)".to_owned()]
    );
    let shallow = format!(r"{}\frac{{1}}{{2}}{}", "[".repeat(50), "]".repeat(50));
    check_inputs(with_slot(1, &shallow), &rig.env).unwrap();
}

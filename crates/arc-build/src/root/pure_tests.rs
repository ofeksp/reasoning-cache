//! Root validation's text rule and entry-point threshold: tests that build no guest component.
//! They live outside `root::tests` so the one-at-a-time `function-build` nextest group, which
//! names that module (`.config/nextest.toml`), does not queue them behind the guest builds.

use arc_embed::FakeEmbedder;

use super::*;

#[test]
fn entry_points_threshold_is_validated() {
    let embedder = || -> Arc<dyn Embedder> { Arc::new(FakeEmbedder::new(256).unwrap()) };
    for bad in [f32::NAN, 1.5, -1.5] {
        let r = EntryPoints::new(embedder(), bad);
        assert!(
            matches!(r, Err(RegistryError::InvalidThreshold { .. })),
            "{bad}"
        );
    }
    assert!(EntryPoints::new(embedder(), 1.0).is_ok());
}

/// quality/01 B1(c): the one root-text rule. Each text is measured as sent (a raw length under
/// its cap does not save it), a blank one is empty, the golden label is held to the smaller of
/// `max_text_bytes` and `max_query_bytes`, and the problems come in the order query,
/// transcript, golden label.
#[test]
fn root_text_rule() {
    use crate::prompts::sent_text_len;
    let mut c = BuilderConfig::default();
    (c.max_query_bytes, c.max_transcript_bytes, c.max_text_bytes) = (20, 30, 12);
    let rule = |query, transcript, golden, c: &BuilderConfig| {
        let texts = RootTexts {
            query,
            transcript,
            golden,
        };
        texts.problems(c)
    };
    let over = |what, text: &str, cap| {
        let len = sent_text_len(text);
        assert!(text.len() <= cap && len > cap, "{what}");
        format!("the {what} is at least {len} bytes as sent, over the cap of {cap}")
    };
    let (q, t, g) = ("<".repeat(4), "\"".repeat(16), "\\".repeat(7));
    assert_eq!(
        rule(&q, &t, &g, &c),
        [
            over("query", &q, 20),
            over("transcript", &t, 30),
            over("golden label", &g, 12),
        ]
    );
    assert_eq!(
        rule(" ", "\n\t", "\u{3000}", &c),
        [
            "the query is empty",
            "the transcript is empty",
            "the golden label is empty"
        ]
    );
    let at_cap = "g".repeat(12);
    assert_eq!(rule("q", "t", &at_cap, &c), Vec::<String>::new());
    // The golden label against the smaller cap, whichever it is.
    let g = "<xx".to_owned();
    assert_eq!(rule("q", "t", &g, &c), Vec::<String>::new());
    c.max_query_bytes = 7;
    assert_eq!(rule("q", "t", &g, &c), [over("golden label", &g, 7)]);
    c.max_query_bytes = 20;
    let g = "<<x".to_owned();
    assert_eq!(rule("q", "t", &g, &c), [over("golden label", &g, 12)]);
}

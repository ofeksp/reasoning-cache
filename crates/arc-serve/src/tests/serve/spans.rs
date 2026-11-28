//! M5/10b2 B1: one span per serve step under a capturing subscriber, for each path (fast
//! accept, equivalence hit, `below-threshold`, `unexplained-number`): a step that did not run
//! has no span, the model calls' `complete` spans nest inside their step, an event from IS1's
//! blocking task reaches the serve's subscriber inside `match`, and no span field holds the
//! question, a value, the answer, the narration or S's reply (marker strings, D66's rule).

use std::future::Future;
use std::io::Write as _;

use tracing::instrument::WithSubscriber as _;
use tracing_subscriber::fmt::format::FmtSpan;

use super::*;

#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Runs `f` under a scoped `fmt` subscriber at `trace` (no timestamp, so no digits but the
/// durations), returning its output.
async fn traced<T>(f: impl Future<Output = T>) -> (T, String) {
    // As arc-build's span tests: a second, never-default dispatcher kept alive, so a callsite's
    // cached interest never hides it from this test's subscriber.
    static SECOND: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    SECOND.get_or_init(|| tracing::Dispatch::new(tracing_subscriber::Registry::default()));
    let out = Captured::default();
    let writer = out.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_timer(())
        .with_span_events(FmtSpan::CLOSE)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let value = f.with_subscriber(subscriber).await;
    let _ = out.clone().flush();
    let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
    (value, text)
}

/// A line's span path (`serve{…}:match{…}`) and its last element's name and fields.
fn path(line: &str) -> Option<&str> {
    let head = line.split(": arc_").next()?;
    let levels = ["TRACE ", "DEBUG ", "INFO ", "WARN ", "ERROR "];
    levels
        .iter()
        .find_map(|lvl| head.split_once(lvl).map(|(_, p)| p.trim()))
}

/// The names along a line's span path.
fn names(line: &str) -> Vec<String> {
    let Some(p) = path(line) else {
        return Vec::new();
    };
    p.split(':')
        .map(|el| el.split('{').next().unwrap_or("").to_owned())
        .collect()
}

/// The fields of every closed span named `name`, with the names of its ancestors.
fn closed(text: &str, name: &str) -> Vec<(Vec<String>, String)> {
    (text.lines())
        .filter(|l| l.contains(": close time.busy="))
        .filter_map(|l| {
            let last = path(l)?.rsplit(':').next()?;
            let fields = if last == name {
                String::new()
            } else {
                let inner = last.strip_prefix(&format!("{name}{{"))?;
                inner.strip_suffix('}')?.to_owned()
            };
            let mut ancestors = names(l);
            ancestors.pop();
            Some((ancestors, fields))
        })
        .collect()
}

/// The names of the closed spans, in the order their close lines were written.
fn close_order(text: &str) -> Vec<String> {
    (text.lines())
        .filter(|l| l.contains(": close time.busy="))
        .filter_map(|l| names(l).pop())
        .collect()
}

/// The one closed span `name`'s fields, checked to hold `want` (each `key=value`) and `ms`,
/// directly inside `serve`.
#[track_caller]
fn step(text: &str, name: &str, want: &[&str]) -> String {
    let spans = closed(text, name);
    assert_eq!(spans.len(), 1, "{name}: {text}");
    let (ancestors, fields) = spans.into_iter().next().unwrap();
    if name != "serve" {
        assert_eq!(ancestors, ["serve"], "{name}: {text}");
    }
    let parts: Vec<&str> = fields.split(' ').collect();
    for w in want {
        assert!(parts.contains(w), "{name}: {w} not in {fields}");
    }
    assert!(
        parts.iter().any(|p| p.strip_prefix("ms=").is_some()),
        "{name}: no ms in {fields}"
    );
    fields
}

#[track_caller]
fn absent(text: &str, name: &str) {
    assert!(closed(text, name).is_empty(), "{name} ran: {text}");
}

/// The `complete` spans' parents (the step each model call ran in).
fn calls_in(text: &str) -> Vec<String> {
    closed(text, "complete")
        .into_iter()
        .map(|(a, _)| a.join(":"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fast_accept_has_match_extract_check_dispatch_and_no_equivalence() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_raw(extraction(json!([5, 3])));
    let (served, text) = traced(s.serve(SEED)).await;
    assert!(hit(&served.unwrap()).fast_accept);
    step(&text, "serve", &["outcome=hit"]);
    step(&text, "match", &["keys=2", "entries=1", "outcome=selected"]);
    step(&text, "extract", &["outcome=ok"]);
    step(
        &text,
        "check",
        &["outcome=ok", "coverage=witnessed", "fast_accept=true"],
    );
    step(&text, "dispatch", &["outcome=ok", "fault=none"]);
    absent(&text, "equivalence");
    absent(&text, "source");
    assert_eq!(calls_in(&text), ["serve:extract"]);
    // Each step's span closes when the step ends (Codex r1 #3), so its close line's busy/idle
    // times cover that step only: in execution order, `match` before extraction's model call.
    assert_eq!(
        close_order(&text),
        ["match", "complete", "extract", "check", "dispatch", "serve"],
        "{text}"
    );
    // IS1's scoring runs in a blocking task: its event reaches this subscriber, inside `match`.
    let embedded: Vec<&str> = (text.lines())
        .filter(|l| l.contains("TOPIC-EMBEDDED"))
        .collect();
    assert_eq!(embedded.len(), 1, "{text}");
    assert_eq!(names(embedded[0]), ["serve", "match"], "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_equivalence_hit_has_every_cache_step_and_no_field_holds_content() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    let question = "If Tom starts with 48271 apples and then buys 69621, how many does he have? \
                    QMARKERZ";
    fake.push_raw(extraction(json!([48271, 69621])));
    fake.push_raw(verdict(true, &[]));
    let (served, text) = traced(s.serve(question)).await;
    let served = served.unwrap();
    let hit = hit(&served);
    assert_eq!(hit.answer, json!(117_892));
    assert_eq!(hit.narration, ["added the two numbers: 117892".to_owned()]);
    step(&text, "serve", &["outcome=hit"]);
    step(&text, "match", &["outcome=selected"]);
    step(&text, "extract", &["outcome=ok"]);
    step(
        &text,
        "check",
        &["outcome=ok", "coverage=extrapolated", "fast_accept=false"],
    );
    step(&text, "dispatch", &["outcome=ok", "fault=none"]);
    step(&text, "equivalence", &["outcome=ok", "verdict=same"]);
    absent(&text, "source");
    assert_eq!(calls_in(&text), ["serve:extract", "serve:equivalence"]);
    // The question, the values, the answer and the narration are in no line.
    for marker in ["QMARKERZ", "48271", "69621", "117892", "added the two"] {
        assert!(!text.contains(marker), "{marker}: {text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn below_threshold_has_match_and_source_only() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_raw(s_reply(
        "SREPLYMARKER working.\nThe answer is PARISMARKER.",
        "end_turn",
    ));
    let (served, text) = traced(s.serve(UNRELATED)).await;
    let served = served.unwrap();
    assert_eq!(source(&served).fallback.reason, Reason::BelowThreshold);
    step(&text, "serve", &["outcome=fallback"]);
    step(&text, "match", &["outcome=below-threshold"]);
    step(&text, "source", &["outcome=ok"]);
    for name in ["extract", "check", "dispatch", "equivalence"] {
        absent(&text, name);
    }
    assert_eq!(calls_in(&text), ["serve:source"]);
    for marker in ["capital", "France", "SREPLYMARKER", "PARISMARKER"] {
        assert!(!text.contains(marker), "{marker}: {text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unexplained_number_has_no_dispatch() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    let question = "Tom has 7 apples and buys 4 more, then eats 2. How many apples does he have?";
    fake.push_raw(extraction(json!([7, 4])));
    fake.push_raw(s_reply("Working.\nThe answer is 9.", "end_turn"));
    let (served, text) = traced(s.serve(question)).await;
    let served = served.unwrap();
    assert_eq!(source(&served).fallback.reason, Reason::UnexplainedNumber);
    step(&text, "serve", &["outcome=fallback"]);
    step(&text, "match", &["outcome=selected"]);
    step(&text, "extract", &["outcome=ok"]);
    step(&text, "check", &["outcome=unexplained-number"]);
    step(&text, "source", &["outcome=ok"]);
    absent(&text, "dispatch");
    absent(&text, "equivalence");
    assert_eq!(calls_in(&text), ["serve:extract", "serve:source"]);
}

/// An error ends the serve span with `outcome=error` (an S reply cut by `max_tokens`).
#[tokio::test(flavor = "multi_thread")]
async fn an_error_is_the_serve_spans_outcome() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_raw(s_reply("cut", "max_tokens"));
    let (served, text) = traced(s.serve(UNRELATED)).await;
    assert!(served.is_err());
    step(&text, "serve", &["outcome=error"]);
    step(&text, "source", &["outcome=source"]);
}

/// B1: a not-equivalent and an uncertain verdict each name their verdict
/// on the equivalence span (different, uncertain), with the reason as its outcome; T's
/// differences are kept on the fallback and are nowhere in the trace (M5/13c C1).
#[tokio::test(flavor = "multi_thread")]
async fn equivalence_span_names_different_and_uncertain() {
    let q = "Tom has 7 apples and buys 4 more. How many apples did he buy?";
    let cases = [
        (
            verdict(false, &["asks for the apples bought"]),
            "verdict=different",
            "outcome=not-equivalent",
        ),
        (
            verdict(true, &["asks for the apples bought"]),
            "verdict=uncertain",
            "outcome=equivalence-uncertain",
        ),
    ];
    for (reply, want, outcome) in cases {
        let fake = Arc::new(FakeTransport::new());
        let s = session(apples(), &free_client(&fake));
        fake.push_raw(extraction(json!([7, 4])));
        fake.push_raw(reply);
        fake.push_raw(s_reply("Working.\nThe answer is 4.", "end_turn"));
        let (served, text) = traced(s.serve(q)).await;
        assert!(served.is_ok(), "{text}");
        step(&text, "equivalence", &[want, outcome]);
        step(&text, "serve", &["outcome=fallback"]);
        // M5/13c C1: the differences reach `Fallback::differences` (stdout prints them), never
        // the trace.
        let fallback = match served.unwrap().outcome {
            Outcome::Source(s) => s.fallback,
            Outcome::Hit(_) => panic!("a fallback"),
        };
        assert_eq!(fallback.differences, ["asks for the apples bought"]);
        assert!(!text.contains("apples bought"), "{text}");
    }
}

/// B1: a trapping guest names its fault class on the dispatch span.
#[tokio::test(flavor = "multi_thread")]
async fn dispatch_span_names_the_fault_class() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(one_number("panic"), &free_client(&fake));
    fake.push_raw(extraction(json!([21])));
    fake.push_raw(s_reply("Working.\nThe answer is 42.", "end_turn"));
    let (served, text) = traced(s.serve("Double 21.")).await;
    assert_eq!(source(&served.unwrap()).fallback.reason, Reason::CacheFault);
    step(&text, "dispatch", &["outcome=cache-fault", "fault=trap"]);
    absent(&text, "equivalence");
}

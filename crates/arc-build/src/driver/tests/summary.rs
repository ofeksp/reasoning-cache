//! D66: the build summary (A4), the stop rule's early stop (A6), the spans and events (A3) and
//! what never reaches them (A9), on scripted fakes.
#![allow(clippy::assert_is_empty, clippy::large_futures)]

use std::io::Write as _;

use tracing::instrument::WithSubscriber as _;
use tracing_subscriber::fmt::format::FmtSpan;

use super::*;
use crate::summary::{
    BuildSummary, FunctionOutcome, RootResult, StopReason, StopVerdict, TryOutcome,
};
use crate::test_support::{ADD_AGAIN, ADD_DESC, FIRST, SECOND, paid_client};

use FunctionOutcome::{Accepted, Failed, Interrupted};

/// Everything a scoped `fmt` subscriber writes.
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

impl Captured {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }

    /// The close lines of spans named `name`: `<time> <LEVEL> <span path>: <target>: close …`,
    /// the path's last element `name` or `name{fields}`.
    fn closed(&self, name: &str) -> Vec<String> {
        let text = self.text();
        (text.lines())
            .filter(|l| l.contains(": close time.busy="))
            .filter(|l| {
                let head = l.split(": arc_").next().unwrap_or("");
                let levels = ["TRACE ", "DEBUG ", "INFO ", "WARN ", "ERROR "];
                let path = (levels.iter())
                    .find_map(|lvl| head.split_once(lvl).map(|(_, p)| p))
                    .unwrap_or("");
                let last = path.rsplit(':').next().unwrap_or("");
                last == name || last.starts_with(&format!("{name}{{"))
            })
            .map(str::to_owned)
            .collect()
    }
}

/// Runs `build` under a scoped subscriber at `trace` writing to the returned capture.
async fn traced<T>(build: impl Future<Output = T>) -> (T, Captured) {
    let out = Captured::default();
    let writer = out.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_span_events(FmtSpan::CLOSE)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let value = build.with_subscriber(subscriber).await;
    let _ = out.clone().flush();
    (value, out)
}

fn names(s: &BuildSummary) -> Vec<(u8, &str, FunctionOutcome, Vec<TryOutcome>)> {
    (s.functions.iter())
        .map(|f| (f.attempt, f.function.as_str(), f.outcome, f.tries.clone()))
        .collect()
}

use TryOutcome as T;

/// The default build's replies with the root accepted at try 3 (J fails it twice).
fn root_at_try_3() -> (Vec<String>, Vec<String>) {
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    let root = json!({ "source": ENTRY_RS }).to_string();
    models.extend([root.clone(), root]);
    models.push(extracted(24, 0.5));
    let judge = vec![
        PASS.to_owned(),
        PASS.to_owned(),
        fail(&["CRITIQUE-SENTINEL one"]),
        fail(&["CRITIQUE-SENTINEL two"]),
        PASS.to_owned(),
        PASS.to_owned(),
    ];
    (models, judge)
}

/// A4: a saved build reports one record per function with each try's outcome, every wall time
/// it reached and `continue`.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_build_reports_its_records_times_and_verdict() {
    let rig = Rig::new(cfg(1));
    let (models, judge) = root_at_try_3();
    let judge: Vec<&str> = judge.iter().map(String::as_str).collect();
    rig.script(&models, &judge);
    let out = ok(rig.build().await);
    let s = &out.summary;
    assert_eq!(
        names(s),
        [
            (1, "multiply", Accepted, vec![T::Accepted]),
            (1, "add", Accepted, vec![T::Accepted]),
            (1, "total", Accepted, vec![T::Judge, T::Judge, T::Accepted]),
        ]
    );
    assert_eq!(
        s.verdict,
        StopVerdict::Continue {
            nothing_to_judge: false
        }
    );
    assert_eq!(s.attempts.len(), 1);
    let a = &s.attempts[0];
    assert_eq!((a.attempt, a.planned), (1, Some(3)));
    let p = a.phases;
    assert!(p.isolation.is_some() && p.decomposition.is_some());
    assert!(p.parameters.is_some() && p.planning.is_some());
    let root = a.root.unwrap();
    assert_eq!(root.result, RootResult::Passed);
    assert_eq!(root.last_stage, Some(RootStage::Extraction { round: 0 }));
    assert!(s.save.is_some());
    // Wall times nest: every part within its attempt, the attempt within the build.
    assert!(a.wall <= s.total);
    let parts: Duration = s.functions.iter().map(|f| f.wall).sum();
    assert!(parts + root.wall <= a.wall, "{s:?}");
    // The record count equals the started functions (bounds).
    assert_eq!(s.functions.len(), 3);
    let shown = s.to_string();
    assert!(
        shown.contains("attempt 1 total accepted after 3 tries [judge, judge, accepted]"),
        "{shown}"
    );
    assert!(shown.contains("stop rule: continue"), "{shown}");
}

/// A4: a cap that ends a function mid-loop leaves it `interrupted` with the try it entered.
#[tokio::test(flavor = "multi_thread")]
async fn a_cap_mid_loop_gives_an_interrupted_record() {
    let mut c = cfg(1);
    c.caps.max_judge_calls = 1;
    let rig = Rig::new(c);
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 5]);
    let e = err(rig.build().await);
    assert!(matches!(e.error, BuildError::Cap(_)), "{e:?}");
    assert_eq!(
        names(&e.summary),
        [
            (1, "multiply", Accepted, vec![T::Accepted]),
            (1, "add", Interrupted, vec![T::Interrupted]),
        ]
    );
    // One counted function, accepted at try 1: continue.
    assert!(!e.summary.verdict.is_stop());
    assert_eq!(e.summary.attempts[0].root, None);
    assert_eq!(e.summary.save, None);
}

/// A4: the wall-time cap drops the pipeline future; the records survive, the function in
/// progress `interrupted` with the try it entered.
#[tokio::test(flavor = "multi_thread")]
async fn the_wall_time_cap_keeps_the_records() {
    let mut c = cfg(1);
    c.caps.max_wall_time = Duration::from_secs(3);
    let mut rig = Rig::new(c);
    rig.env.build_fn = sleepy_build;
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 8]);
    let e = err(rig.build().await);
    assert!(matches!(e.error, BuildError::Cap(_)), "{e:?}");
    assert_eq!(
        names(&e.summary),
        [(1, "multiply", Interrupted, vec![T::Interrupted])]
    );
    let a = &e.summary.attempts[0];
    assert_eq!(a.planned, Some(3));
    assert!(a.phases.planning.is_some());
    assert!(e.summary.functions[0].wall >= Duration::from_secs(1));
    assert!(e.summary.total >= Duration::from_secs(3));
}

/// A4: a Phase 1–4 error carries times for the phases reached only, and no records.
#[tokio::test(flavor = "multi_thread")]
async fn a_phase_error_carries_the_phases_reached() {
    let rig = Rig::new(cfg(1));
    // Phase 1's reply only: Phase 2 finds no scripted reply.
    let replies = analysis_replies(&analysis());
    rig.script(&replies[..1], &[]);
    let e = err(rig.build().await);
    assert!(matches!(e.error, BuildError::Phase(_)), "{e:?}");
    let s = &e.summary;
    assert!(s.functions.is_empty());
    let p = s.attempts[0].phases;
    assert!(p.isolation.is_some() && p.decomposition.is_some());
    assert_eq!((p.parameters, p.planning), (None, None));
    assert_eq!(s.attempts[0].planned, None);
    assert_eq!(
        s.verdict,
        StopVerdict::Continue {
            nothing_to_judge: true
        }
    );
}

/// A4: two attempts give per-attempt records (the share arm off, so the exhausted function
/// is retried).
#[tokio::test(flavor = "multi_thread")]
async fn two_attempts_give_per_attempt_records() {
    let mut c = cfg(1);
    c.max_function_iterations = 1;
    c.build_attempts = 2;
    c.stop_rule.failing_share_percent = 100;
    let rig = Rig::new(c);
    let mut models = analysis_replies(&analysis());
    models.push(gated());
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 5]);
    let out = ok(rig.build().await);
    assert_eq!(
        names(&out.summary),
        [
            (1, "multiply", Failed, vec![T::Narration]),
            (2, "multiply", Accepted, vec![T::Accepted]),
            (2, "add", Accepted, vec![T::Accepted]),
            (2, "total", Accepted, vec![T::Accepted]),
        ]
    );
    let attempts: Vec<u8> = out.summary.attempts.iter().map(|a| a.attempt).collect();
    assert_eq!(attempts, [1, 2]);
    assert_eq!(out.summary.attempts[0].root, None);
    assert!(out.summary.attempts[1].root.is_some());
}

/// A4: a refusal before the store lock carries the empty summary.
#[tokio::test(flavor = "multi_thread")]
async fn a_pre_lock_refusal_carries_the_empty_summary() {
    let mut c = cfg(1);
    c.build_attempts = 0;
    let rig = Rig::new(c);
    let e = err(rig.build().await);
    assert!(matches!(e.error, BuildError::Config(_)), "{e:?}");
    let s = &e.summary;
    assert!(s.functions.is_empty() && s.attempts.is_empty() && s.save.is_none());
    assert_eq!(
        s.verdict,
        StopVerdict::Continue {
            nothing_to_judge: true
        }
    );
    // A locked store, after the config checks.
    let rig = Rig::new(cfg(1));
    let guard = lock_store(&rig.store(), &rig.key()).unwrap();
    let e = err(rig.build().await);
    assert!(matches!(e.error, BuildError::Locked { .. }), "{e:?}");
    assert!(e.summary.functions.is_empty() && e.summary.attempts.is_empty());
    drop(guard);
}

/// A source the gate refuses; with no narration either, its first problem is the narration
/// check's (listed first, D39 c).
fn gated() -> String {
    json!({"source": "use std::collections::HashMap;\n// GATED-SENTINEL\n",
           "test_inputs": {"quantity to multiply": 1, "fraction to multiply by": 1}})
    .to_string()
}

/// A6: with N = 1 the first function accepted at try 2 is failing (1 of 3 planned, over 30%):
/// the build ends before any call for the second function, saves nothing and names the stop
/// rule, with its summary.
#[tokio::test(flavor = "multi_thread")]
async fn the_early_stop_ends_the_build_before_the_next_function() {
    let mut c = cfg(1);
    c.stop_rule.failing_tries = 1;
    let rig = Rig::new(c);
    let mut models = analysis_replies(&analysis());
    let multiply = attempt_replies(&analysis(), ENTRY_RS)[4].clone();
    models.extend([multiply.clone(), multiply]);
    // Replies for the rest of the build, never asked for.
    models.extend(attempt_replies(&analysis(), ENTRY_RS)[5..].iter().cloned());
    models.push(extracted(24, 0.5));
    rig.script(&models, &[&fail(&["once more"]), PASS, PASS, PASS, PASS]);
    let (r, out) = traced(rig.build()).await;
    let e = err(r);
    // Phases 1–4 and two multiply candidates; J judged both; nothing for `add`.
    assert_eq!(rig.requests(), (6, 2, 0));
    let BuildError::StopRule(stop) = &e.error else {
        panic!("expected the stop rule, got {e:?}");
    };
    assert_eq!(
        (stop.attempt, stop.failing, stop.planned),
        (1, 1, 3),
        "{stop:?}"
    );
    assert!(
        e.to_string().contains("stop rule ended the build early"),
        "{e}"
    );
    assert_eq!(
        names(&e.summary),
        [(1, "multiply", Accepted, vec![T::Judge, T::Accepted])]
    );
    assert!(matches!(
        &e.summary.verdict,
        StopVerdict::Stop { reasons } if reasons.contains(&StopReason::FailingShare {
            attempt: 1, failing: 1, planned: 3
        })
    ));
    assert_eq!(e.attempts, 1);
    assert!(!rig.store().join(MANIFEST_FILE).exists());
    assert!(rig.wasm_files().is_empty(), "{:?}", rig.wasm_files());
    // The early stop's event.
    let text = out.text();
    let event = text.lines().find(|l| l.contains("early stop"));
    let event = event.unwrap_or_else(|| panic!("no early-stop event: {text}"));
    assert!(
        event.contains("failing=1") && event.contains("planned=3"),
        "{event}"
    );
}

/// A6: with `build_attempts = 2` an exhausted function that trips the share starts no second
/// attempt.
#[tokio::test(flavor = "multi_thread")]
async fn an_exhausted_function_that_trips_the_share_is_not_retried() {
    let mut c = cfg(1);
    c.max_function_iterations = 1;
    c.build_attempts = 2;
    let rig = Rig::new(c);
    let mut models = analysis_replies(&analysis());
    models.push(gated());
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 5]);
    let e = err(rig.build().await);
    assert!(matches!(e.error, BuildError::StopRule(_)), "{e:?}");
    assert_eq!((e.attempts, rig.requests()), (1, (5, 0, 0)));
    assert_eq!(
        names(&e.summary),
        [(1, "multiply", Failed, vec![T::Narration])]
    );
}

/// The seed analysis with a fourth function, `add_again` (a reuse of `add`), that the root
/// calls: four planned functions.
fn four_functions() -> Analysis {
    let mut a = analysis();
    let mut again = (a.plan.functions.iter())
        .find(|f| f.id == "add")
        .unwrap()
        .clone();
    again.id = "add_again".into();
    again.description = ADD_AGAIN.into();
    a.plan.functions.push(again);
    let root = (a.plan.functions.iter_mut())
        .find(|f| f.id == "total")
        .unwrap();
    root.calls.push("add_again".into());
    a.plan.order = vec![
        "multiply".into(),
        "add".into(),
        "add_again".into(),
        "total".into(),
    ];
    a
}

/// A6: 1 failing function of 4 planned (25%) runs on to the end.
#[tokio::test(flavor = "multi_thread")]
async fn a_share_at_or_under_the_limit_runs_on() {
    let mut c = cfg(1);
    c.stop_rule.failing_tries = 1;
    let rig = Rig::new(c);
    let a = four_functions();
    let base = attempt_replies(&a, ENTRY_RS);
    let mut models = base[..5].to_vec();
    // `add` accepted at try 2 (failing after 1 try), then `add_again` reuses it.
    models.extend([base[5].clone(), base[5].clone()]);
    let reuse = json!({"reuse": ADD_DESC, "test_inputs": {FIRST: 3, SECOND: 4}});
    models.push(reuse.to_string());
    models.push(base[6].clone());
    models.push(extracted(24, 0.5));
    let fails = fail(&["again"]);
    rig.script(&models, &[PASS, &fails, PASS, PASS, PASS, PASS]);
    let out = ok(rig.build().await);
    assert_eq!(
        names(&out.summary),
        [
            (1, "multiply", Accepted, vec![T::Accepted]),
            (1, "add", Accepted, vec![T::Judge, T::Accepted]),
            (1, "add_again", Accepted, vec![T::Accepted]),
            (1, "total", Accepted, vec![T::Accepted]),
        ]
    );
    assert_eq!(out.summary.attempts[0].planned, Some(4));
    assert_eq!(
        out.summary.verdict,
        StopVerdict::Continue {
            nothing_to_judge: false
        }
    );
}

/// A3: the span tree of one fake build has the build, attempt, Phase 1–4, Phase 5 function,
/// root validation (Stage 1, Stage 2 rounds) and save spans with their fields, the per-try
/// events carry `try` and `outcome`, and every model call has its `complete` span.
#[tokio::test(flavor = "multi_thread")]
async fn a_build_has_its_spans_and_try_events() {
    let rig = Rig::new(cfg(2));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.extend([extracted(24, 0.5), extracted(24, 0.5)]);
    rig.script(&models, &[PASS; 6]);
    let (r, out) = traced(rig.build()).await;
    ok(r);
    let text = out.text();
    for name in [
        "build",
        "isolate",
        "decompose",
        "recognize_parameters",
        "plan",
        "validate_root",
        "stage1",
        "save",
    ] {
        let lines = out.closed(name);
        assert_eq!(lines.len(), 1, "{name}: {text}");
        assert!(lines[0].contains("time.busy="), "{name}: {}", lines[0]);
    }
    assert_eq!(out.closed("attempt").len(), 1, "{text}");
    assert!(
        out.closed("attempt")[0].contains("attempt{attempt=1}"),
        "{text}"
    );
    for function in ["multiply", "add", "total"] {
        let span = format!("implement{{attempt=1 function={function}}}");
        assert!(
            out.closed("implement").iter().any(|l| l.contains(&span)),
            "{span}: {text}"
        );
    }
    for round in 0..2 {
        let span = format!("stage2{{round={round}}}");
        assert!(
            out.closed("stage2").iter().any(|l| l.contains(&span)),
            "{span}: {text}"
        );
    }
    // Phase 1–4 spans sit inside the attempt, inside the build.
    assert!(
        (out.closed("isolate")[0]).contains("build:attempt{attempt=1}:isolate"),
        "{text}"
    );
    let tries: Vec<&str> = text.lines().filter(|l| l.contains("try ended")).collect();
    assert_eq!(tries.len(), 3, "{text}");
    for t in &tries {
        assert!(
            t.contains("try=1") && t.contains("outcome=\"accepted\""),
            "{t}"
        );
    }
    // 9 B and T calls, 4 J calls: one `complete` span each.
    assert_eq!(out.closed("complete").len(), 13, "{text}");
}

/// A reply with a thinking block holding `thinking` and the text `text`.
fn thinking_reply(text: &str, thinking: &str) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": [{"type": "thinking", "thinking": thinking, "signature": "sig"},
                    {"type": "text", "text": text}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 100, "output_tokens": 50},
    })
    .to_string()
}

/// A9: over a whole paid fake build at `trace`, no query, transcript, golden, template, reply
/// text, thinking, source, critique, description or prompt text reaches the trace output or
/// the summary's text.
#[tokio::test(flavor = "multi_thread")]
async fn no_model_or_input_text_reaches_the_trace_or_the_summary() {
    let mut rig = Rig::new(cfg(1));
    let ledger = private_tempdir();
    let paid = Arc::new(paid_client(&rig.models, &ledger, 50_000_000));
    rig.env.models = paid;
    let (models, judge) = root_at_try_3();
    for m in &models {
        rig.models.push_raw(thinking_reply(m, "THINKING-SENTINEL"));
    }
    let judge: Vec<&str> = judge.iter().map(String::as_str).collect();
    script(&rig.judge, &judge);
    let (r, out) = traced(rig.build()).await;
    let built = ok(r);
    let text = out.text();
    assert!(text.contains("complete{"), "{text}");
    let summary = built.summary.to_string();
    let prompt = prompts::system(prompts::IMPLEMENT);
    let mut sentinels = vec![
        "QUERY-SENTINEL",
        "GOLDEN-SENTINEL",
        "TEMPLATE-SENTINEL",
        "THINKING-SENTINEL",
        "CRITIQUE-SENTINEL",
        "narrate(",
        ROOT_DESC,
        ADD_DESC,
        &prompt[..40],
    ];
    let transcript_head = &TRANSCRIPT[..20.min(TRANSCRIPT.len())];
    sentinels.push(transcript_head);
    for s in sentinels {
        assert!(!text.contains(s), "{s:?} in the trace output");
        assert!(!summary.contains(s), "{s:?} in the summary");
    }
}

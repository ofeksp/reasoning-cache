//! 09a A2 (D68): a secret in built text fails only what holds it. A Stage 2 tuple that may hold
//! a secret is dropped and counted; a secret in B-written text fails that attempt (the next one
//! starts while attempts remain), found before the save; the save's whole-manifest scan stays
//! the backstop. No secret text reaches an error, a log line or the outcome.

use super::summary::traced;
use super::*;
use crate::artifacts::{Contract, Kind, Shape};

/// A key-shaped marker (`has_secret_marker`), built at run time so no source line holds it.
fn marker() -> String {
    ["sk", "ant", "api03", "SYNTHETIC"].join("-")
}

/// No text that may hold a secret: `text` never holds the marker, in any case.
#[track_caller]
fn clean(text: &str) {
    assert!(!text.to_ascii_lowercase().contains("sk-ant-"), "{text}");
}

/// The seed analysis with a third, text parameter (who picks), which the root takes but
/// ignores, so T's Stage 2 values can carry a text without changing the run.
const PICKER: &str = "name of the person picking";

fn analysis_with_picker() -> Analysis {
    let mut a = analysis();
    a.parameters.template =
        "TEMPLATE-SENTINEL {{3}} picks {{1}} apples, then {{2}} times as many.".into();
    a.parameters.parameters.push(Parameter {
        description: PICKER.into(),
        value: json!("Maya"),
        format_example: "Ann".into(),
        valid_range: String::new(),
    });
    a.contracts.parameters.push(Contract {
        kind: Kind::Text,
        shape: Shape::Scalar,
        min: None,
        max: None,
    });
    a.plan.functions[0].inputs.push(PICKER.into());
    a
}

/// `attempt_replies` with Phase 5's `multiply` source replaced by `source`.
fn with_multiply(a: &Analysis, source: &str) -> Vec<String> {
    let mut replies = attempt_replies(a, ENTRY_RS);
    replies[4] = json!({"source": source,
        "test_inputs": {"quantity to multiply": 24, "fraction to multiply by": 0.5}})
    .to_string();
    replies
}

/// `multiply`'s source with a comment holding the marker.
fn secret_multiply() -> String {
    format!("// build note: {}\n{MULTIPLY_RS}", marker())
}

/// A2 (first bullet): T's Stage 2 tuple holding a marker is dropped before the save; the rest of
/// the cache (the seed tuple, the other tuple) is saved, the outcome counts one drop, and the
/// warning names neither the value nor the marker.
#[tokio::test(flavor = "multi_thread")]
async fn a_stage2_tuple_holding_a_secret_is_dropped_and_counted() {
    let rig = Rig::new(cfg(2));
    let a = analysis_with_picker();
    let mut models = attempt_replies(&a, ENTRY_RS);
    models.push(json!({"values": [24, 0.5, marker()]}).to_string());
    models.push(json!({"values": [24, 0.5, "Ann"]}).to_string());
    rig.script(&models, &[PASS; 6]);
    let (out, logs) = Box::pin(traced(rig.build())).await;
    let out = ok(out);
    assert_eq!(out.secret_tuples_dropped, 1);
    let record = rig.load();
    let record = record.entry_points.registry().get_exact(QUERY).unwrap();
    assert_eq!(
        record.tested,
        vec![
            vec![json!(24), json!(0.5), json!("Maya")],
            vec![json!(24), json!(0.5), json!("Ann")],
        ]
    );
    let manifest = fs::read(rig.store().join(MANIFEST_FILE)).unwrap();
    clean(&String::from_utf8_lossy(&manifest));
    let logs = logs.text();
    assert!(
        logs.contains("WARN") && logs.contains("dropped 1 Stage 2 tested tuple"),
        "{logs}"
    );
    clean(&logs);
    clean(&out.to_string());
    clean(&format!("{:?}", out.summary));
}

/// A2 (second bullet): a function source holding a marker fails that attempt; with one attempt
/// the build fails before the save (no manifest, components swept, no root validation), with
/// an error that names the function and not the text.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_in_a_source_fails_the_build_when_no_attempt_remains() {
    let rig = Rig::new(cfg(1));
    rig.script(&with_multiply(&analysis(), &secret_multiply()), &[PASS; 3]);
    let (e, logs) = Box::pin(traced(rig.build())).await;
    let e = err(e);
    match &e.error {
        BuildError::Secret { artifact, attempts } => {
            assert_eq!(*attempts, 1);
            assert!(
                artifact.contains("source") && artifact.contains("multiply"),
                "{artifact}"
            );
        }
        other => panic!("{other:?}"),
    }
    // Phases 1–4 and three sources; J for the three functions; no T call, no Stage 1 J call.
    assert_eq!(rig.requests(), (7, 3, 0));
    assert!(!rig.store().join(MANIFEST_FILE).exists());
    assert!(rig.wasm_files().is_empty(), "{:?}", rig.wasm_files());
    clean(&e.to_string());
    clean(&format!("{e:?}"));
    clean(&logs.text());
}

/// A2 (second bullet): the attempt with the secret source fails, the next attempt (blind, from
/// Phase 1) builds a clean cache, and only its components are kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_in_a_source_fails_only_that_attempt() {
    let mut c = cfg(1);
    c.build_attempts = 2;
    let rig = Rig::new(c);
    let mut models = with_multiply(&analysis(), &secret_multiply());
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 8]);
    let out = ok(rig.build().await);
    assert_eq!(out.attempts, 2);
    assert_eq!(out.secret_tuples_dropped, 0);
    let listed: BTreeSet<OsString> = [MULTIPLY_RS, ADD_RS, ENTRY_RS]
        .iter()
        .map(|s| wasm_name(s))
        .collect();
    assert_eq!(rig.wasm_files(), listed);
    let manifest = fs::read(rig.store().join(MANIFEST_FILE)).unwrap();
    clean(&String::from_utf8_lossy(&manifest));
    assert_eq!(data(&rig.models.requests()[7])["attempt"], json!(1));
}

/// A2 (second bullet): B-written text of Phases 3–4 holding a marker (the template, a
/// parameter's note or seed, a contract-free plan text) fails the attempt right after Phase 4,
/// before any Phase 5 call; the error names the artifact, never the text.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_in_analysis_text_fails_the_attempt_before_phase_5() {
    type Edit = Box<dyn Fn(&mut Analysis)>;
    let m = marker();
    let cases: Vec<(&str, Edit)> = vec![
        (
            "template",
            Box::new(move |a| {
                let t = format!("{} {}", a.parameters.template, m.to_uppercase());
                a.parameters.template = t;
            }),
        ),
        (
            "parameter {{2}} valid_range",
            Box::new(|a| a.parameters.parameters[1].valid_range = format!("not {}", marker())),
        ),
        (
            "parameter {{3}} seed value",
            Box::new(|a| {
                *a = analysis_with_picker();
                a.parameters.parameters[2].value = json!(marker());
            }),
        ),
        (
            "function `add` description",
            Box::new(|a| a.plan.functions[2].description = format!("add {}", marker())),
        ),
    ];
    for (needle, edit) in cases {
        let rig = Rig::new(cfg(1));
        let mut a = analysis();
        edit(&mut a);
        rig.script(&analysis_replies(&a), &[]);
        let e = err(rig.build().await);
        match &e.error {
            BuildError::Secret {
                artifact,
                attempts: 1,
            } => {
                assert!(artifact.contains(needle), "{needle}: {artifact}");
            }
            other => panic!("{needle}: {other:?}"),
        }
        assert_eq!(rig.requests(), (4, 0, 0), "{needle}");
        clean(&e.to_string());
        assert!(!rig.store().join(MANIFEST_FILE).exists());
    }
}

/// A2 (third bullet): the save's whole-manifest scan stays the backstop. With the pre-save scan
/// skipped (a test-only path), a secret source reaches the save, which refuses it and writes
/// nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_reaching_the_save_is_still_refused() {
    let mut rig = Rig::new(cfg(1));
    rig.env.skip_secret_scan = true;
    let mut models = with_multiply(&analysis(), &secret_multiply());
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 5]);
    let e = err(rig.build().await);
    assert!(
        matches!(&e.error, BuildError::Store(s) if matches!(**s, StoreError::SecretDetected)),
        "{e:?}"
    );
    assert!(!rig.store().join(MANIFEST_FILE).exists());
    assert!(rig.wasm_files().is_empty(), "{:?}", rig.wasm_files());
    clean(&e.to_string());
}

/// A2 (fourth bullet; Codex pre-ready 3): in the last attempt, T's Stage 2 value holding a
/// marker breaks a contract; the build fails with the root failure, but neither the violation
/// text nor the extracted values reach the error.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_stage2_value_holding_a_secret_is_withheld_from_the_error() {
    let rig = Rig::new(cfg(1));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(marker(), 0.5));
    rig.script(&models, &[PASS; 4]);
    let e = err(rig.build().await);
    match &e.error {
        BuildError::RootFailed { failure, .. } => {
            assert!(failure.extracted.is_none(), "{failure:?}");
            assert!(e.to_string().contains("withheld"), "{e}");
        }
        other => panic!("{other:?}"),
    }
    clean(&e.to_string());
    clean(&format!("{e:?}"));
}

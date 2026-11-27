//! 09a A2 (D68): a secret in built text fails only what holds it. A Stage 2 tuple that may hold
//! a secret is dropped and counted (since 09c such a tuple is not a witness at all, D68 d); a secret in B-written text fails that attempt (the next one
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
        "QUERY-SENTINEL {{3}} picks {{1}} apples in the morning and {{2}} times as many in the \
         afternoon. How many apples does she pick?"
            .into();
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

/// A2 (first bullet), with 09c's Stage 2 witness rule (D68 d): T's Stage 2 tuples (one
/// holding a marker, one naming another picker) pass their rounds, since the root ignores the
/// picker, but neither renders the seed query back, so neither is kept as a tested tuple. The
/// marker never reaches the saved manifest, a log line or the outcome, and nothing is left for
/// D68 b's drop to count.
#[tokio::test(flavor = "multi_thread")]
async fn a_stage2_tuple_holding_a_secret_never_reaches_the_save() {
    let rig = Rig::new(cfg(2));
    let a = analysis_with_picker();
    let mut models = attempt_replies(&a, ENTRY_RS);
    models.push(json!({"values": [24, 0.5, marker()]}).to_string());
    models.push(json!({"values": [24, 0.5, "Ann"]}).to_string());
    rig.script(&models, &[PASS; 6]);
    let (out, logs) = Box::pin(traced(rig.build())).await;
    let out = ok(out);
    assert_eq!(out.secret_tuples_dropped, 0);
    assert_eq!(rig.requests().0, models.len());
    let record = rig.load();
    let record = record.entry_points.registry().get_exact(QUERY).unwrap();
    assert_eq!(
        record.tested,
        vec![vec![json!(24), json!(0.5), json!("Maya")]]
    );
    let manifest = fs::read(rig.store().join(MANIFEST_FILE)).unwrap();
    clean(&String::from_utf8_lossy(&manifest));
    let logs = logs.text();
    clean(&logs);
    clean(&out.to_string());
    clean(&format!("{:?}", out.summary));
}

/// 09c C1 (round-1 triage; lead Codex #3, security M1): T extracts a text value the seed query
/// never says (`Ann` for the seed's `Maya`), and the root, which ignores it, passes the round.
/// The tuple is a passed round but never a witness: the saved entry's tested tuples are the
/// seed's alone, so serve's fast accept (which needs a tested tuple holding the question's
/// text values, `arc-serve`'s half of this test) can never take the `Ann` question on the
/// strength of this build.
#[tokio::test(flavor = "multi_thread")]
async fn stage2_operator_cannot_witness_a_different_question() {
    // A tuple that renders the seed query back is still a witness (r4 Codex 3): the picker
    // slot opens the template, so T's `" QUERY-SENTINEL Maya"` (a leading space, trimmed with
    // the rendering) gives back the query and is kept after the seed's tuple.
    let rig = Rig::new(cfg(1));
    let mut a = analysis_with_picker();
    a.parameters.template = a
        .parameters
        .template
        .replace("QUERY-SENTINEL {{3}}", "{{3}}");
    a.parameters.parameters[2].value = json!("QUERY-SENTINEL Maya");
    let mut models = attempt_replies(&a, ENTRY_RS);
    models.push(json!({"values": [24, 0.5, " QUERY-SENTINEL Maya"]}).to_string());
    rig.script(&models, &[PASS; 6]);
    ok(rig.build().await);
    let record = rig.load();
    let record = record.entry_points.registry().get_exact(QUERY).unwrap();
    assert_eq!(
        record.tested,
        vec![
            vec![json!(24), json!(0.5), json!("QUERY-SENTINEL Maya")],
            vec![json!(24), json!(0.5), json!(" QUERY-SENTINEL Maya")],
        ]
    );
    stage2_wrong_text_is_not_a_witness().await;
}

/// The negative half of [`stage2_operator_cannot_witness_a_different_question`].
async fn stage2_wrong_text_is_not_a_witness() {
    let rig = Rig::new(cfg(2));
    let a = analysis_with_picker();
    let mut models = attempt_replies(&a, ENTRY_RS);
    models.push(json!({"values": [24, 0.5, "Ann"]}).to_string());
    // The same values as the seed: a duplicate, not a second witness.
    models.push(json!({"values": [24, 0.5, "Maya"]}).to_string());
    rig.script(&models, &[PASS; 6]);
    ok(rig.build().await);
    assert_eq!(rig.requests().0, models.len());
    let record = rig.load();
    let record = record.entry_points.registry().get_exact(QUERY).unwrap();
    assert_eq!(
        record.tested,
        vec![vec![json!(24), json!(0.5), json!("Maya")]]
    );
    // The serve-relevant shape `arc-serve`'s half (`witness_entry` there) rebuilds field for
    // field (09c r2 G4): the template, the text value at slot 3 after the two numbers, and the
    // answer contract and output.
    assert_eq!(record.template, WITNESS_TEMPLATE);
    let non_negative = |kind| Contract {
        kind,
        shape: Shape::Scalar,
        min: Some(0.into()),
        max: None,
    };
    let text = Contract {
        kind: Kind::Text,
        shape: Shape::Scalar,
        min: None,
        max: None,
    };
    assert_eq!(
        record.contracts.parameters,
        vec![
            non_negative(Kind::Integer),
            non_negative(Kind::Number),
            text
        ]
    );
    assert_eq!(record.contracts.answer, non_negative(Kind::Number));
    assert!(record.contracts.conditions.is_empty() && !record.contracts.other_conditions);
    assert_eq!(record.answer_output.as_deref(), Some("total apples picked"));
}

/// The template of [`analysis_with_picker`], as `arc-serve`'s half of
/// [`stage2_operator_cannot_witness_a_different_question`] states it.
const WITNESS_TEMPLATE: &str = "QUERY-SENTINEL {{3}} picks {{1}} apples in the morning and {{2}} \
                                times as many in the afternoon. How many apples does she pick?";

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
    // Phases 1–4 and `multiply`'s source, J for it: the scan right after it fails the attempt
    // (R2); no other function, no T call, no Stage 1 J call.
    assert_eq!(rig.requests(), (5, 1, 0));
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
    // The first attempt ends right after `multiply` (R2): Phases 1–4 and its source.
    let mut models = with_multiply(&analysis(), &secret_multiply());
    models.truncate(5);
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 6]);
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
    assert_eq!(data(&rig.models.requests()[5])["attempt"], json!(1));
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
        let c = cfg(1);
        let tries = usize::try_from(c.max_format_retries).unwrap() + 1;
        let rig = Rig::new(c);
        let mut a = analysis();
        edit(&mut a);
        // 09c (D68 d): a template or seed value holding text the query lacks no longer gives
        // the query back, so Phase 3 refuses it before the secret scan; its refusal still
        // never shows the marker.
        if matches!(needle, "template" | "parameter {{3}} seed value") {
            let replies = analysis_replies(&a);
            let mut models = replies[..2].to_vec();
            models.extend(std::iter::repeat_n(replies[2].clone(), tries));
            rig.script(&models, &[]);
            let e = err(rig.build().await);
            let BuildError::Phase(p) = &e.error else {
                panic!("{needle}: {e:?}")
            };
            assert!(
                matches!(&**p, PhaseError::Invalid { problems, .. }
                    if problems.iter().any(|p| p.contains("does not give back the query"))),
                "{needle}: {p:?}"
            );
            // Codex r2 1: nor do its structured problems, which the re-asks carry.
            clean(&format!("{p:?}"));
            clean(&e.to_string());
            continue;
        }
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

// ---- fix round 1 (09a r2) ----

/// A key no marker matches, built at run time (no source line holds it): the API key a test
/// client is given ([`LlmClient::fake_with_test_key`]), so only that client's scan finds it.
fn test_key(which: &str) -> String {
    ["key", which, "SYNTHETIC", "4242"].concat()
}

/// A fake client over `fake` whose scan also finds `key` (as a live client finds its own).
fn keyed(fake: &Arc<FakeTransport>, key: &str) -> Arc<LlmClient> {
    let roles = RoleConfigs::defaults();
    Arc::new(LlmClient::fake_with_test_key(roles, Arc::clone(fake), key))
}

/// `text` holds neither the marker nor `key`.
#[track_caller]
fn clean_of(text: &str, key: &str) {
    clean(text);
    assert!(!text.contains(key), "{text}");
}

/// T4: every B-written analysis field the manifest carries that the first table test leaves
/// out (`format_example`, a parameter's description, a function's inputs and outputs) fails
/// the attempt after Phase 4, named by slot or Phase 4 id, before any Phase 5 call.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_in_any_other_analysis_field_is_named_before_phase_5() {
    type Edit = Box<dyn Fn(&mut Analysis)>;
    let cases: Vec<(&str, Edit)> = vec![
        (
            "parameter {{1}} format_example",
            Box::new(|a| a.parameters.parameters[0].format_example = format!("3 {}", marker())),
        ),
        (
            "parameter {{1}} description",
            Box::new(|a| {
                // The description is also an input name of the plan and the decomposition.
                let old = a.parameters.parameters[0].description.clone();
                let new = format!("apples {}", marker());
                a.parameters.parameters[0].description.clone_from(&new);
                let plan = a.plan.functions.iter_mut().map(|f| &mut f.inputs);
                let ops = a.decomposition.operations.iter_mut().map(|o| &mut o.inputs);
                for i in plan.chain(ops).flatten().filter(|i| **i == old) {
                    i.clone_from(&new);
                }
            }),
        ),
        (
            "function `multiply` inputs",
            Box::new(|a| a.plan.functions[1].inputs[0] = format!("quantity {}", marker())),
        ),
        (
            "function `multiply` outputs",
            Box::new(|a| a.plan.functions[1].outputs[0] = format!("the product {}", marker())),
        ),
    ];
    for (needle, edit) in cases {
        let rig = Rig::new(cfg(1));
        let mut a = analysis();
        edit(&mut a);
        rig.script(&analysis_replies(&a), &[]);
        let e = err(rig.build().await);
        let BuildError::Secret {
            artifact,
            attempts: 1,
        } = &e.error
        else {
            panic!("{needle}: {e:?}")
        };
        assert!(artifact.contains(needle), "{needle}: {artifact}");
        assert_eq!(rig.requests(), (4, 0, 0), "{needle}");
        clean(&e.to_string());
        clean(&format!("{e:?}"));
    }
}

/// T4: a secret in the analysis on an attempt that is not the last fails only that attempt:
/// the next one (blind, from Phase 1) saves a clean cache.
#[tokio::test(flavor = "multi_thread")]
async fn a_secret_in_analysis_text_fails_only_that_attempt() {
    let mut c = cfg(1);
    c.build_attempts = 2;
    let rig = Rig::new(c);
    let mut a = analysis();
    a.parameters.parameters[0].format_example = format!("3 {}", marker());
    let mut models = analysis_replies(&a);
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 4]);
    let out = ok(rig.build().await);
    assert_eq!(out.attempts, 2);
    assert_eq!(data(&rig.models.requests()[4])["attempt"], json!(1));
    let manifest = fs::read(rig.store().join(MANIFEST_FILE)).unwrap();
    clean(&String::from_utf8_lossy(&manifest));
}

/// T2: a build that drops no tuple says nothing about dropping, in its outcome or its log.
#[tokio::test(flavor = "multi_thread")]
async fn a_clean_build_reports_and_logs_no_drop() {
    let rig = Rig::new(cfg(1));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 4]);
    let (out, logs) = Box::pin(traced(rig.build())).await;
    let out = ok(out);
    assert_eq!(out.secret_tuples_dropped, 0);
    assert!(!out.to_string().contains("dropped"), "{out}");
    let logs = logs.text();
    assert!(!logs.contains("dropped"), "{logs}");
}

/// T1: in the last attempt, J's critique quoting a marker fails Stage 2 (Stage 1 passed; T's
/// values differ from the seed's, so J judges a fresh run); the build fails with the root
/// failure, and the critique is withheld from its `Display` and `Debug`.
#[tokio::test(flavor = "multi_thread")]
async fn a_judge_critique_holding_a_secret_is_withheld_from_the_error() {
    let rig = Rig::new(cfg(1));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(30, 0.5));
    let critique = fail(&[format!("the answer leaks {}", marker()).as_str()]);
    rig.script(&models, &[PASS, PASS, PASS, PASS, critique.as_str()]);
    let e = err(rig.build().await);
    let BuildError::RootFailed { failure, .. } = &e.error else {
        panic!("{e:?}")
    };
    assert_eq!(failure.stage, RootStage::Extraction { round: 0 }, "{e:?}");
    let RootFailReason::JudgeFailed { critiques, .. } = &failure.reason else {
        panic!("{e:?}")
    };
    assert_eq!(critiques, &[WITHHELD.to_owned()]);
    assert!(e.to_string().contains("withheld"), "{e}");
    clean(&e.to_string());
    clean(&format!("{e:?}"));
}

/// The error a failed root becomes, once [`withhold_secrets`] ran on it with `env`'s clients.
fn withheld(env: &BuildEnv, reason: RootFailReason) -> BuildError {
    let mut failure = RootFailure {
        stage: RootStage::Extraction { round: 0 },
        reason,
        extracted: None,
    };
    withhold_secrets(env, &mut failure);
    BuildError::RootFailed {
        failure: Box::new(failure),
        attempts: 1,
    }
}

/// T1: each failure reason's texts (T's problems, the guest's run feedback, J's critiques) are
/// scrubbed one by one: one holding a marker is withheld from the error's `Display` and
/// `Debug`, a clean one next to it stays readable.
#[test]
fn every_root_failure_reason_withholds_a_secret_text() {
    let rig = Rig::new(cfg(1));
    let (secret, benign) = (
        format!("value {}", marker()),
        "value 7 is too big".to_owned(),
    );
    let texts = || vec![secret.clone(), benign.clone()];
    let feedback = |message: String| Feedback {
        stage: crate::implement::Stage::Run,
        message,
    };
    let reasons = [
        RootFailReason::ExtractionInvalid { problems: texts() },
        RootFailReason::RunFailed {
            feedback: texts().into_iter().map(feedback).collect(),
        },
        RootFailReason::OutputsRefused {
            feedback: texts().into_iter().map(feedback).collect(),
        },
        RootFailReason::JudgeFailed {
            member: 0,
            critiques: texts(),
        },
    ];
    for reason in reasons {
        let e = withheld(&rig.env, reason);
        let (shown, debug) = (e.to_string(), format!("{e:?}"));
        assert!(shown.contains("withheld"), "{shown}");
        assert!(shown.contains(&benign), "{shown}");
        clean(&shown);
        clean(&debug);
    }
}

/// Codex 9, then 09a r3 (C1): a diagnostic is withheld when either scan form flags it (the
/// text as it stands, or as the JSON string it is). One quoting the key is withheld; a benign
/// one with a backslash is withheld too, since raw prose with a backslash is not valid JSON,
/// which a live client's scan treats as a possible key (D68 b: an accepted residual, fail
/// safe); a plain one stays readable.
#[test]
fn a_benign_diagnostic_with_a_backslash_is_withheld_fail_safe() {
    use crate::validate::contract::{Violation, ViolationKind};
    let mut rig = Rig::new(cfg(1));
    let key = test_key("models");
    rig.env.models = keyed(&rig.models, &key);
    let violation = |message: String| Violation {
        kind: ViolationKind::Type,
        message,
    };
    let backslash = r#"parameter {{1}}: "a\b" is not an integer"#.to_owned();
    let plain = "parameter {{3}}: 7 is not an integer".to_owned();
    let leaked = format!("parameter {{{{2}}}}: {key} is not an integer");
    let e = withheld(
        &rig.env,
        RootFailReason::ContractBroken {
            violations: vec![
                violation(backslash),
                violation(leaked),
                violation(plain.clone()),
            ],
        },
    );
    let BuildError::RootFailed { failure, .. } = &e else {
        panic!("{e:?}")
    };
    let RootFailReason::ContractBroken { violations } = &failure.reason else {
        panic!("{failure:?}")
    };
    assert_eq!(violations[0].message, WITHHELD);
    assert_eq!(violations[1].message, WITHHELD);
    assert_eq!(violations[2].message, plain);
    clean_of(&e.to_string(), &key);
    clean_of(&format!("{e:?}"), &key);
}

/// Which of a rig's three clients (B and T's, J's, the primitives') knows the test key.
#[derive(Debug, Clone, Copy)]
enum Keyed {
    Models,
    Judge,
    Primitives,
}

/// A rig (two extraction rounds) whose `which` client alone knows `key`.
fn rig_keyed(which: Keyed, key: &str) -> Rig {
    let mut rig = Rig::new(cfg(2));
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

/// T's two Stage 2 replies for [`analysis_with_picker`]: the first picker is `key`.
fn picker_replies(key: &str) -> Vec<String> {
    let mut models = attempt_replies(&analysis_with_picker(), ENTRY_RS);
    models.push(json!({"values": [24, 0.5, key]}).to_string());
    models.push(json!({"values": [24, 0.5, "Ann"]}).to_string());
    models
}

/// Codex 5, with 09c's Stage 2 witness rule (D68 d): a Stage 2 tuple holding a key only one
/// configured client knows (B and T's, J's, or a separate primitives client's) is never kept
/// (it does not render the seed query back), and the saved manifest does not hold it.
#[tokio::test(flavor = "multi_thread")]
async fn a_tuple_holding_any_clients_key_never_reaches_the_save() {
    for which in [Keyed::Models, Keyed::Judge, Keyed::Primitives] {
        let key = test_key("client");
        let rig = rig_keyed(which, &key);
        rig.script(&picker_replies(&key), &[PASS; 6]);
        let out = ok(rig.build().await);
        assert_eq!(out.secret_tuples_dropped, 0, "{which:?}");
        let manifest = fs::read(rig.store().join(MANIFEST_FILE)).unwrap();
        clean_of(&String::from_utf8_lossy(&manifest), &key);
    }
}

/// Codex 5: the save's backstop scans with every configured client too: with the pre-save
/// scan skipped, a manifest holding a key only the primitives client knows is refused and
/// nothing is written.
#[tokio::test(flavor = "multi_thread")]
async fn the_save_refuses_the_primitives_clients_key() {
    let key = test_key("prims");
    let mut rig = rig_keyed(Keyed::Primitives, &key);
    rig.env.skip_secret_scan = true;
    // A Stage 2 tuple no longer reaches the manifest (D68 d), so the key sits in a function
    // source, which the skipped pre-save scan would have caught.
    let source = format!("// build note: {key}\n{MULTIPLY_RS}");
    let mut models = with_multiply(&analysis_with_picker(), &source);
    models.push(json!({"values": [24, 0.5, "Maya"]}).to_string());
    models.push(json!({"values": [24, 0.5, "Maya"]}).to_string());
    rig.script(&models, &[PASS; 6]);
    let e = err(rig.build().await);
    assert!(
        matches!(&e.error, BuildError::Store(s) if matches!(**s, StoreError::SecretDetected)),
        "{e:?}"
    );
    assert!(!rig.store().join(MANIFEST_FILE).exists());
    clean_of(&e.to_string(), &key);
}

/// Codex r2 3 and 09a r3 (C1): a diagnostic that is itself a response body, holding a key
/// only by rebuilding its text blocks (each block one half), is withheld, also when one half
/// writes a character as a JSON `\uXXXX` escape (only the scan of the text as it stands
/// rebuilds it), and so is the key with a literal backslash-`n` inserted (security r2 i1),
/// and a valid JSON text whose decoded string keeps a backslash inside a marker (Codex r3 2). A
/// benign text with a backslash is withheld as well (the accepted residual, D68 b); a plain
/// one stays readable.
#[test]
fn a_diagnostic_holding_a_key_split_across_text_blocks_is_withheld() {
    let mut rig = Rig::new(cfg(1));
    let key = test_key("blocks");
    rig.env.judge = keyed(&rig.judge, &key);
    let (a, b) = key.split_at(key.len() / 2);
    let body = |a: &str, b: &str| {
        format!(
            r#"{{"id":"msg_1","content":[{{"type":"text","text":"{a}"}},{{"type":"mystery","data":{{"text":"w"}}}},{{"type":"text","text":"{b}"}}],"usage":{{}}}}"#
        )
    };
    let mut chars = b.chars();
    let first = chars.next().unwrap();
    let escaped = format!("\\u{:04x}{}", u32::from(first), chars.as_str());
    let (a1, a2) = a.split_at(2);
    let inserted = format!(r"{a1}\n{a2}{b}");
    // Valid JSON whose decoded text keeps a backslash inside a marker (Codex r3 2): only the
    // backslash-free scan finds it.
    let m = marker();
    let in_json = format!(r#"{{"note":"{}\\{}"}}"#, &m[..2], &m[2..]);
    let plain = "the root returned 1/2".to_owned();
    let e = withheld(
        &rig.env,
        RootFailReason::JudgeFailed {
            member: 0,
            critiques: vec![
                body(a, b),
                body(a, &escaped),
                inserted,
                in_json,
                r"the root returned \frac{1}{2}".to_owned(),
                plain.clone(),
            ],
        },
    );
    let BuildError::RootFailed { failure, .. } = &e else {
        panic!("{e:?}")
    };
    let RootFailReason::JudgeFailed { critiques, .. } = &failure.reason else {
        panic!("{failure:?}")
    };
    let w = WITHHELD.to_owned();
    assert_eq!(
        critiques,
        &[w.clone(), w.clone(), w.clone(), w.clone(), w, plain]
    );
    clean_of(&format!("{e:?}"), &key);
    clean(&format!("{e:?}"));
}

/// Codex r2 5: a provenance field holding a key only the separate primitives client knows (the
/// declared source model) is refused before any call, as one either build client knows is.
#[tokio::test(flavor = "multi_thread")]
async fn a_provenance_holding_the_primitives_clients_key_is_refused_before_any_call() {
    let key = test_key("source");
    let mut rig = rig_keyed(Keyed::Primitives, &key);
    rig.env.source_model = Some(key.clone());
    let e = err(rig.build().await);
    assert!(matches!(&e.error, BuildError::InvalidInput { .. }), "{e:?}");
    assert_eq!(rig.requests(), (0, 0, 0));
    clean_of(&e.to_string(), &key);
}

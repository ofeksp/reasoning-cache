//! Candidate-loop tests that build no guest component, beside the `implement::tests` helpers they use. The
//! `function-build` nextest group excludes every `pure_tests` module (`.config/nextest.toml`),
//! so they do not queue behind the guest builds.

use super::*;

#[tokio::test]
async fn budget_refusal_stops_the_loop() {
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&add_reply(), &add_reply()]);
    let dir = private_tempdir();
    let e = env_no_build();
    let b = paid_builder(&fake, &dir);
    let j = judge_with(&b, &Arc::new(FakeTransport::new()), cfg(5, 2));
    let err = b
        .implement(&analysis(), TRANSCRIPT, "add", &e, &j, &mut e.library())
        .await
        .unwrap_err();
    let err = builder_err(err, "add");
    assert!(
        matches!(
            err,
            PhaseError::Llm {
                phase: Phase::Implementation,
                source: LlmError::Budget(BudgetError::WouldExceed { .. }),
            }
        ),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 0);
}

/// The build environment (D40, D41): a missing toolchain or a memory kill ends the loop as a
/// host fault, never feedback for another paid iteration.
#[tokio::test]
async fn build_environment_errors_are_host_faults() {
    fn toolchain(
        _: &str,
        _: &SourceGate,
        _: &Path,
        _: &FunctionBuildConfig,
    ) -> Result<BuiltComponent, HostError> {
        Err(HostError::Toolchain(arc_host::ToolchainError::NoRustupHome))
    }
    fn memory(
        _: &str,
        _: &SourceGate,
        _: &Path,
        _: &FunctionBuildConfig,
    ) -> Result<BuiltComponent, HostError> {
        Err(HostError::BuildMemoryExceeded {
            rss: 2,
            max: 1,
            group_killed: true,
        })
    }
    for build in [toolchain as BuildFn, memory] {
        let mut env = env();
        env.build_fn = build;
        let o = run(
            "add",
            &[&add_reply(), &add_reply()],
            &[PASS, PASS],
            cfg(5, 2),
            &env,
        )
        .await;
        match &o.result {
            Err(ImplementError::Host {
                function,
                source:
                    HostFault::Build(HostError::Toolchain(_) | HostError::BuildMemoryExceeded { .. }),
            }) => assert_eq!(function, "add"),
            other => panic!("expected a build-environment host fault, got {other:?}"),
        }
        assert_eq!((o.b.len(), o.j.len(), o.library.len()), (1, 0, 0));
    }
}

#[tokio::test]
async fn exhausted_display_is_short() {
    let source = format!("{HASHMAP_ADD}{ADD_RS}");
    let bad = helper_reply(&source, &json!(3), &json!(4));
    let (r, _) = implement("add", &[&bad], cfg(1, 0), &env_no_build_after_gate()).await;
    let err = r.unwrap_err();
    let shown = err.to_string();
    assert!(!shown.contains("HashMap"), "{shown}");
    assert!(
        shown.contains("still failing after 1 candidates"),
        "{shown}"
    );
    assert_eq!(exhausted(Err(err), 1).len(), 1);
}

#[tokio::test]
async fn feedback_is_capped() {
    // Thousands of gate problems: the next request's feedback stays under the cap.
    let aliases = "type A = HashMap<u8, u8>;\n".repeat(3000);
    let source = format!("{aliases}{ADD_RS}");
    let bad = helper_reply(&source, &json!(3), &json!(4));
    let mut c = cfg(2, 0);
    c.max_feedback_bytes = 4096;
    let (r, reqs) = implement("add", &[&bad, &bad], c, &env_no_build_after_gate()).await;
    assert_eq!(reqs.len(), 2);
    let sent = data(&reqs[1])["feedback"].clone();
    let len = prompts::escape(&sent.to_string()).len();
    assert!(len <= 4096, "{len}");
    let entries = sent.as_array().unwrap();
    assert!(entries.len() <= MAX_PROBLEMS);
    let last = entries.last().unwrap()["message"].as_str().unwrap();
    assert!(
        last.contains("more problems, dropped to fit the cap"),
        "{last}"
    );
    let fb = exhausted(r, 2);
    assert!(sent_len(&fb) <= 4096);
}

#[tokio::test]
async fn invalid_input_makes_no_b_call() {
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&add_reply()]);
    let b = builder_with(&fake, RoleConfigs::defaults(), cfg(5, 0));
    let judge = judge_with(&b, &fake, cfg(5, 0));
    let e = env_no_build();
    let mut library = e.library();
    let long = "x".repeat(BuilderConfig::default().max_transcript_bytes + 1);
    let r = b
        .implement(&analysis(), &long, "add", &e, &judge, &mut library)
        .await;
    assert!(
        matches!(r, Err(ImplementError::InvalidInput { .. })),
        "{r:?}"
    );
    let r = b
        .implement(&analysis(), TRANSCRIPT, "nope", &e, &judge, &mut library)
        .await;
    assert!(
        matches!(r, Err(ImplementError::InvalidInput { .. })),
        "{r:?}"
    );
    let mut a = analysis();
    a.plan.functions[2].inputs = (0..17).map(|i| format!("value number {i}")).collect();
    let r = b
        .implement(&a, TRANSCRIPT, "add", &e, &judge, &mut library)
        .await;
    match r {
        Err(ImplementError::InvalidInput { function, problems }) => {
            assert_eq!(function, "add");
            assert!(
                problems.iter().any(|p| p.contains("17 inputs")),
                "{problems:?}"
            );
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn iteration_cap_bounds_calls() {
    let bad = helper_reply(&format!("{HASHMAP_ADD}{ADD_RS}"), &json!(3), &json!(4));
    let invalid = r#"{"source": ""}"#;
    // Each iteration: one invalid reply (re-asked), then a gate-rejected candidate.
    let replies = [
        invalid,
        &bad,
        invalid,
        &bad,
        invalid,
        &bad,
        &add_reply(),
        &add_reply(),
    ];
    let (r, reqs) = implement("add", &replies, cfg(3, 1), &env()).await;
    assert_eq!(
        reqs.len(),
        6,
        "max_function_iterations × (1 + max_format_retries)"
    );
    let fb = exhausted(r, 3);
    assert!(stages(&fb).iter().all(|s| *s == Stage::Gate), "{fb:?}");
    for (i, req) in reqs.iter().enumerate() {
        // A fresh request per candidate; the re-ask grows only within one candidate.
        assert_eq!(
            texts(req).len(),
            if i % 2 == 0 { 1 } else { 3 },
            "request {i}"
        );
    }
    assert_eq!(data(&reqs[0])["previous"], Value::Null);
    for i in [2, 4] {
        assert!(
            data(&reqs[i])["previous"]["source"]
                .as_str()
                .unwrap()
                .contains("GATE-TEST")
        );
        assert_eq!(feedback_of(&reqs[i])[0].0, "gate");
    }
}

#[tokio::test]
async fn judge_must_share_budget() {
    let (b_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&b_fake, &[&add_reply()]);
    script(&j_fake, &[PASS]);
    let b = builder_with(&b_fake, RoleConfigs::defaults(), cfg(5, 0));
    let client = Arc::new(LlmClient::fake(
        RoleConfigs::defaults(),
        Arc::clone(&j_fake),
    ));
    let j = Judge::new(client, cfg(5, 0), budget(&cfg(5, 0))).unwrap();
    let e = env_no_build();
    let r = b
        .implement(&analysis(), TRANSCRIPT, "add", &e, &j, &mut e.library())
        .await;
    match r {
        Err(ImplementError::InvalidInput { function, problems }) => {
            assert_eq!(function, "add");
            assert!(problems[0].contains("budget"), "{problems:?}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((b_fake.calls(), j_fake.calls()), (0, 0));
}

#[tokio::test]
async fn narration_and_gate_problems_reported_together() {
    let source = format!("{HASHMAP_ADD}pub fn run() -> Result<(), String> {{ Ok(()) }}\n");
    let reply = helper_reply(&source, &json!(3), &json!(4));
    let (r, reqs) = implement("add", &[&reply], cfg(1, 0), &env_no_build_after_gate()).await;
    assert_eq!(reqs.len(), 1);
    let fb = exhausted(r, 1);
    assert!(stages(&fb).contains(&Stage::Gate), "{fb:?}");
    assert!(stages(&fb).contains(&Stage::Narration), "{fb:?}");
}

#[tokio::test]
async fn narration_error_is_a_host_fault() {
    fn failing(_: &str, _: &BuilderConfig) -> Result<Vec<String>, NarrationError> {
        Err(NarrationError::Internal)
    }
    let mut env = env_no_build_after_gate();
    env.narration_fn = failing;
    let bad = helper_reply(&format!("{HASHMAP_ADD}{ADD_RS}"), &json!(3), &json!(4));
    let (r, reqs) = implement("add", &[&bad, &add_reply()], cfg(5, 2), &env).await;
    assert_eq!(reqs.len(), 1, "no further B call");
    assert!(
        matches!(
            r,
            Err(ImplementError::Host {
                source: HostFault::Narration(NarrationError::Internal),
                ..
            })
        ),
        "{r:?}"
    );
}

#[tokio::test]
async fn narration_problems_survive_many_gate_errors() {
    let source = format!(
        "{}pub fn run() -> Result<(), String> {{ Ok(()) }}\n",
        "type A = HashMap<u8, u8>;\n".repeat(3000)
    );
    let reply = helper_reply(&source, &json!(3), &json!(4));
    let (r, reqs) = implement(
        "add",
        &[&reply, &reply],
        cfg(2, 0),
        &env_no_build_after_gate(),
    )
    .await;
    let next: Vec<String> = feedback_of(&reqs[1]).into_iter().map(|(s, _)| s).collect();
    assert!(next.contains(&"narration".to_owned()), "{next:?}");
    assert!(next.contains(&"gate".to_owned()), "{next:?}");
    assert!(stages(&exhausted(r, 2)).contains(&Stage::Narration));
}

/// X1: Phase 5 measures the transcript as sent: at the cap B is asked, one escaped byte more
/// is refused before any call.
#[tokio::test]
async fn phase_5_measures_the_transcript_as_sent() {
    use crate::test_support::MIXED;
    let env = env_no_build();
    let t = format!("{TRANSCRIPT}{MIXED}");
    let mut c = cfg(1, 0);
    c.max_transcript_bytes = prompts::sent_text_len(&t);
    for (transcript, calls) in [(t.clone(), 1), (format!("{t}x"), 0)] {
        let (b_fake, j_fake) = (
            Arc::new(FakeTransport::new()),
            Arc::new(FakeTransport::new()),
        );
        script(&b_fake, &["not json"]);
        let b = builder_with(&b_fake, RoleConfigs::defaults(), c.clone());
        let j = judge_with(&b, &j_fake, c.clone());
        let mut library = env.library();
        let r = b
            .implement(&analysis(), &transcript, "add", &env, &j, &mut library)
            .await;
        assert_eq!(b_fake.calls(), calls);
        match (calls, r) {
            (1, Err(ImplementError::Builder { .. })) => {}
            (0, Err(ImplementError::InvalidInput { problems, .. })) => {
                assert!(
                    problems.iter().any(|p| p.contains("transcript")),
                    "{problems:?}"
                );
            }
            (_, other) => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn previous_and_feedback_are_the_latest_candidates_only() {
    let first = format!("use std::collections::HashMap;\n// CANDIDATE-ONE\n{ADD_RS}");
    let second = format!("// CANDIDATE-TWO\n\n\n\nuse std::collections::HashMap;\n{ADD_RS}");
    let r1 = helper_reply(&first, &json!(3), &json!(4));
    let r2 = helper_reply(&second, &json!(5), &json!(6));
    let (r, reqs) = implement(
        "add",
        &[&r1, &r2, &r2],
        cfg(3, 0),
        &env_no_build_after_gate(),
    )
    .await;
    let _ = exhausted(r, 3);
    let d = data(&reqs[2]);
    let src = d["previous"]["source"].as_str().unwrap();
    assert!(
        src.contains("CANDIDATE-TWO"),
        "previous must be candidate 2: {src}"
    );
    assert_eq!(d["previous"]["test_inputs"][FIRST], json!(5));
    let expected: Vec<(String, String)> = SourceGate::default()
        .check(&second)
        .unwrap_err()
        .iter()
        .map(|e| ("gate".to_owned(), e.to_string()))
        .collect();
    assert_eq!(
        feedback_of(&reqs[2]),
        expected,
        "only the feedback of candidate 2"
    );
}

#[tokio::test]
async fn previous_source_is_bounded_as_sent() {
    let mut c = cfg(2, 0);
    c.max_reply_bytes = 8192;
    let source = format!(
        "{HASHMAP_ADD}pub fn run() -> Result<(), String> {{ Ok(()) }}\n// {}\n",
        "<".repeat(7000)
    );
    let reply = helper_reply(&source, &json!(3), &json!(4));
    assert!(reply.len() <= 8192);
    let (_, reqs) = implement("add", &[&reply, &reply], c, &env_no_build_after_gate()).await;
    let previous = data(&reqs[1])["previous"].clone();
    let sent = prompts::escape(&previous.to_string()).len();
    assert!(sent <= 8192, "{sent}");
    let shown = previous["source"].as_str().unwrap();
    assert!(shown.starts_with(HASHMAP_ADD), "{shown}");
    assert!(shown.ends_with(CUT_MARK), "{shown}");
    assert_eq!(previous["test_inputs"], json!({FIRST: 3, SECOND: 4}));
}

/// quality/01 m1: the re-ask problems of a Phase 5 reply keep their order: the choice's
/// problem first, then the test inputs' (missing inputs, then extra keys).
#[tokio::test]
async fn reply_problems_keep_their_order() {
    let cases = [
        (
            json!({"source": ADD_RS, "reuse": "x"}),
            vec![
                "give either source or reuse, not both".to_owned(),
                "test_inputs is missing: give the value of each input description".to_owned(),
            ],
        ),
        (
            json!({"source": " ", "test_inputs": {FIRST: 3, "extra": 1}}),
            vec![
                "source is empty".to_owned(),
                format!("test_inputs has no value for the input \"{SECOND}\""),
                "test_inputs has \"extra\", which is not an input".to_owned(),
            ],
        ),
    ];
    for (bad, want) in cases {
        let bad = bad.to_string();
        let (r, _) = implement("add", &[&bad, &bad], cfg(5, 1), &env_no_build()).await;
        match builder_err(r.unwrap_err(), "add") {
            PhaseError::Invalid { problems, .. } => assert_eq!(problems, want),
            other => panic!("expected Invalid, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn test_inputs_keys_must_match_inputs() {
    let missing = json!({"source": ADD_RS, "test_inputs": {FIRST: 3}}).to_string();
    let (r, _) = implement("add", &[&missing, &missing], cfg(5, 1), &env_no_build()).await;
    invalid_after_retries(
        r,
        "add",
        "no value for the input \"second quantity to add\"",
    );
    let extra =
        json!({"source": ADD_RS, "test_inputs": {FIRST: 3, SECOND: 4, "a third": 5}}).to_string();
    let (r, _) = implement("add", &[&extra, &extra], cfg(5, 1), &env_no_build()).await;
    invalid_after_retries(r, "add", "\"a third\", which is not an input");
    // Many extra keys: each is a problem, and the reply is still rejected.
    let many: serde_json::Map<String, Value> = (0..100)
        .map(|i| (format!("key {i}"), json!(i)))
        .chain([(FIRST.to_owned(), json!(3)), (SECOND.to_owned(), json!(4))])
        .collect();
    let many = json!({"source": ADD_RS, "test_inputs": many}).to_string();
    let (r, _) = implement("add", &[&many, &many], cfg(5, 1), &env_no_build()).await;
    invalid_after_retries(r, "add", "which is not an input");
}

#[tokio::test]
async fn truncated_reply_stops_the_loop() {
    // Truncation on a later candidate's call: an error at once, no build of it.
    let bad = helper_reply(&format!("{HASHMAP_ADD}{ADD_RS}"), &json!(3), &json!(4));
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&bad]);
    fake.push_raw(body(&add_reply(), "max_tokens"));
    script(&fake, &[&add_reply()]);
    let e = env_no_build_after_gate();
    let err = run_with(
        &fake,
        &Arc::new(FakeTransport::new()),
        "add",
        cfg(5, 2),
        &e,
        &mut e.library(),
    )
    .await
    .unwrap_err();
    let err = builder_err(err, "add");
    assert!(
        matches!(
            err,
            PhaseError::Truncated {
                phase: Phase::Implementation
            }
        ),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 2);

    // An oversized reply: an error at once, not parsed or built.
    let mut c = cfg(5, 2);
    c.max_reply_bytes = 64;
    let (r, reqs) = implement("add", &[&add_reply(), &add_reply()], c, &env_no_build()).await;
    let err = builder_err(r.unwrap_err(), "add");
    assert!(matches!(err, PhaseError::ReplyTooLarge { .. }), "{err:?}");
    assert_eq!(reqs.len(), 1);
}

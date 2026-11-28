//! The candidate loop's feedback, caps and bounds, the escaped prefix, and loop runs that
//! stop before any build: tests that build no guest component. The one-at-a-time
//! `function-build` nextest group excludes every `pure_tests` module (`.config/nextest.toml`),
//! so they do not queue behind the guest builds.

use super::*;

#[test]
fn classification_is_by_type() {
    let gate = HostError::SourceRejected(vec![SourceError {
        line: 1,
        column: 2,
        construct: "HashMap".into(),
        reason: "no".into(),
    }]);
    let feedback_cases = [
        (gate, Stage::Gate),
        (HostError::GuestBuild("log".into()), Stage::Build),
        (
            HostError::BuildTimeout {
                after: Duration::from_secs(1),
                group_killed: true,
            },
            Stage::Build,
        ),
        (
            HostError::BuildOutputTooLarge {
                what: "component",
                size: 2,
                max: 1,
            },
            Stage::Build,
        ),
        (
            HostError::ForbiddenImport {
                name: "wasi:x".into(),
            },
            Stage::Component,
        ),
        (
            HostError::ComponentTooLarge { size: 2, max: 1 },
            Stage::Component,
        ),
        (
            HostError::FunctionTooLarge { size: 2, max: 1 },
            Stage::Component,
        ),
    ];
    for (e, stage) in feedback_cases {
        let fb = host_feedback(e).unwrap();
        assert_eq!(fb.iter().map(|f| f.stage).collect::<Vec<_>>(), [stage]);
    }
    let faults = [
        HostError::InvalidComponent,
        HostError::BadExports("x".into()),
        HostError::UncountableComponent,
        HostError::MissingArtifact(PathBuf::from("/x")),
        HostError::AmbientCargoConfig(PathBuf::from("/x")),
        HostError::UnsafeWorkDir {
            path: PathBuf::from("/x"),
            problem: "p",
        },
        HostError::Io {
            path: PathBuf::from("/x"),
            source: std::io::Error::other("x"),
        },
        HostError::InvalidConfig {
            field: "f",
            problem: "p",
        },
    ];
    for e in faults {
        assert!(matches!(host_feedback(e), Err(HostFault::Build(_))));
    }
    for e in [
        ExecError::Guest("x".into()),
        ExecError::OutOfFuel,
        ExecError::Timeout,
        ExecError::ResourceLimit("memory"),
        ExecError::Trap("x".into()),
        ExecError::EntryPayload {
            limit: "max_json_bytes",
            size: 2,
            max: 1,
        },
    ] {
        assert_eq!(run_feedback(e).unwrap().stage, Stage::Run);
    }
    for e in [
        ExecError::Instantiate("x".into()),
        ExecError::Host("embedding failed".into()),
        ExecError::WrongEngine,
        ExecError::NotFound("x".into()),
        ExecError::RegistryThreshold,
        ExecError::DescriptionTooLong { len: 2, max: 1 },
        ExecError::EmbeddingMemory {
            dim: 2,
            max_embed_calls: 2,
            bytes: 16,
            max: 1,
        },
    ] {
        assert!(matches!(run_feedback(e), Err(HostFault::Exec(_))));
    }
}

#[test]
fn feedback_cap_unit() {
    let cap = 32 * 1024;
    let many: Vec<Feedback> = (0..5000)
        .map(|i| feedback(Stage::Gate, format!("{i}:1: `HashMap`: no <HashMap>")))
        .collect();
    let capped = cap_feedback(many, cap);
    assert_eq!(capped.len(), MAX_PROBLEMS);
    assert!(sent_len(&capped) <= cap);
    assert!(
        capped[MAX_PROBLEMS - 1].message.contains("4981 more"),
        "{capped:?}"
    );

    let log = feedback(Stage::Build, "<\"\n".repeat(400_000));
    let capped = cap_feedback(vec![log], cap);
    assert!(sent_len(&capped) <= cap, "{}", sent_len(&capped));
    assert!(sent_len(&capped) > cap / 2, "the log is cut, not dropped");
    assert_eq!(capped[0].stage, Stage::Build);
    assert!(capped[0].message.ends_with('…'));

    let few = vec![feedback(Stage::Run, "short")];
    assert_eq!(
        cap_feedback(few.clone(), cap),
        few,
        "under the cap: unchanged"
    );
}

#[test]
fn cap_holds_for_narration_stage_and_any_cap() {
    let mut worst = (0usize, 0usize, 0usize);
    for cap in (200..=40_000).step_by(37) {
        let many: Vec<Feedback> = (0..5000)
            .map(|i| feedback(Stage::Narration, format!("problem {i} <x> \"y\"")))
            .collect();
        let capped = cap_feedback(many, cap);
        let len = sent_len(&capped);
        if len > cap && len - cap > worst.1 {
            worst = (cap, len - cap, len);
        }
    }
    assert_eq!(worst, (0, 0, 0), "(cap, bytes over the cap, sent)");
}

#[test]
fn cap_holds_when_one_long_narration_message_is_cut() {
    for cap in [256usize, 1000, 4096, 32 * 1024] {
        let mut many = vec![feedback(Stage::Narration, "n".repeat(100_000))];
        many.extend((0..9999).map(|i| feedback(Stage::Narration, format!("p{i}"))));
        let capped = cap_feedback(many, cap);
        assert!(
            sent_len(&capped) <= cap,
            "cap {cap}: sent {}",
            sent_len(&capped)
        );
    }
}

#[test]
fn cap_default_32k_narration() {
    let cap = 32 * 1024;
    let mut over = Vec::new();
    for n in [1000usize, 5000, 9999] {
        for pad in 0..40 {
            let many: Vec<Feedback> = (0..n)
                .map(|i| feedback(Stage::Narration, format!("{i} {}", "x".repeat(pad))))
                .collect();
            let len = sent_len(&cap_feedback(many, cap));
            if len > cap {
                over.push((n, pad, len));
            }
        }
    }
    assert!(
        over.is_empty(),
        "{} cases over the cap, e.g. {:?}",
        over.len(),
        over.first()
    );
}

#[test]
fn small_feedback_cap_is_rejected() {
    let mut c = BuilderConfig::default();
    c.max_feedback_bytes = 40;
    assert!(c.validate().is_err());
    // At the smallest valid cap the list is honoured.
    let min = MIN_FEEDBACK_BYTES;
    let capped = cap_feedback(vec![feedback(Stage::Gate, "<".repeat(5000)); 30], min);
    assert!(sent_len(&capped) <= min);
}

#[test]
fn cap_measured_on_escaped_text() {
    // Measured here without `sent_len`.
    let cap = 4096;
    let few: Vec<Feedback> = (0..5)
        .map(|_| feedback(Stage::Run, "<".repeat(700)))
        .collect();
    let capped = cap_feedback(few, cap);
    let sent = prompts::escape(&serde_json::to_string(&capped).unwrap()).len();
    assert!(sent <= cap, "sent {sent} > {cap}");
    assert!(sent > cap / 2, "kept what fits: {sent}");
}

#[test]
fn dropped_entry_wording_and_stage() {
    let cap = 32 * 1024;
    // Only cut, nothing dropped: no count entry, the cut message ends in `…`.
    let capped = cap_feedback(vec![feedback(Stage::Build, "x".repeat(100_000))], cap);
    assert_eq!(capped.len(), 1);
    assert!(capped[0].message.ends_with('…'));
    // Dropped: the count entry has the first dropped entry's stage and says nothing of cuts.
    let mut many: Vec<Feedback> = (0..MAX_PROBLEMS - 1)
        .map(|i| feedback(Stage::Narration, format!("n{i}")))
        .collect();
    many.extend((0..5).map(|i| feedback(Stage::Gate, format!("g{i}"))));
    let capped = cap_feedback(many, cap);
    let last = capped.last().unwrap();
    assert_eq!(last.stage, Stage::Gate);
    assert_eq!(
        last.message,
        "… and 5 more problems, dropped to fit the cap"
    );
}

/// A checked written candidate with these test inputs (an object), for `bounded_previous`.
fn written(source: &str, test_inputs: &Value) -> Checked<'static> {
    Checked {
        choice: Choice::Written(source.to_owned()),
        inputs: Inputs::Test(test_inputs.as_object().unwrap().clone()),
    }
}

#[test]
fn previous_with_huge_test_inputs_is_bounded() {
    let cap = 8192;
    let reply = written(ADD_RS, &json!({FIRST: "<".repeat(7000), SECOND: 4}));
    let shown = bounded_previous(&reply, cap);
    let sent = prompts::escape(&serde_json::to_string(&shown).unwrap()).len();
    assert!(sent <= cap, "sent {sent} > {cap}");
    assert!(
        shown["source"].as_str().unwrap().starts_with("// GSM8K"),
        "{shown}"
    );
    assert!(
        shown["test_inputs"].is_string(),
        "replaced by a note: {shown}"
    );
}

#[test]
fn previous_cut_is_tight_for_every_cap() {
    let reply = written(&"a".repeat(20_000), &json!({FIRST: 3, SECOND: 4}));
    // M4/07b M1: an ASCII source is cut to exactly the cap, not just within it.
    let mut off = Vec::new();
    for cap in (512..12_000).step_by(13) {
        let shown = bounded_previous(&reply, cap);
        let sent = prompts::escape(&serde_json::to_string(&shown).unwrap()).len();
        if sent != cap {
            off.push((cap, sent));
        }
    }
    assert!(
        off.is_empty(),
        "{} caps not met exactly, e.g. {:?}",
        off.len(),
        off.first()
    );
}

/// M4/07b M1: `test_inputs` are replaced by the note exactly when they alone take more than a
/// quarter of the cap as sent.
#[test]
fn previous_test_inputs_are_kept_up_to_a_quarter_of_the_cap() {
    let cap = 4096;
    let shown = |inputs: &Value| {
        let reply = written("fn f() {}", inputs);
        bounded_previous(&reply, cap)["test_inputs"].clone()
    };
    // `{"k":"…"}` is the text plus 8 bytes.
    let sized = |n: usize| json!({"k": "x".repeat(n - 8)});
    for (n, kept) in [
        (20, true),
        (cap / 4, true),
        (cap / 4 + 1, false),
        (cap / 2, false),
    ] {
        let inputs = sized(n);
        assert_eq!(sent_len(&inputs), n);
        if kept {
            assert_eq!(shown(&inputs), inputs, "{n} bytes are kept");
        } else {
            assert!(shown(&inputs).is_string(), "{n} bytes are replaced");
        }
    }
}

/// M4/07b M1: a cut feedback message fills the room the count entry leaves exactly.
#[test]
fn cut_feedback_fills_its_room_exactly() {
    for cap in [MIN_FEEDBACK_BYTES, 1000, 4097, 32 * 1024] {
        let capped = cap_feedback(vec![feedback(Stage::Build, "x".repeat(100_000))], cap);
        let reserved = sent_len(&dropped_entry(Stage::Narration, 1)) + 1;
        assert_eq!(sent_len(&capped), cap - reserved, "cap {cap}");
    }
}

/// M4/07b M1: `fit_prefix` returns the longest prefix whose escaped JSON string body fits
/// `room`, for every class of character the escape treats differently, and `None` below 16.
#[test]
fn fit_prefix_is_the_longest_escaped_prefix() {
    let body = |t: &str| prompts::escape(&serde_json::to_string(t).unwrap()).len() - 2;
    for c in [
        'a', ' ', '~', '\u{7f}', '\u{1}', '\u{1f}', '"', '\\', '\n', '\u{8}', '<', 'é', '€',
    ] {
        let text: String = std::iter::repeat_n(c, 200).collect();
        let unit = body(&c.to_string());
        assert_eq!(fit_prefix(&text, 15), None, "{c:?}");
        for room in 16..80 {
            let kept = fit_prefix(&text, room).unwrap();
            let len = body(kept);
            assert!(len <= room && len + unit > room, "{c:?} room {room}: {len}");
        }
    }
    let mixed = "a\u{1}<\"é ".repeat(40);
    for room in 16..120 {
        let kept = fit_prefix(&mixed, room).unwrap();
        let next = mixed[kept.len()..].chars().next().unwrap();
        let len = body(kept);
        assert!(
            len <= room && len + body(&next.to_string()) > room,
            "room {room}: {len}"
        );
    }
    assert_eq!(fit_prefix("short", 16), Some("short"));
}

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
    c.max_reply_bytes = 1024;
    assert!(add_reply().len() > 1024, "{}", add_reply().len());
    let (r, reqs) = implement("add", &[&add_reply(), &add_reply()], c, &env_no_build()).await;
    let err = builder_err(r.unwrap_err(), "add");
    assert!(matches!(err, PhaseError::ReplyTooLarge { .. }), "{err:?}");
    assert_eq!(reqs.len(), 1);
}

#[tokio::test]
async fn host_fault_stops_without_feedback() {
    // An unsafe work directory (world writable): a build infrastructure fault.
    let dir = private_tempdir();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    std::fs::set_permissions(&work, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
    let mut env = env();
    env.build_fn = build_component;
    let mut build = build_config();
    build.work_dir = work;
    env.build = Arc::new(build);
    let (r, reqs) = implement("add", &[&add_reply(), &add_reply()], cfg(5, 2), &env).await;
    assert_eq!(reqs.len(), 1);
    match r {
        Err(ImplementError::Host {
            function,
            source: HostFault::Build(HostError::UnsafeWorkDir { .. }),
        }) => assert_eq!(function, "add"),
        other => panic!("expected an UnsafeWorkDir host fault, got {other:?}"),
    }

    // A registry whose threshold differs from the executor's: a caller error, found before
    // any B call.
    let mut other = HostConfig::default();
    other.do_min_score = 0.9;
    let env = env_with(&HostConfig::default(), &other, &[]);
    let (r, reqs) = implement("add", &[&add_reply(), &add_reply()], cfg(5, 2), &env).await;
    assert_eq!(reqs.len(), 0);
    assert!(
        matches!(
            r,
            Err(ImplementError::Host {
                source: HostFault::Exec(ExecError::RegistryThreshold),
                ..
            })
        ),
        "{r:?}"
    );
}

// ---- M5/11 A7: build feedback without cargo's status lines ----

/// The head of a failed guest build's log in the live runs' shape (2026-11-27): the guest
/// build's `…` mark glued to the first status line, other status lines, a dependency warning
/// between them, a lock wait, then the diagnostics (the E0277 block as captured).
const STATUS_HEAD: &str = "\
…   Compiling serde_core v1.0.229
   Compiling proc-macro2 v1.0.107
   Compiling quote v1.0.47
    Updating crates.io index
  Downloaded itoa v1.0.19
 Downloading crates ...
     Locking 3 packages to latest compatible versions
      Adding zmij v1.0.23
   Compiling wit-bindgen v0.63.0
    Checking memchr v2.8.3
       Fresh unicode-ident v1.0.27
";

const DEP_WARNING: &str = "\
warning: unused variable: `x`
  --> src/lib.rs:3:9
   |
 3 |     let x = 1;
   |         ^ help: if this is intentional, prefix it with an underscore: `_x`
   |
   = note: `#[warn(unused_variables)]` on by default
";

const STATUS_MIDDLE: &str = "\
    Blocking waiting for file lock on build directory
   Compiling arc-guest v0.1.0 (/scratch/work/guests/arc-guest)
   Compiling cache-fn v0.1.0 (/scratch/work/guests/template)
";

const DIAGNOSTICS: &str = "\
error[E0277]: `?` couldn't convert the error to `std::string::String`
  --> src/generated.rs:46:40
   |
30 | pub fn run() -> Result<(), String> {
   |                 ------------------ expected `std::string::String` because of this
...
46 |     let raw1 = out1.get(afternoon_desc)?.ok_or_else(|| format!(\"Compiling {}\", afternoon_desc))?;
   |                     -------------------^ the trait `From<HostError>` is not implemented for `std::string::String`
   |                     |
   |                     this can't be annotated with `?` because it has type `Result<_, HostError>`
   |
   = note: the question mark operation (`?`) implicitly performs a conversion on the error value using the `From` trait
   = help: `std::string::String` implements trait `From<T>`:
             From<&str>
             From<arc_guest::Error>
Compiling: a line that only starts with a status word, no space after it, is kept
error: could not compile `cache-fn` (lib) due to 1 previous error
";

/// A7 (D70 d): a `{stage: "build"}` message drops every cargo status line (the `…`-prefixed
/// first one too) and keeps every other line, in order; the feedback cap applies afterwards.
#[test]
fn build_feedback_drops_progress_lines() {
    let head = "cargo build -p cache-fn (container): exit status: 101";
    let log = format!("{head}\n{STATUS_HEAD}{DEP_WARNING}{STATUS_MIDDLE}{DIAGNOSTICS}");
    let found = host_feedback(HostError::GuestBuild(log)).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].stage, Stage::Build);
    let want = format!("guest build failed: {head}\n{DEP_WARNING}{DIAGNOSTICS}");
    assert_eq!(found[0].message, want);
    // The cap (D39 f) applies to this message afterwards as to any other; its own tests above
    // cover it (tests review nit 2: a cap check here could not fail).
    // The timeout build error goes through the same filter (no status line in its text).
    let timeout = HostError::BuildTimeout {
        after: Duration::from_secs(1),
        group_killed: true,
    };
    let text = timeout.to_string();
    assert_eq!(host_feedback(timeout).unwrap()[0].message, text);
}

/// A7: the closed list of status words, each only as a line's first word followed by a space,
/// after leading whitespace and an optional `…`.
#[test]
fn cargo_status_lines_are_a_closed_list() {
    for word in [
        "Compiling",
        "Checking",
        "Downloading",
        "Downloaded",
        "Updating",
        "Locking",
        "Adding",
        "Blocking",
        "Fresh",
        "Finished",
    ] {
        for line in [
            format!("{word} x"),
            format!("  {word} x"),
            format!("…{word} x"),
            format!(" … {word} x"),
        ] {
            let text = format!("a\n{line}\nb");
            assert_eq!(without_cargo_status(&text), "a\nb", "{line:?}");
        }
        for kept in [
            word.to_owned(),
            format!("{word}: x"),
            format!("x {word} y"),
            format!("…x{word} y"),
            format!("……{word} y"),
        ] {
            let text = format!("a\n{kept}\nb");
            assert_eq!(without_cargo_status(&text), text, "{kept:?}");
        }
    }
    for kept in [
        "Running x",
        "Compiled x",
        "Built x",
        "Packaging x",
        "Removed x",
    ] {
        assert_eq!(without_cargo_status(kept), kept);
    }
}

/// M5/14 P3: a source with a narration problem, a rounding site and a gate error.
fn rounding_gate_source() -> String {
    format!(
        "{HASHMAP_ADD}pub fn run() -> Result<(), String> {{\n    let _ = (1.5f64).round();\n    \
         Ok(())\n}}\n"
    )
}

/// M5/14 P3: the `precision` entries come right after the narration entries and before the
/// gate's, in the result and in B's next request.
#[tokio::test]
async fn precision_entries_follow_narration_and_precede_gate() {
    let reply = helper_reply(&rounding_gate_source(), &json!(3), &json!(4));
    let (r, reqs) = implement(
        "add",
        &[&reply, &reply],
        cfg(2, 0),
        &env_no_build_after_gate(),
    )
    .await;
    let fb = exhausted(r, 2);
    let s = stages(&fb);
    assert_eq!(&s[..2], [Stage::Narration, Stage::Precision], "{fb:?}");
    assert!(
        s.len() > 2 && s[2..].iter().all(|st| *st == Stage::Gate),
        "{fb:?}"
    );
    assert!(fb[1].message.starts_with("line 4: (a) "), "{fb:?}");
    let next: Vec<String> = feedback_of(&reqs[1]).into_iter().map(|(s, _)| s).collect();
    assert_eq!(&next[..3], ["narration", "precision", "gate"], "{next:?}");
}

/// The loop's last feedback for any function.
#[track_caller]
fn exhausted_feedback(r: Result<Candidate, ImplementError>) -> Vec<Feedback> {
    match r {
        Err(ImplementError::Exhausted { feedback, .. }) => feedback,
        other => panic!("expected Exhausted, got {other:?}"),
    }
}

/// The stages of one try of `function` on `a` with `reply`, before any build (the gate
/// refuses it).
async fn precision_stages(a: &Analysis, function: &str, reply: &str) -> Vec<Stage> {
    let (b_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&b_fake, &[reply]);
    let b = builder_with(&b_fake, RoleConfigs::defaults(), cfg(1, 0));
    let j = judge_with(&b, &j_fake, cfg(1, 0));
    let env = env_no_build_after_gate();
    let mut library = env.library();
    let r = b
        .implement(a, TRANSCRIPT, function, &env, &j, &mut library)
        .await;
    stages(&exhausted_feedback(r))
}

/// M5/14 P4: the root is exempt with a precision phrase in the template or an `integer`
/// answer contract, and checked otherwise; a helper is never exempt.
#[tokio::test]
async fn root_exemption_is_wired() {
    let source = rounding_gate_source();
    let root = json!({ "source": source }).to_string();
    let helper = helper_reply(&source, &json!(3), &json!(4));
    let has = |s: &[Stage]| s.contains(&Stage::Precision);
    // The root's tries use a plan of the root alone (no callee to register); the helper's,
    // the whole plan. Either way the template and the answer contract are the ones set.
    let analysis = || {
        let mut a = analysis();
        a.plan.functions.retain(|f| f.id == "total");
        a.plan.functions[0].calls = vec![];
        a.plan.order = vec!["total".into()];
        a
    };
    let precision_stages = |a: &Analysis, function: &'static str, reply: &str| {
        let mut a = a.clone();
        if function == "add" {
            a.plan = super::analysis().plan;
        }
        let reply = reply.to_owned();
        async move { precision_stages(&a, function, &reply).await }
    };

    let plain = analysis();
    assert!(has(&precision_stages(&plain, "total", &root).await));
    let mut phrase = analysis();
    phrase
        .parameters
        .template
        .push_str(" Round the answer to the nearest apple.");
    assert!(!has(&precision_stages(&phrase, "total", &root).await));
    assert!(has(&precision_stages(&phrase, "add", &helper).await));
    let mut integer = analysis();
    integer.contracts.answer.kind = crate::Kind::Integer;
    assert!(!has(&precision_stages(&integer, "total", &root).await));
    assert!(has(&precision_stages(&integer, "add", &helper).await));
}

/// M5/14 P3: a precision check that cannot run is a host fault; its stage names a try.
#[test]
fn precision_fault_is_a_host_fault() {
    let fault: HostFault = PrecisionError::Internal.into();
    assert!(matches!(
        fault,
        HostFault::Precision(PrecisionError::Internal)
    ));
    assert_eq!(
        TryOutcome::of_stage(Stage::Precision),
        TryOutcome::Precision
    );
    assert_eq!(TryOutcome::Precision.name(), "precision");
}

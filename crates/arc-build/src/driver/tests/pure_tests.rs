//! Build driver (D46) display, listing, lock and cap-name tests, and `build_cache` runs that
//! stop before any build: tests that build no guest component. The one-at-a-time
//! `function-build` nextest group excludes every `pure_tests` module (`.config/nextest.toml`),
//! so they do not queue behind the guest builds.

use super::*;
use crate::display::{CUT_MARKER, MAX_DISPLAY_BYTES};
use crate::implement::Stage;

#[test]
fn e1_untrusted_text_is_escaped_and_cut_in_display() {
    const NASTY: &str = "a\u{1b}[31mred\r\u{202e}evil\u{200b}z\u{85}\u{7f}";
    let raw_free = |shown: &str| {
        assert!(
            !shown
                .chars()
                .any(|c| c.is_control() || crate::validate::is_format_char(c)),
            "{shown:?}"
        );
    };
    let check = |shown: &str| {
        raw_free(shown);
        let escaped = "a\\u{1b}[31mred\\u{d}\\u{202e}evil\\u{200b}z\\u{85}\\u{7f}";
        assert!(shown.contains(escaped), "{shown}");
    };
    let failure = |reason| BuildError::RootFailed {
        failure: Box::new(RootFailure {
            stage: RootStage::Correctness,
            reason,
            extracted: None,
        }),
        attempts: 1,
    };
    let critique = failure(RootFailReason::JudgeFailed {
        member: 0,
        critiques: vec![NASTY.to_owned()],
    });
    check(&critique.to_string());
    let feedback = failure(RootFailReason::RunFailed {
        feedback: vec![Feedback {
            stage: Stage::Run,
            message: NASTY.to_owned(),
        }],
    });
    check(&feedback.to_string());
    let key = BuildError::EntryPoints(Box::new(EntryPointError::Registry(
        arc_core::RegistryError::Duplicate {
            description: NASTY.to_owned(),
        },
    )));
    // The registry's message already Debug-quotes the key; it is escaped again, never raw.
    raw_free(&key.to_string());
    assert!(key.to_string().contains("evil"));
    let outcome = BuildOutcome {
        store_dir: PathBuf::from("/tmp/x"),
        entry_keys: vec![NASTY.to_owned()],
        functions: vec![],
        attempts: 1,
        spent: MicroUsd::ZERO,
        usage: PipelineUsage::default(),
        summary: BuildSummary::empty(crate::StopRule::default(), Duration::ZERO),
        secret_tuples_dropped: 2,
        tests: Vec::new(),
    };
    check(&outcome.to_string());
    assert!(
        outcome
            .to_string()
            .contains("2 Stage 2 tested tuple(s) dropped")
    );

    // No raw character anywhere in the `source()` chain, whatever the variant (06b's anyhow
    // `{:?}` walks it).
    let nasty = || vec![NASTY.to_owned()];
    let path = PathBuf::from(NASTY);
    let errors = [
        BuildError::InvalidInput { problems: nasty() },
        BuildError::StoreDir(Box::new(StoreError::Io {
            path: path.clone(),
            source: std::io::Error::other(NASTY),
        })),
        BuildError::Locked { dir: path.clone() },
        BuildError::ManifestExists { dir: path.clone() },
        BuildError::Phase(Box::new(PhaseError::InvalidInput {
            phase: Phase::Isolation,
            problems: nasty(),
        })),
        BuildError::Implement(Box::new(ImplementError::InvalidInput {
            function: NASTY.to_owned(),
            problems: nasty(),
        })),
        BuildError::Root(Box::new(RootError::InvalidInput { problems: nasty() })),
        BuildError::Secret {
            artifact: NASTY.to_owned(),
            attempts: 1,
        },
        BuildError::Store(Box::new(StoreError::Io {
            path,
            source: std::io::Error::other(NASTY),
        })),
        critique,
        feedback,
        key,
        BuildError::Cap(CapExceeded {
            cap: Cap::WallTime,
            limit: 1,
            used: 2,
        }),
    ];
    for error in errors {
        let failure = BuildFailure {
            error,
            attempts: 1,
            spent: MicroUsd::ZERO,
            reserved: MicroUsd::ZERO,
            usage: PipelineUsage::default(),
            summary: Box::new(BuildSummary::empty(
                crate::StopRule::default(),
                Duration::ZERO,
            )),
        };
        let mut next: Option<&dyn std::error::Error> = Some(&failure);
        let mut depth = 0;
        while let Some(e) = next {
            raw_free(&e.to_string());
            next = e.source();
            depth += 1;
        }
        // `BuildFailure` prints its error and has no source; no variant has one either.
        assert_eq!(depth, 1, "{failure:?}");
        let carries_text = !matches!(failure.error, BuildError::Cap(_));
        assert!(
            !carries_text || failure.to_string().contains("evil"),
            "{failure}"
        );
    }

    // M4/15b E (C8): the reserved figure is shown next to `spent` only when non-zero.
    let shown = |reserved| {
        BuildFailure {
            error: BuildError::Cap(CapExceeded {
                cap: Cap::WallTime,
                limit: 1,
                used: 2,
            }),
            attempts: 1,
            spent: MicroUsd(1_500_000),
            reserved,
            usage: PipelineUsage::default(),
            summary: Box::new(BuildSummary::empty(
                crate::StopRule::default(),
                Duration::ZERO,
            )),
        }
        .to_string()
    };
    let none = shown(MicroUsd::ZERO);
    assert!(none.contains("spent $1.500000, used"), "{none}");
    assert!(!none.contains("reserved"), "{none}");
    let some = shown(MicroUsd(250_000));
    assert!(
        some.contains("spent $1.500000 (+$0.250000 still reserved by calls in flight), used"),
        "{some}"
    );

    // A 1 KiB field is cut to 256 bytes plus the marker.
    let long = "\u{202e}".repeat(1024 / 3);
    let cut = display_safe(&long);
    let body = cut.strip_suffix(CUT_MARKER).unwrap();
    assert!(body.len() <= MAX_DISPLAY_BYTES && body.len() > MAX_DISPLAY_BYTES - 10);
    assert!(!body.contains(CUT_MARKER));
    let shown = failure(RootFailReason::JudgeFailed {
        member: 0,
        critiques: vec!["x".repeat(1024)],
    })
    .to_string();
    assert!(shown.contains(&format!("{}{CUT_MARKER}", "x".repeat(MAX_DISPLAY_BYTES))));
    assert!(!shown.contains(&"x".repeat(MAX_DISPLAY_BYTES + 1)));
    assert_eq!(display_safe("plain\\"), "plain\\\\");
}

#[test]
fn d6_components_are_exactly_64_lower_hex_and_listing_is_fail_closed() {
    let d = private_tempdir();
    let good = "a".repeat(64) + ".wasm";
    let bad = [
        "abc.wasm".to_owned(),
        "g".repeat(64) + ".wasm",
        "a".repeat(63) + ".wasm",
        "a".repeat(64) + ".wasm.tmp",
        "a".repeat(65) + ".wasm",
    ];
    for name in bad.iter().chain([&good]) {
        fs::write(d.path().join(name), "x").unwrap();
    }
    let dir = File::open(d.path()).unwrap();
    assert_eq!(components(&dir).unwrap(), BTreeSet::from([good]));
    // A store whose listing fails is refused, not treated as empty.
    let not_a_dir = File::open(d.path().join("abc.wasm")).unwrap();
    assert!(components(&not_a_dir).is_err());
}

#[test]
fn d3_the_lock_fd_is_close_on_exec() {
    let d = private_tempdir();
    let guard = lock_store(&d.path().join("store"), &crate::test_support::scratch_key()).unwrap();
    let flags = rustix::io::fcntl_getfd(&guard.lock).unwrap();
    assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
}

/// C3 "a typed cap error naming the cap": the message names each cap by its config field.
#[test]
fn cap_errors_name_the_cap() {
    let names = [
        (Cap::BuilderCalls, "max_builder_calls"),
        (Cap::JudgeCalls, "max_judge_calls"),
        (Cap::TargetCalls, "max_target_calls"),
        (Cap::CandidateBuilds, "max_candidate_builds"),
        (Cap::PromptBytes, "max_prompt_bytes"),
        (Cap::ResponseBytes, "max_response_bytes"),
        (Cap::WallTime, "max_wall_time (ms)"),
        (Cap::Ended, "build ended (ms)"),
    ];
    for (cap, name) in names {
        let e = BuildError::Cap(CapExceeded {
            cap,
            limit: 6,
            used: 7,
        });
        assert_eq!(
            e.to_string(),
            format!("build: pipeline cap {name}: limit 6, used 7")
        );
    }
}

/// C2: a plan over `max_functions` (D37) is refused before any Phase 5 call.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_over_max_functions_is_refused_before_phase_5() {
    let mut c = cfg(1);
    c.max_functions = 2;
    c.max_format_retries = 0;
    let rig = Rig::new(c);
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 4]);
    let e = err(rig.build().await);
    assert!(
        matches!(&e.error, BuildError::Phase(p)
            if matches!(**p, PhaseError::Invalid { phase: Phase::Planning, .. })),
        "{e:?}"
    );
    assert!(e.to_string().contains("more than the cap of 2"), "{e}");
    assert_eq!(rig.requests(), (4, 0, 0));
    assert_eq!(e.usage.candidate_builds, 0);
}

/// C6 (Codex m3): a refusal after setup started (here an unsafe store directory, found after
/// the executor was made) reports the time it took, not zero.
#[tokio::test(flavor = "multi_thread")]
async fn a_preflight_refusal_reports_its_elapsed_time() {
    let rig = Rig::new(cfg(1));
    let store = rig.store();
    fs::create_dir(&store).unwrap();
    fs::set_permissions(&store, fs::Permissions::from_mode(0o777)).unwrap();
    let e = err(rig.build().await);
    assert!(matches!(e.error, BuildError::StoreDir(_)), "{e:?}");
    assert!(e.usage.elapsed > Duration::ZERO);
    assert_eq!(rig.requests(), (0, 0, 0));
}

/// C4 (rust m2, reviewer-tests survivor): a runtime without tokio's time driver cannot enforce
/// the wall time: refused up front, before any call (not a panic mid-pipeline).
#[test]
fn a_runtime_without_timers_is_refused_up_front() {
    let rig = Rig::new(cfg(1));
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 8]);
    let rt = tokio::runtime::Builder::new_multi_thread().build().unwrap();
    let e = err(rt.block_on(build_cache(seed_texts(), &rig.store(), rig.key(), &rig.env)));
    assert!(
        matches!(&e.error, BuildError::InvalidInput { problems }
            if problems.iter().any(|p| p.contains("time driver"))),
        "{e:?}"
    );
    assert_eq!(rig.requests(), (0, 0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn d2_a_golden_label_exactly_at_its_cap_is_accepted() {
    let mut rig = Rig::new(cfg(1));
    rig.env.builder.max_text_bytes = GOLDEN.len();
    let e = err(rig.build().await);
    // Past the driver's checks: Phase 1 is asked (and finds no scripted reply).
    assert!(matches!(e.error, BuildError::Phase(_)), "{e:?}");
    assert_eq!(rig.requests(), (1, 0, 0));
}

/// A primitives client needs a multi-thread runtime: refused before the store is touched.
#[tokio::test]
async fn d2_current_thread_runtime_is_refused_with_a_primitives_client() {
    let rig = Rig::new(cfg(1));
    let e = err(rig.build().await);
    assert!(e.to_string().contains("multi-thread"), "{e}");
    assert_eq!(rig.requests(), (0, 0, 0));
    assert!(!rig.store().exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn d3_lock_and_manifest_refusals_and_release() {
    let rig = Rig::new(cfg(1));
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 4]);
    // Held by another build in this process.
    let held = lock_store(&rig.store(), &crate::test_support::scratch_key()).unwrap();
    let e = err(rig.build().await);
    assert!(matches!(e.error, BuildError::Locked { .. }), "{e:?}");
    assert_eq!(rig.requests(), (0, 0, 0));
    drop(held);
    // Released after a dropped build future: the future waits on a slow B.
    let slow = Rig::new(cfg(1));
    let delayed = Arc::new(FakeTransport::new().with_delay(Duration::from_secs(30)));
    script(&delayed, &["{}"]);
    let mut env = slow.env.clone();
    env.models = Arc::new(LlmClient::fake(
        RoleConfigs::defaults(),
        Arc::clone(&delayed),
    ));
    let store = slow.store();
    let pending = build_cache(seed_texts(), &store, slow.key(), &env);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), pending)
            .await
            .is_err()
    );
    assert_eq!(delayed.calls(), 1, "the build was mid-call");
    drop(lock_store(&store, &crate::test_support::scratch_key()).unwrap());
    // A symlinked lock file.
    let target = slow.dir.path().join("elsewhere");
    fs::write(&target, b"").unwrap();
    fs::remove_file(store.join(LOCK_FILE)).unwrap();
    std::os::unix::fs::symlink(&target, store.join(LOCK_FILE)).unwrap();
    let e = err(build_cache(seed_texts(), &store, slow.key(), &slow.env).await);
    assert!(
        matches!(&e.error, BuildError::StoreDir(s) if matches!(**s, StoreError::UnsafeFile { problem: FileProblem::Symlink, .. })),
        "{e:?}"
    );
    assert_eq!(slow.requests(), (0, 0, 0));
    // An existing manifest, after a build that released its lock on an error.
    fs::write(rig.store().join(MANIFEST_FILE), b"x").unwrap();
    let e = err(rig.build().await);
    assert!(
        matches!(e.error, BuildError::ManifestExists { .. }),
        "{e:?}"
    );
    assert_eq!(rig.requests(), (0, 0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn d5_other_errors_are_not_retried() {
    let mut c = cfg(1);
    c.build_attempts = 3;
    // `Exhausted` is retried since D52 h (`exhausted_is_retried_blindly`).

    // A cost-cap refusal of B's first call.
    let mut tiny = c.clone();
    tiny.max_build_cost = MicroUsd(1);
    let rig = Rig::new(tiny);
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 4]);
    let e = err(rig.build().await);
    assert!(
        matches!(
            &e.error,
            BuildError::CostCap {
                phase: Phase::Isolation,
                function: None,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!((rig.requests(), e.attempts), ((0, 0, 0), 1));

    // A model error in Phase 1.
    let rig = Rig::new(c.clone());
    rig.models.push_api_error(400, "bad request");
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 4]);
    let e = err(rig.build().await);
    assert!(
        matches!(&e.error, BuildError::Phase(p) if matches!(**p, PhaseError::Llm { .. })),
        "{e:?}"
    );
    assert_eq!(rig.requests(), (1, 0, 0));

    // A host fault.
    let mut rig = Rig::new(c);
    rig.env = rig.env.clone().with_build_fn(faulty_build);
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 4]);
    let e = err(rig.build().await);
    assert!(
        matches!(&e.error, BuildError::Implement(i) if matches!(**i, ImplementError::Host { .. })),
        "{e:?}"
    );
    assert_eq!(rig.requests(), (5, 0, 0));
}

/// X1 (reviewer-tests M1): a golden label within `max_text_bytes` but over `max_query_bytes`
/// (J's expected-answer cap) is refused before any call, not at root validation after
/// Phases 1–5.
#[tokio::test(flavor = "multi_thread")]
async fn golden_over_the_query_cap_is_refused_up_front() {
    let mut rig = Rig::new(cfg(1));
    rig.env.builder.max_query_bytes = prompts::sent_text_len(QUERY);
    let g = "y".repeat(prompts::sent_text_len(QUERY) + 1);
    assert!(g.len() <= rig.env.builder.max_text_bytes);
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 8]);
    let texts = RootTexts {
        query: QUERY,
        transcript: TRANSCRIPT,
        golden: &g,
    };
    let e = err(build_cache(texts, &rig.store(), rig.key(), &rig.env).await);
    assert!(matches!(e.error, BuildError::InvalidInput { .. }), "{e:?}");
    assert_eq!(rig.requests(), (0, 0, 0));
}

/// C4 (Codex M3): the wall time counts from the call; setup that used it all admits no model
/// call (the timeout would otherwise poll the pipeline once before looking at the clock).
#[tokio::test(flavor = "multi_thread")]
async fn setup_past_the_wall_time_admits_no_model_call() {
    let mut c = cfg(1);
    c.caps.max_wall_time = Duration::from_nanos(1);
    let rig = Rig::new(c);
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 5]);
    let e = err(rig.build().await);
    assert!(
        matches!(
            e.error,
            BuildError::Cap(CapExceeded {
                cap: Cap::WallTime,
                ..
            })
        ),
        "{e:?}"
    );
    assert_eq!(rig.requests(), (0, 0, 0));
    assert_eq!(e.usage.builder_calls, 0);
}

/// X1: the up-front check measures the query, transcript and golden label as sent; exactly at
/// the cap passes (Phase 1 is asked), one escaped byte more is refused with nothing sent.
#[tokio::test(flavor = "multi_thread")]
async fn up_front_texts_are_measured_as_sent() {
    use crate::test_support::MIXED;
    let (q, t) = (format!("{QUERY}{MIXED}"), format!("{TRANSCRIPT}{MIXED}"));
    let g = format!("{GOLDEN}{MIXED}");
    let mut rig = Rig::new(cfg(1));
    rig.env.builder.max_query_bytes = prompts::sent_text_len(&q);
    rig.env.builder.max_transcript_bytes = prompts::sent_text_len(&t);
    rig.env.builder.max_text_bytes = prompts::sent_text_len(&g);
    let key = rig.key();
    let at = RootTexts {
        query: &q,
        transcript: &t,
        golden: &g,
    };
    let e = err(build_cache(at, &rig.store(), key, &rig.env).await);
    assert!(matches!(e.error, BuildError::Phase(_)), "{e:?}");
    assert_eq!(rig.requests(), (1, 0, 0));
    let (q1, t1, g1) = (format!("{q}x"), format!("{t}x"), format!("{g}x"));
    let over = [
        RootTexts { query: &q1, ..at },
        RootTexts {
            transcript: &t1,
            ..at
        },
        RootTexts { golden: &g1, ..at },
    ];
    for texts in over {
        let e = err(build_cache(texts, &rig.store(), rig.key(), &rig.env).await);
        assert!(
            matches!(&e.error, BuildError::InvalidInput { problems }
                if problems.iter().any(|p| p.contains("as sent"))),
            "{e:?}"
        );
    }
    assert_eq!(rig.requests(), (1, 0, 0));
}

/// C4 (`wall_time_cap_returns_in_time`): B never answers; the build returns the wall-time cap
/// error within the wall time plus 1 s of the call, swept and unlocked.
#[tokio::test(flavor = "multi_thread")]
async fn wall_time_cap_returns_in_time() {
    let (rig, slow) = hanging_rig(Duration::from_secs(1));
    let store = rig.store();
    let started = Instant::now();
    let mut pending = Box::pin(rig.build());
    while slow.calls() == 0 {
        tokio::select! {
            r = &mut pending => panic!("build ended early: {:?}", r.err()),
            () = tokio::time::sleep(Duration::from_millis(5)) => {}
        }
    }
    // A component the build "made" while it ran: the sweep must remove it.
    let stray: OsString = format!("{}.wasm", "a".repeat(64)).into();
    fs::write(store.join(&stray), b"x").unwrap();
    let e = err(pending.await);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "returned after {took:?}");
    match e.error {
        BuildError::Cap(CapExceeded {
            cap: Cap::WallTime,
            limit: 1000,
            used,
        }) => assert!((1000..2000).contains(&used), "{used}"),
        other => panic!("{other:?}"),
    }
    assert!(e.usage.elapsed >= Duration::from_secs(1));
    assert_eq!(e.usage.builder_calls, 1);
    assert!(rig.wasm_files().is_empty(), "swept: {:?}", rig.wasm_files());
    drop(lock_store(&store, &crate::test_support::scratch_key()).unwrap());
}

/// D61 c: a B, T or J model without structured outputs is refused before the build's first
/// paid call, so a T misconfiguration does not cost B's phases first; the model string is not
/// echoed (B10).
#[tokio::test(flavor = "multi_thread")]
async fn unsupported_structured_model_refused_before_any_call() {
    for (role, phase) in [
        (Role::Builder, Phase::Isolation),
        (Role::Target, Phase::Extraction { round: 0 }),
        (Role::Judge, Phase::Judge { member: None }),
    ] {
        let mut rig = Rig::new(cfg(1));
        let mut roles = RoleConfigs::defaults();
        roles.get_mut(role).model = "sk-ant-api03-DUMMY-KEY".to_owned();
        let judged = role == Role::Judge;
        let fake = if judged { &rig.judge } else { &rig.models };
        let client = Arc::new(LlmClient::fake(roles, Arc::clone(fake)));
        if judged {
            rig.env.judge = client;
        } else {
            rig.env.models = client;
        }
        rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 4]);
        let e = err(rig.build().await);
        assert!(
            matches!(&e.error, BuildError::Phase(p)
                if matches!(**p, PhaseError::StructuredUnsupported { phase: q, role: r }
                    if q == phase && r == role)),
            "{e:?}"
        );
        assert!(!format!("{e} {e:?}").contains("DUMMY"), "{e}");
        assert_eq!(rig.requests(), (0, 0, 0));
    }
}

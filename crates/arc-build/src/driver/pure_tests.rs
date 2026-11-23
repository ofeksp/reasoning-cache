//! Build driver (D46) display, component listing, lock and cap-name tests: they build no guest
//! component. They live outside `driver::tests` so the one-at-a-time `function-build` nextest
//! group, which names that module (`.config/nextest.toml`), does not queue them behind the
//! guest builds.

// One display test walks every error variant.
#![allow(clippy::too_many_lines)]

use super::*;
use crate::display::{CUT_MARKER, MAX_DISPLAY_BYTES};
use crate::implement::{Feedback, Stage};
use crate::test_support::private_tempdir;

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
    };
    check(&outcome.to_string());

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
            usage: PipelineUsage::default(),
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
    let guard = lock_store(&d.path().join("store")).unwrap();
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

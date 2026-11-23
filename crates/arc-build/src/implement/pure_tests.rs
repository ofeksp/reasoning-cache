//! The candidate loop's feedback classification and caps, the bounded previous candidate and
//! the escaped prefix: tests that build no guest component. They live outside
//! `implement::tests` so the one-at-a-time `function-build` nextest group, which names that
//! module (`.config/nextest.toml`), does not queue them behind the guest builds.

// `BuilderConfig` is `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default)]

use std::time::Duration;

use arc_host::SourceError;

use super::*;
use crate::config::MIN_FEEDBACK_BYTES;
use crate::test_support::{ADD_RS, FIRST, SECOND};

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

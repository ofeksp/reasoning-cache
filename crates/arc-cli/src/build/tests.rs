//! `arc build`'s logic in process (D53): the client choice, the default store directory, the
//! failure printer, and `--primitives` reaching the build (C8) on one scripted fake client that
//! serves B, J, T and the primitives, as the CLI's one client does. Candidates are built for
//! real, in the shared warm `target/guests-fn` directories of the other build tests.

#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt as _;

use arc_build::{RootFailReason, RootFailure, RootStage};
use arc_llm::FakeTransport;
use serde_json::{Value, json};

use super::*;

const ROOT_LM_RS: &str = include_str!("../../tests/data/root_lm.rs");
const ROOT: &str =
    "compute the total picked when the afternoon amount is a fraction of the morning amount";
const MORNING: &str = "apples picked in the morning";
const FRACTION: &str = "fraction picked in the afternoon relative to the morning";
const TOTAL: &str = "total apples picked";
const QUERY: &str = "Maya picks 24 apples in the morning and 0.5 times as many in the \
                     afternoon. How many apples does she pick in total?";
const TEMPLATE: &str = "Maya picks {{1}} apples in the morning and {{2}} times as many in the \
                        afternoon. How many apples does she pick in total?";
const TRANSCRIPT: &str = "In the afternoon she picks 24 * 0.5 = 12 apples. In total she picks \
                          24 + 12 = 36 apples. The answer is 36.";
const GOLDEN: &str = "36";
const PASS: &str = r#"{"pass": true, "critiques": []}"#;
const PRIMITIVE_REPLY: &str = "PRIMITIVE-REPLY-SENTINEL";

fn private_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    builder.tempdir().unwrap()
}

fn reply(text: &str) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": [{"type": "text", "text": text}], "stop_reason": "end_turn",
        "usage": {"input_tokens": 100, "output_tokens": 50},
    })
    .to_string()
}

/// Every reply of a one-function build of `source`, in the order the one client is asked: B's
/// Phases 1–4 and source, J on the Phase 5 run, J on Stage 1, then T and J per Stage 2 round
/// (3, the default); `primitive` before each run's J when the root calls `lm`.
fn script(source: &str, primitive: Option<&str>) -> Vec<String> {
    let param = |description: &str, value: Value, example: &str| {
        json!({"description": description, "value": value, "format_example": example,
               "valid_range": "a non-negative number"})
    };
    let mut replies = vec![
        json!({"input": QUERY, "expected_output": GOLDEN}).to_string(),
        json!({"operations": [{"id": "o1", "description": "add the morning and afternoon apples",
                               "inputs": [MORNING, FRACTION], "children": [], "reusable": false}]})
        .to_string(),
        json!({"template": TEMPLATE,
               "parameters": [param(MORNING, json!(24), "3"), param(FRACTION, json!(0.5), "0.5")]})
        .to_string(),
        json!({
            "functions": [{"id": "total", "description": ROOT, "inputs": [MORNING, FRACTION],
                           "outputs": [TOTAL], "calls": []}],
            "order": ["total"], "root": "total",
        })
        .to_string(),
        json!({ "source": source }).to_string(),
    ];
    let run = |replies: &mut Vec<String>| {
        replies.extend(primitive.map(str::to_owned));
        replies.push(PASS.to_owned());
    };
    run(&mut replies);
    run(&mut replies);
    for _ in 0..3 {
        replies.push(json!({"parameters": {MORNING: 24, FRACTION: 0.5}}).to_string());
        run(&mut replies);
    }
    replies
}

fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .filter(|h| !h.is_empty())
        .map_or_else(
            || Path::new(&std::env::var_os("HOME").unwrap()).join(".cargo"),
            PathBuf::from,
        )
}

/// Shares the function-build directories of the other build tests, so dependencies stay warm.
fn warm_build_config(store: &Path) -> FunctionBuildConfig {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut config = FunctionBuildConfig::new(store);
    // Its own shared target (`target_per_source` off: warm after the first build), so the
    // per-source sweep of the other tests' `target/guests-fn` never meets it.
    config.target_dir = root.join("target/arc-cli-fn");
    config.work_dir = root.join("target/guests-fn-work");
    config.target_per_source = false;
    config.registry_source = cargo_home();
    config
}

fn build_args(primitives: bool) -> BuildArgs {
    BuildArgs {
        query: "q".into(),
        transcript: "t".into(),
        golden: "g".into(),
        store: None,
        replay: None,
        primitives,
    }
}

/// Runs `execute` with `args` on one fake scripted with `replies`; returns the fake, stdout and
/// the result.
async fn build_with(
    args: &BuildArgs,
    replies: &[String],
) -> (Arc<FakeTransport>, String, Result<(), String>) {
    let dir = private_tempdir();
    let store = dir.path().join("store");
    let fake = Arc::new(FakeTransport::new());
    for r in replies {
        fake.push_raw(reply(r));
    }
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake)));
    let key = StoreKey::at(&dir.path().join("key/store.key")).unwrap();
    let inputs = Inputs {
        query: QUERY.to_owned(),
        transcript: TRANSCRIPT.to_owned(),
        golden: GOLDEN.to_owned(),
    };
    let mut out = Vec::new();
    let result = execute(
        args,
        &inputs,
        &store,
        client,
        key,
        warm_build_config(&store),
        &mut out,
    )
    .await;
    (fake, String::from_utf8(out).unwrap(), result)
}

fn requests_text(fake: &FakeTransport) -> Vec<String> {
    let requests = fake.requests();
    requests
        .iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .collect()
}

/// C8: with `--primitives` the root's `lm` call gets the scripted reply through the build's one
/// client (each run consumes one, the build succeeds and J sees the reply); without it the same
/// call returns `unsupported` and no primitive request is sent.
#[tokio::test(flavor = "multi_thread")]
async fn c8_primitives_reach_the_build_only_with_the_flag() {
    let with = script(ROOT_LM_RS, Some(PRIMITIVE_REPLY));
    let (fake, out, result) = build_with(&build_args(true), &with).await;
    result.unwrap_or_else(|e| panic!("build with --primitives failed: {e}"));
    assert_eq!(fake.calls(), with.len(), "every scripted reply is consumed");
    let texts = requests_text(&fake);
    assert_eq!(
        texts.iter().filter(|t| t.contains("say yes")).count(),
        5,
        "one lm call per run"
    );
    assert!(
        texts.iter().any(|t| t.contains(PRIMITIVE_REPLY)),
        "J sees the primitive's reply"
    );
    assert!(!texts.iter().any(|t| t.contains("Unsupported")));
    assert!(out.contains(&format!("function: {ROOT}")), "{out}");

    let without = script(ROOT_LM_RS, None);
    let (fake, _, result) = build_with(&build_args(false), &without).await;
    result.unwrap_or_else(|e| panic!("build without --primitives failed: {e}"));
    assert_eq!(fake.calls(), without.len());
    let texts = requests_text(&fake);
    assert!(
        !texts.iter().any(|t| t.contains("say yes")),
        "no primitive request"
    );
    assert!(
        texts.iter().any(|t| t.contains("Unsupported")),
        "the run saw `unsupported`"
    );
}

/// The replay path never constructs the paid client nor reads the live gate (C4, D53 b).
#[test]
fn replay_never_reads_the_live_gate() {
    let dir = private_tempdir();
    let asked = RefCell::new(Vec::new());
    let lookup = |k: &str| {
        asked.borrow_mut().push(k.to_owned());
        None
    };
    let client = client(Some(dir.path()), &lookup).unwrap();
    assert!(!client.is_paid());
    let asked = asked.borrow();
    for live in ["ARC_LIVE", "ANTHROPIC_API_KEY", "ARC_BUDGET_USD"] {
        assert!(!asked.iter().any(|k| k == live), "{live} read: {asked:?}");
    }
}

/// Without `--replay` and without `ARC_LIVE=1`, the live gate refuses (C2): the lookup returns
/// nothing, so nothing could be sent.
#[test]
fn without_replay_the_live_gate_refuses() {
    let e = client(None, &|_| None).unwrap_err();
    for needed in [
        "ARC_LIVE=1",
        "ANTHROPIC_API_KEY",
        "ARC_BUDGET_USD",
        "--replay",
    ] {
        assert!(e.contains(needed), "{e}");
    }
}

/// C6: the default store depends only on the query bytes.
#[test]
fn the_default_store_depends_only_on_the_query() {
    let base = Path::new("/base");
    let digest = hex::encode(Sha256::digest(b"query one"));
    assert_eq!(
        default_store_dir(base, "query one"),
        base.join(format!("reasoning-cache/caches/{}", &digest[..16]))
    );
    assert_eq!(
        default_store_dir(base, "query one"),
        default_store_dir(base, "query one")
    );
    assert_ne!(
        default_store_dir(base, "query one"),
        default_store_dir(base, "query one ")
    );
}

/// E1: model-written failure text, keys and paths printed by the failure printer are escaped and
/// cut; a refused store says how to proceed.
#[test]
fn the_failure_printer_escapes_and_cuts() {
    let evil = "bad\u{1b}[31m\u{9b}\u{7f}\u{202e}\u{2028}x";
    let escaped = "bad\\u{1b}[31m\\u{9b}\\u{7f}\\u{202e}\\u{2028}x";
    let failure = BuildFailure {
        error: BuildError::RootFailed {
            failure: Box::new(RootFailure {
                stage: RootStage::Correctness,
                reason: RootFailReason::JudgeFailed {
                    member: 0,
                    critiques: vec![evil.to_owned(), "y".repeat(1000)],
                },
                extracted: None,
            }),
            attempts: 1,
        },
        attempts: 1,
        spent: arc_llm::MicroUsd(1),
    };
    let text = failure_text(&failure);
    assert!(text.contains(escaped), "{text}");
    assert!(text.contains(arc_build::CUT_MARKER), "{text}");
    assert!(
        !text.chars().any(|c| c.is_control() && c != '\n'),
        "{text:?}"
    );
    assert!(!text.contains('\u{202e}') && !text.contains('\u{2028}'));

    let dir = PathBuf::from(format!("/tmp/{evil}"));
    let failure = BuildFailure {
        error: BuildError::ManifestExists { dir },
        attempts: 0,
        spent: arc_llm::MicroUsd::ZERO,
    };
    let text = failure_text(&failure);
    assert!(text.contains("--store"), "{text}");
    assert!(text.contains(&format!("remove /tmp/{escaped}")), "{text}");
    assert!(
        !text.chars().any(|c| c.is_control() && c != '\n'),
        "{text:?}"
    );
}

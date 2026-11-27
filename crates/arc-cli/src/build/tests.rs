//! `arc build`'s logic in process (D53): the client choice, the default store directory, the
//! failure printer, and `--primitives` reaching the build (C8) on one scripted fake client that
//! serves B, J, T and the primitives, as the CLI's one client does. Candidates are built for
//! real, in the shared warm `target/guests-fn` directories of the other build tests.

#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use arc_build::{RootFailReason, RootFailure, RootStage};
use arc_embed::{EMBEDDING_DIM, FakeEmbedder};
use arc_llm::FakeTransport;
use serde_json::{Value, json};

use super::*;
use crate::embedder::Selected;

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

/// The test embedder: arc-cli's own code has no fake (D63 a), the build environment in tests
/// does.
fn fake_embedder() -> Arc<dyn Embedder> {
    Arc::new(FakeEmbedder::new(EMBEDDING_DIM).unwrap())
}

/// The fake embedder's test identity (D67 b, `test-support`).
fn fake_identity() -> EmbedderIdentity {
    EmbedderIdentity::for_tests(EMBEDDING_DIM)
}

/// An embedder setup that loads without weights (B4: the guard tests reach their guards).
#[allow(clippy::unnecessary_wraps, reason = "the `embedder::Setup` signature")]
fn loads(_: &BuildArgs, _: &Path, _: &dyn Fn(&str) -> Option<String>) -> Result<Selected, String> {
    Ok(Selected {
        embedder: fake_embedder(),
        identity: fake_identity(),
        line: "embedder: test fake".to_owned(),
    })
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
/// Phases 1–4 and source, J on the Phase 5 run, J on Stage 1, then T per Stage 2 round (3, the
/// default; T recovers the Phase 3 values, so J's pass is reused, D56); `primitive` in each run
/// (before its J, if any) when the root calls `lm`.
fn script(source: &str, primitive: Option<&str>) -> Vec<String> {
    // D67 a: each parameter's contract, the answer's and the conditions.
    let param = |description: &str, value: Value, example: &str| {
        let kind = if value.is_i64() { "integer" } else { "number" };
        json!({"description": description, "value": value, "format_example": example,
               "valid_range": "a non-negative number",
               "kind": kind, "shape": "scalar", "min": 0, "max": null})
    };
    let mut replies = vec![
        json!({"input": QUERY, "expected_output": GOLDEN}).to_string(),
        json!({"operations": [{"id": "o1", "description": "add the morning and afternoon apples",
                               "inputs": [MORNING, FRACTION], "children": [], "reusable": false}]})
        .to_string(),
        json!({"template": TEMPLATE,
               "parameters": [param(MORNING, json!(24), "3"), param(FRACTION, json!(0.5), "0.5")],
               "answer": {"kind": "integer", "shape": "scalar", "min": 0, "max": null},
               "conditions": [{"name": "integral_product", "first": 1, "second": 2}],
               "other_conditions": false})
        .to_string(),
        json!({
            "functions": [{"id": "total", "description": ROOT, "inputs": [MORNING, FRACTION],
                           "outputs": [TOTAL], "calls": []}],
            "order": ["total"], "root": "total",
        })
        .to_string(),
        json!({ "source": source }).to_string(),
    ];
    // Phase 5's run and Stage 1's: each judged.
    for _ in 0..2 {
        replies.extend(primitive.map(str::to_owned));
        replies.push(PASS.to_owned());
    }
    // Three Stage 2 rounds: T recovers the Phase 3 values, so the root's run (and its primitive
    // call) repeats Stage 1's evidence and J's pass is reused: no J call (D56).
    for _ in 0..3 {
        replies.push(json!({"values": [24, 0.5]}).to_string());
        replies.extend(primitive.map(str::to_owned));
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
        embedder: crate::args::EmbedderSource::Gemma,
        embedding_dim: EMBEDDING_DIM,
        record_embeddings: None,
        trace: None,
        source_model: None,
        print_tests: false,
        judge_committee: 1,
    }
}

/// Runs `execute` with `args` on one fake scripted with `replies`; returns the fake, stdout and
/// the result.
async fn build_with(
    args: &BuildArgs,
    replies: &[String],
) -> (Arc<FakeTransport>, String, Result<(), RunError>) {
    let dir = private_tempdir();
    build_in(dir.path(), args, replies).await
}

/// [`build_with`] with the store (`dir/store`) and the key under `dir`, kept after it returns.
async fn build_in(
    dir: &Path,
    args: &BuildArgs,
    replies: &[String],
) -> (Arc<FakeTransport>, String, Result<(), RunError>) {
    let store = dir.join("store");
    let fake = Arc::new(FakeTransport::new());
    for r in replies {
        fake.push_raw(reply(r));
    }
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake)));
    let key = StoreKey::at(&dir.join("key/store.key")).unwrap();
    let inputs = Inputs {
        query: QUERY.to_owned(),
        transcript: TRANSCRIPT.to_owned(),
        golden: GOLDEN.to_owned(),
    };
    let mut out = Vec::new();
    let built = Built {
        client,
        embedder: fake_embedder(),
        identity: fake_identity(),
        key,
        function_build: warm_build_config(&store),
        summary: SummaryHandle::default(),
    };
    let result = execute(args, &inputs, &store, built, &mut out).await;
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
        spent: MicroUsd(1),
        reserved: MicroUsd::ZERO,
        usage: arc_build::PipelineUsage::default(),
        summary: Box::new(BuildSummary::for_tests()),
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
        spent: MicroUsd::ZERO,
        reserved: MicroUsd::ZERO,
        usage: arc_build::PipelineUsage::default(),
        summary: Box::new(BuildSummary::for_tests()),
    };
    let text = failure_text(&failure);
    assert!(text.contains("--store"), "{text}");
    assert!(text.contains(&format!("remove /tmp/{escaped}")), "{text}");
    assert!(
        !text.chars().any(|c| c.is_control() && c != '\n'),
        "{text:?}"
    );
}

/// M4/15b E (C8): the failure output shows the amount still reserved by calls in flight next
/// to the settled spend, only when it is non-zero.
#[test]
fn the_failure_printer_shows_reserved_spend() {
    let failure = |reserved| BuildFailure {
        error: BuildError::Locked {
            dir: "/tmp/s".into(),
        },
        attempts: 1,
        spent: MicroUsd(2_000_000),
        reserved,
        usage: arc_build::PipelineUsage::default(),
        summary: Box::new(BuildSummary::for_tests()),
    };
    let text = failure_text(&failure(MicroUsd(30_000)));
    assert!(
        text.contains("spent $2.000000 (+$0.030000 still reserved by calls in flight)"),
        "{text}"
    );
    let text = failure_text(&failure(MicroUsd::ZERO));
    assert!(text.contains("spent $2.000000, used"), "{text}");
    assert!(!text.contains("reserved"), "{text}");
}

/// The reason behind the live gate's refusal is printed, not only the CLI's hint.
#[test]
fn the_live_gate_refusal_keeps_its_reason() {
    let e = client(None, &|_| None).unwrap_err();
    assert!(
        e.contains("ARC_LIVE=1 is required for paid API calls"),
        "{e}"
    );
}

/// The "how to run live" hint is only for the gate and the variables it names; any other setup
/// error is printed as itself, escaped, with its causes.
#[test]
fn the_live_hint_is_only_for_the_missing_gate_variables() {
    const HINT: &str = "live runs need ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD";
    for e in [
        LlmError::Setup(SetupError::NotLive),
        LlmError::Setup(SetupError::MissingKey),
        LlmError::Budget(BudgetError::NoRunCap),
    ] {
        let text = live_setup_error(&e);
        assert!(text.starts_with(HINT), "{text}");
        assert!(text.ends_with(&e.to_string()), "{text}");
    }
    let e = LlmError::Setup(SetupError::BadTimeout {
        value: "x\u{1b}".to_owned(),
    });
    assert_eq!(
        live_setup_error(&e),
        // `{value:?}` escapes the control character; `display_safe` then escapes its `\`.
        "live client: ARC_HTTP_TIMEOUT_SECS=\"x\\\\u{1b}\": expected whole seconds > 0"
    );
    let e = LlmError::Setup(SetupError::Recorder(
        arc_llm::replay::RecordError::NoSecrets,
    ));
    assert_eq!(
        live_setup_error(&e),
        "live client: cannot record fixtures: recording needs at least one secret (the API \
         key), and none may be empty"
    );
}

/// D53 b / D43: the CLI's build environment keeps the default builder config (the $10
/// per-build cap), with and without primitives.
#[test]
fn build_env_keeps_the_default_build_cap() {
    let dir = private_tempdir();
    let client = Arc::new(LlmClient::replay(RoleConfigs::defaults(), dir.path()));
    for primitives in [false, true] {
        let env = build_env(
            Arc::clone(&client),
            fake_embedder(),
            fake_identity(),
            FunctionBuildConfig::new(dir.path()),
            primitives,
        );
        assert_eq!(env.builder, BuilderConfig::default());
        assert_eq!(env.primitives.is_some(), primitives);
    }
}

/// D53 d: a refused `Locked` store says to wait or pass another store.
#[test]
fn a_locked_store_says_how_to_proceed() {
    let failure = BuildFailure {
        error: BuildError::Locked {
            dir: "/tmp/s".into(),
        },
        attempts: 0,
        spent: MicroUsd::ZERO,
        reserved: MicroUsd::ZERO,
        usage: arc_build::PipelineUsage::default(),
        summary: Box::new(BuildSummary::for_tests()),
    };
    let text = failure_text(&failure);
    assert!(
        text.ends_with(
            "\nanother build is using this store: wait for it to finish, or pass another \
             --store DIR"
        ),
        "{text}"
    );
}

/// D53 f / E1: the success lines escape the store path, the entry keys and the descriptions,
/// and cut long values.
#[test]
fn the_success_printer_escapes_and_cuts() {
    let evil = "a\\b\u{1b}[31m\u{9b}\u{2028}";
    let escaped = display_safe(evil);
    assert!(escaped.contains("\\u{1b}"), "{escaped}");
    let long = "z".repeat(1000);
    let mut out = Vec::new();
    write_outcome_lines(
        &PathBuf::from(format!("/s/{evil}")),
        &[format!("k{evil}"), long.clone()],
        &[format!("f{evil}")],
        2,
        MicroUsd(18_200),
        0,
        &mut out,
    )
    .unwrap();
    let out = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines.len(),
        7,
        "no drop line when nothing was dropped: {out}"
    );
    assert_eq!(lines[0], "cache built (paper §2.2.1)");
    assert_eq!(lines[1], format!("store: /s/{escaped}"));
    assert_eq!(lines[2], format!("entry key: k{escaped}"));
    assert!(
        lines[3].starts_with("entry key: zzz") && lines[3].ends_with(arc_build::CUT_MARKER),
        "{}",
        lines[3]
    );
    assert!(lines[3].len() < long.len());
    assert_eq!(lines[4], format!("function: f{escaped}"));
    assert_eq!(lines[5], "attempts: 2");
    assert_eq!(lines[6], "spent: $0.018200 (bundled prices)");
    assert!(
        !out.chars()
            .any(|c| (c.is_control() && c != '\n') || c == '\u{2028}')
    );
}

/// D68 b (09a R3): Stage 2 tuples dropped because they may hold a secret are counted on the
/// last line, a number and no text; nothing is printed when none were.
#[test]
fn the_success_printer_counts_dropped_tuples() {
    let mut out = Vec::new();
    let path = PathBuf::from("/s");
    write_outcome_lines(&path, &[], &[], 1, MicroUsd(0), 2, &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(
        out.lines().last(),
        Some("stage 2 tuples dropped (they may hold a secret): 2"),
        "{out}"
    );
}

/// A store path with a control character (U+001F splits `CARGO_ENCODED_RUSTFLAGS`) is refused,
/// escaped; a relative path is checked against the working directory.
#[test]
fn a_store_path_with_a_control_character_is_refused() {
    for evil in ["s\u{1f}t", "s\u{1b}t", "s\u{7f}t", "s\u{85}t", "s\nt"] {
        let e = check_store_path(&PathBuf::from(format!("/tmp/{evil}"))).unwrap_err();
        assert!(e.contains("contains a control character"), "{e}");
        assert!(!e.chars().any(char::is_control), "{e:?}");
        assert!(e.contains(&format!("/tmp/{}", display_safe(evil))), "{e}");
    }
    check_store_path(Path::new("/tmp/s\u{2028}t")).unwrap();
    check_store_path(Path::new("relative/store")).unwrap();
    let e = check_store_path(Path::new("rel\u{1f}")).unwrap_err();
    assert!(e.contains("store directory /"), "absolute: {e}");
}

/// Ending the run: a client still shared after the build is an internal error, not a panic; a
/// free client ends with nothing to report.
#[tokio::test(flavor = "multi_thread")]
async fn finishing_needs_the_only_handle_of_the_client() {
    let dir = private_tempdir();
    let client = Arc::new(LlmClient::replay(RoleConfigs::defaults(), dir.path()));
    let held = Arc::clone(&client);
    let e = finish(client).await.unwrap_err();
    assert!(
        e.starts_with("internal error: the model client is still in use"),
        "{e}"
    );
    finish(held).await.unwrap();
}

/// A recording error after the build: the cache was saved but the recording is incomplete
/// (or, after a failed build, both are reported), escaped.
#[test]
fn an_incomplete_recording_is_reported_after_the_build() {
    let e = LlmError::Record {
        errors: vec![arc_llm::replay::RecordError::Io {
            key: "k1".to_owned(),
            message: "disk full\u{1b}".to_owned(),
        }],
        report: None,
    };
    let error = finish_error(&e);
    assert_eq!(
        error,
        "the recording is incomplete: 1 fixture(s) not recorded: fixture k1: disk full\\u{1b}"
    );
    assert_eq!(
        unfinished(Ok(Path::new("/s\u{1b}")), &error),
        format!("the cache was saved in /s\\u{{1b}}, but {error}")
    );
    assert_eq!(
        unfinished(Err("build: failed"), &error),
        format!("build: failed\nalso: {error}")
    );
    let other = finish_error(&LlmError::Setup(SetupError::NoRuntime));
    assert!(other.starts_with("ending the run failed: "), "{other}");
}

/// `execute` ends the client after the build: with a second handle held, it reports that the
/// run could not be ended (here after a build that fails on its first, unscripted call).
#[tokio::test(flavor = "multi_thread")]
async fn execute_ends_the_client_after_the_build() {
    let dir = private_tempdir();
    let store = dir.path().join("store");
    let fake = Arc::new(FakeTransport::new());
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), fake));
    let held = Arc::clone(&client);
    let key = StoreKey::at(&dir.path().join("key/store.key")).unwrap();
    let inputs = Inputs {
        query: QUERY.to_owned(),
        transcript: TRANSCRIPT.to_owned(),
        golden: GOLDEN.to_owned(),
    };
    let mut out = Vec::new();
    let built = Built {
        client,
        embedder: fake_embedder(),
        identity: fake_identity(),
        key,
        function_build: warm_build_config(&store),
        summary: SummaryHandle::default(),
    };
    let e = execute(&build_args(false), &inputs, &store, built, &mut out)
        .await
        .unwrap_err();
    assert!(
        e.message
            .contains("\nalso: internal error: the model client is still in use"),
        "{e}"
    );
    drop(held);
}

/// A drop flag: set when the build future is dropped.
struct Dropped(Arc<AtomicBool>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn pending_build(flag: &Arc<AtomicBool>) -> impl Future<Output = Result<(), String>> + use<> {
    let guard = Dropped(Arc::clone(flag));
    async move {
        let _guard = guard;
        std::future::pending::<()>().await;
        Ok(())
    }
}

/// A stop drops the running build and returns the signal; a stop that is ready wins over a
/// build that is also done; without a stop the build's own result is returned. The real
/// signals are tested through the binary (`e2e_build_cli`), so this process never installs the
/// exit-on-second-signal handler.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_drops_the_build_and_returns_the_signal() {
    let flag = Arc::new(AtomicBool::new(false));
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        until_stopped(pending_build(&flag), async { "SIGINT" }),
    )
    .await
    .unwrap_or_else(|_| panic!("the stop did not end the build"));
    assert_eq!(result, Err("SIGINT"));
    assert!(flag.load(Ordering::SeqCst), "not dropped");
    let both = until_stopped(async { Ok::<(), String>(()) }, async { "SIGTERM" }).await;
    assert_eq!(both, Err("SIGTERM"));
    let result = until_stopped(
        async { Err::<(), _>("own".to_owned()) },
        std::future::pending(),
    )
    .await;
    assert_eq!(result, Ok(Err("own".to_owned())));
}

/// After an interrupt the store is looked at once the runtime has drained: a manifest the
/// build saved means the cache was saved (D46 e); none, or one that was there before, means the
/// build was stopped. Either way the exit code is 130.
#[test]
fn an_interrupt_reports_what_is_on_disk() {
    let dir = private_tempdir();
    let store = dir.path().join("s\u{1b}");
    std::fs::create_dir(&store).unwrap();
    let stopped = interrupted("SIGINT", &store, false);
    assert_eq!(
        stopped,
        RunError {
            message: "interrupted (SIGINT); the build was stopped and its new components \
                      removed"
                .to_owned(),
            code: 130,
        }
    );
    std::fs::write(store.join(MANIFEST_FILE), "{}").unwrap();
    let saved = interrupted("SIGTERM", &store, false);
    assert_eq!(saved.code, 130);
    assert_eq!(
        saved.message,
        format!(
            "interrupted (SIGTERM) after the cache was saved in {}",
            display_safe(&store.display().to_string())
        )
    );
    assert!(!saved.message.contains('\u{1b}'));
    assert_eq!(interrupted("SIGINT", &store, true), stopped);
}

/// A symlinked ancestor whose target holds a control character is refused too: arc-host builds
/// under the canonical path.
#[test]
fn a_store_behind_a_symlink_to_a_control_character_is_refused() {
    let dir = private_tempdir();
    let target = dir.path().join("a\u{1f}b");
    std::fs::create_dir(&target).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    for store in [link.join("s"), link.join("s/t"), link.clone()] {
        let e = check_store_path(&store).unwrap_err();
        assert!(
            e.starts_with("store directory (resolved) ")
                && e.contains("a\\u{1f}b")
                && e.contains("contains a control character"),
            "{e}"
        );
    }
    let plain = dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    std::os::unix::fs::symlink(&plain, dir.path().join("ok")).unwrap();
    check_store_path(&dir.path().join("ok/s/t")).unwrap();
}

/// Security L4: nothing after a missing component is resolved, so `missing/../link/store` would
/// pass the check and the driver would create the store inside `link`'s target. Any `..`
/// component is refused, escaped, before anything is created.
#[test]
fn a_store_path_with_a_parent_component_is_refused() {
    let dir = private_tempdir();
    let target = dir.path().join("x\u{1f}y");
    std::fs::create_dir(&target).unwrap();
    std::os::unix::fs::symlink(&target, dir.path().join("link")).unwrap();
    let store = dir.path().join("missing/../link/store2");
    let e = check_store_path(&store).unwrap_err();
    assert!(
        e.starts_with("store directory ") && e.contains("missing/../link/store2"),
        "{e}"
    );
    assert!(
        e.contains("`..`") && e.contains("pass another --store DIR"),
        "{e}"
    );
    assert!(!dir.path().join("missing").exists());
    let e = check_store_path(Path::new("a\u{1b}/../s")).unwrap_err();
    assert!(e.contains("a\\u{1b}/../s") && !e.contains('\u{1b}'), "{e}");
}

mod fixtures;
mod guards;

/// B10: a signal during the model load (a slow loader, a scripted signal sent while it loads)
/// exits 130 once the load returns, whether the load then succeeds or fails (Codex r1 M1: the
/// signal wins over the load's error): no container check, no client (no live variable read),
/// no key file, no store.
#[test]
fn b10_a_signal_during_the_model_load_exits_130_with_nothing_sent() {
    for load_fails in [false, true] {
        b10_case(load_fails);
    }
}

fn b10_case(load_fails: bool) {
    let dir = private_tempdir();
    for (name, text) in [("q", QUERY), ("t", TRANSCRIPT), ("g", GOLDEN)] {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    let args = BuildArgs {
        query: dir.path().join("q"),
        transcript: dir.path().join("t"),
        golden: dir.path().join("g"),
        store: Some(dir.path().join("store")),
        ..build_args(false)
    };
    let sender = std::sync::Mutex::new(None);
    let signals = || {
        let (tx, rx) = tokio::sync::oneshot::channel();
        *sender.lock().unwrap() = Some(tx);
        Ok(rx)
    };
    let loaded = std::cell::Cell::new(false);
    let slow = |a: &BuildArgs, s: &Path, l: &dyn Fn(&str) -> Option<String>| {
        // The signal arrives while the model loads; the load still finishes.
        let tx = sender.lock().unwrap().take().unwrap();
        tx.send("SIGINT").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        loaded.set(true);
        if load_fails {
            return Err("the weights do not match their pins".to_owned());
        }
        loads(a, s, l)
    };
    let asked = RefCell::new(Vec::new());
    let lookup = |k: &str| {
        asked.borrow_mut().push(k.to_owned());
        None
    };
    let keyed = std::cell::Cell::new(false);
    let key = || {
        keyed.set(true);
        Err("the key step ran".to_owned())
    };
    let check =
        |_: &FunctionBuildConfig, _: &ContainerJobs| -> Result<ContainerBuild, ContainerError> {
            // An error, not a panic: a broken order then fails the assertions below instead
            // of hanging `preflight`'s signal thread.
            Err(ContainerError::Engine(
                "the container environment was checked".into(),
            ))
        };
    let e = run_with_key(&args, &lookup, None, &key, &check, &signals, &slow).unwrap_err();
    assert!(loaded.get(), "the load was not cut short");
    assert_eq!(e.code, INTERRUPTED, "{load_fails}: {}", e.message);
    assert_eq!(
        e.message,
        "interrupted (SIGINT) while the embedder was set up; nothing was sent"
    );
    assert!(!keyed.get(), "the store key was created");
    assert!(!dir.path().join("store").exists());
    for live in ["ARC_LIVE", "ANTHROPIC_API_KEY", "ARC_BUDGET_USD"] {
        assert!(!asked.borrow().iter().any(|k| k == live), "{live} read");
    }
}

/// Codex r1 M6: every embedder setup failure says once, at the setup boundary, that nothing
/// was sent: a recorded one (no embeddings directory) and, with the real embedder, a refused
/// recording directory (inside the store), each through `run_with_key` with nothing created.
#[test]
fn every_embedder_setup_failure_says_nothing_was_sent() {
    let dir = private_tempdir();
    for (name, text) in [("q", QUERY), ("t", TRANSCRIPT), ("g", GOLDEN)] {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    let replay = dir.path().join("replay");
    std::fs::create_dir(&replay).unwrap();
    let base = BuildArgs {
        query: dir.path().join("q"),
        transcript: dir.path().join("t"),
        golden: dir.path().join("g"),
        store: Some(dir.path().join("store")),
        ..build_args(false)
    };
    let mut cases = vec![(
        BuildArgs {
            replay: Some(replay.clone()),
            embedder: crate::args::EmbedderSource::Recorded,
            ..base.clone()
        },
        "--embedder recorded: embeddings directory",
    )];
    if cfg!(all(
        feature = "gemma",
        not(all(target_arch = "aarch64", target_os = "linux"))
    )) {
        cases.push((
            BuildArgs {
                record_embeddings: Some(dir.path().join("store/records")),
                ..base.clone()
            },
            "is or is inside the store directory",
        ));
    }
    for (args, needle) in cases {
        let keyed = std::cell::Cell::new(false);
        let key = || {
            keyed.set(true);
            Err("the key step ran".to_owned())
        };
        let check = |_: &FunctionBuildConfig,
                     _: &ContainerJobs|
         -> Result<ContainerBuild, ContainerError> {
            Err(ContainerError::Engine("checked".into()))
        };
        let e = run_with_key(
            &args,
            &|_| None,
            None,
            &key,
            &check,
            &watch_signals,
            &embedder::setup,
        )
        .unwrap_err();
        assert_eq!(e.code, 1, "{}", e.message);
        assert!(e.message.contains(needle), "{needle}: {}", e.message);
        assert_eq!(
            e.message.matches("nothing was sent").count(),
            1,
            "{}",
            e.message
        );
        assert!(e.message.ends_with("; nothing was sent"), "{}", e.message);
        assert!(!keyed.get());
        assert!(!dir.path().join("store").exists());
    }
}

/// D66 A8: a saved cache exits 1 when ending the run or writing the outcome failed (whatever
/// its verdict), 3 when its verdict is `stop`, else 0.
#[test]
fn the_exit_status_follows_the_verdict_in_order() {
    assert_eq!(exit_code(false, true), 1);
    assert_eq!(exit_code(false, false), 1);
    assert_eq!(exit_code(true, true), STOPPED);
    assert_eq!(exit_code(true, false), 0);
    assert_eq!(STOPPED, 3);
}

/// D66 A8: the summary is printed only after a build that reached a model call (an attempt
/// started), with the stop advice when the verdict is `stop`.
#[test]
fn the_summary_is_printed_after_a_model_call_with_the_stop_advice() {
    let empty = BuildSummary::for_tests();
    assert_eq!(summary_text(&empty), None);
    let mut ran = empty;
    ran.attempts.push(arc_build::AttemptSummary::for_tests(1));
    let text = summary_text(&ran).unwrap();
    assert!(text.starts_with("build summary (D66):"), "{text}");
    assert!(text.contains("stop rule: continue"), "{text}");
    assert!(!text.contains(STOP_ADVICE), "{text}");
    ran.verdict = arc_build::StopVerdict::Stop {
        reasons: vec![arc_build::StopReason::FailingShare {
            failing: 2,
            counted: 3,
        }],
    };
    let text = summary_text(&ran).unwrap();
    assert!(text.contains("stop (2 of 3 function(s) failing)"), "{text}");
    assert!(text.ends_with(STOP_ADVICE), "{text}");
}

/// The source model's id in the saved manifest (after its first line, the signature).
fn manifest_source_model(store: &Path) -> String {
    let text = std::fs::read_to_string(store.join(MANIFEST_FILE)).unwrap();
    let (_, body) = text.split_once('\n').unwrap();
    let manifest: Value = serde_json::from_str(body).unwrap();
    manifest["provenance"]["models"]["source"]["model"]
        .as_str()
        .unwrap_or_else(|| panic!("no source model: {manifest}"))
        .to_owned()
}

/// M5/08g G3: `--source-model ID` is recorded in the provenance as given; without it, the
/// source model is `unknown` (D67 b).
#[tokio::test(flavor = "multi_thread")]
async fn build_source_model_is_recorded() {
    let replies = script(ROOT_LM_RS, None);
    for (flag, recorded) in [
        (
            Some("claude-opus-4-1:2025.08_x"),
            "claude-opus-4-1:2025.08_x",
        ),
        (None, "unknown"),
    ] {
        let dir = private_tempdir();
        let mut args = build_args(false);
        args.source_model = flag.map(str::to_owned);
        let (_fake, _out, result) = build_in(dir.path(), &args, &replies).await;
        result.unwrap_or_else(|e| panic!("{flag:?}: {e}"));
        assert_eq!(manifest_source_model(&dir.path().join("store")), recorded);
    }
}

/// D66 A8: a build that fails exits 1 even when its verdict is `stop` (a refused function:
/// 1 of 1 failing), and prints no outcome.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_build_exits_1_whatever_its_verdict() {
    let s = script(ROOT_LM_RS, None);
    let mut replies = s[..4].to_vec();
    replies.extend([
        "not json".to_owned(),
        "not json".to_owned(),
        "not json".to_owned(),
    ]);
    let (_fake, out, result) = build_with(&build_args(false), &replies).await;
    let e = result.unwrap_err();
    assert_eq!(e.code, 1, "{e}");
    assert!(out.is_empty(), "{out}");
}

/// D66 A8 (reviewer-tests M1): a saved cache whose verdict is `stop` (median 4 > 3) exits 3,
/// the outcome stays on stdout.
#[tokio::test(flavor = "multi_thread")]
async fn rt_execute_exits_3_for_a_saved_cache_whose_verdict_is_stop() {
    let s = script(ROOT_LM_RS, None);
    let no = json!({"pass": false, "critiques": ["again"]}).to_string();
    let mut replies = s[..5].to_vec();
    for _ in 0..3 {
        replies.push(no.clone());
        replies.push(s[4].clone());
    }
    replies.extend(s[5..].iter().cloned());
    let (_fake, out, result) = build_with(&build_args(false), &replies).await;
    let e = result.unwrap_err();
    assert_eq!(e.code, 3, "{e}");
    assert!(e.message.contains("the stop rule says stop"), "{e}");
    assert!(out.contains(&format!("function: {ROOT}")), "{out}");
}

/// M5/10b2 B5 (`build_print_tests_lines`): per function `function K: ID`, per case its input
/// and output lines, each value compact JSON escaped (D46 g) and cut at 1 KiB on a character
/// boundary with the cut marker, at most 32 cases then a count line; a case that may hold a
/// secret is withheld whole, scanned before it is cut or escaped.
#[test]
fn build_print_tests_lines() {
    use arc_build::{FunctionTests, TestCase};
    let long = "é".repeat(2000);
    let mut many: Vec<TestCase> = (0..33)
        .map(|i| TestCase::new(json!({"n": i}), json!({"out": i})))
        .collect();
    many[1] = TestCase::new(json!({"key": "x".repeat(1100) + "SECRET-TAIL"}), json!({}));
    let tests = [
        FunctionTests::new(
            "add".to_owned(),
            "add two numbers".to_owned(),
            vec![TestCase::new(
                json!({"a": "line\nbreak\u{1b}[31m"}),
                json!({"long": long}),
            )],
        ),
        FunctionTests::new("many".to_owned(), "many cases".to_owned(), many),
    ];
    let secret = |t: &str| t.contains("SECRET-TAIL");
    let mut out = Vec::new();
    write_tests(&tests, &secret, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "function 1: add");
    // serde_json's escapes, then D46 g's backslash escape.
    assert_eq!(
        lines[1],
        r#"  test 1 input: {"a":"line\\nbreak\\u001b[31m"}"#
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");
    let output = lines[2].strip_prefix("  test 1 output: ").unwrap();
    assert!(output.ends_with(arc_build::CUT_MARKER), "{output}");
    let kept = output.strip_suffix(arc_build::CUT_MARKER).unwrap();
    assert!(kept.len() <= 1024 && kept.len() > 1000, "{}", kept.len());
    assert!(kept.starts_with(r#"{"long":"éé"#), "{kept}");
    assert_eq!(lines[3], "function 2: many");
    assert_eq!(lines[4], r#"  test 1 input: {"n":0}"#);
    assert_eq!(lines[5], r#"  test 1 output: {"out":0}"#);
    // The secret is past the cut: the whole case is scanned, so it is withheld anyway.
    assert_eq!(lines[6], "  test 2: withheld (secret marker)");
    assert!(!text.contains("xxxx"), "{text}");
    assert_eq!(lines[7], r#"  test 3 input: {"n":2}"#);
    let last = lines
        .iter()
        .rposition(|l| l.starts_with("  test 32 "))
        .unwrap();
    assert_eq!(lines[last], r#"  test 32 output: {"out":31}"#);
    assert_eq!(lines[last + 1], "  more tests not shown: 1");
    assert_eq!(lines.len(), last + 2);
}

/// The one-function script with every J verdict given twice (a committee of 2, D38).
fn committee_script() -> Vec<String> {
    let mut replies = Vec::new();
    for r in script(ROOT_LM_RS, None) {
        if r == PASS {
            replies.push(PASS.to_owned());
        }
        replies.push(r);
    }
    replies
}

/// M5/10b2 B5: the test lines follow the outcome, only with `--print-tests` and only for a
/// saved cache (also one the stop rule says stop for, exit 3); a failed build prints none.
#[tokio::test(flavor = "multi_thread")]
async fn print_tests_follow_the_outcome_of_a_saved_cache_only() {
    let mut args = build_args(false);
    args.print_tests = true;
    let replies = script(ROOT_LM_RS, None);
    let (_fake, out, result) = build_with(&args, &replies).await;
    result.unwrap_or_else(|e| panic!("{e}"));
    let lines: Vec<&str> = out.lines().collect();
    let at = lines
        .iter()
        .position(|l| *l == "function 1: total")
        .unwrap();
    assert!(
        lines[..at].iter().any(|l| l.starts_with("attempts: ")),
        "{out}"
    );
    let input: Value =
        serde_json::from_str(lines[at + 1].strip_prefix("  test 1 input: ").unwrap()).unwrap();
    assert_eq!(input, json!({MORNING: 24, FRACTION: 0.5}));
    let output: Value =
        serde_json::from_str(lines[at + 2].strip_prefix("  test 1 output: ").unwrap()).unwrap();
    // The value J accepted, not only its name (Codex r1 #7).
    assert_eq!(output, json!({TOTAL: 36.0}));
    assert_eq!(lines.len(), at + 3, "{out}");
    // Without the flag: no test line.
    let (_fake, out, result) = build_with(&build_args(false), &replies).await;
    result.unwrap();
    assert!(!out.contains("test 1"), "{out}");
    // A failed build prints nothing on stdout.
    let mut failing = replies[..4].to_vec();
    failing.extend(["not json", "not json", "not json"].map(str::to_owned));
    let (_fake, out, result) = build_with(&args, &failing).await;
    assert_eq!(result.unwrap_err().code, 1);
    assert!(out.is_empty(), "{out}");
    // A saved cache whose verdict is stop (exit 3) still prints them.
    let no = json!({"pass": false, "critiques": ["again"]}).to_string();
    let mut stop = replies[..5].to_vec();
    for _ in 0..3 {
        stop.push(no.clone());
        stop.push(replies[4].clone());
    }
    stop.extend(replies[5..].iter().cloned());
    let (_fake, out, result) = build_with(&args, &stop).await;
    assert_eq!(result.unwrap_err().code, 3);
    assert!(out.contains("function 1: total\n  test 1 input: "), "{out}");
}

/// M5/10b2 B9 (`build_judge_committee`): `--judge-committee 2` reaches the build's
/// `judge_committee_size`: every check asks two J members (the doubled script is consumed
/// whole and the build saves), where a committee of 1 asks one.
#[tokio::test(flavor = "multi_thread")]
async fn build_judge_committee() {
    let mut args = build_args(false);
    args.judge_committee = 2;
    let replies = committee_script();
    let (fake, out, result) = build_with(&args, &replies).await;
    result.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(fake.calls(), replies.len());
    assert!(out.contains(&format!("function: {ROOT}")), "{out}");
    let single = script(ROOT_LM_RS, None);
    let (fake, _, result) = build_with(&build_args(false), &single).await;
    result.unwrap();
    assert_eq!(fake.calls(), single.len());
    assert_eq!(replies.len(), single.len() + 2);
}

/// B5: exactly 32 cases print all 32 and no count line.
#[test]
fn print_tests_exactly_32_cases_has_no_count_line() {
    use arc_build::{FunctionTests, TestCase};
    let mut cases = Vec::new();
    for i in 0..32 {
        cases.push(TestCase::new(Value::from(i), Value::from(i)));
    }
    let tests = [FunctionTests::new("f".to_owned(), "f".to_owned(), cases)];
    let never = |t: &str| t.is_empty() && t.len() > 1;
    let mut out = Vec::new();
    write_tests(&tests, &never, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 1 + 2 * 32, "{text}");
    assert!(!text.contains("more tests not shown"), "{text}");
}

/// M5/10b2 (rust r1 m1/m2): `settle` keeps the run's error and adds the ending's after
/// `also:` when both failed; an ending error after a good run is worded by the caller.
#[test]
fn settle_reports_both_errors() {
    let words = |e: &str| format!("after: {e}");
    assert_eq!(settle(Ok::<_, String>(1), Ok(()), words), Ok(1));
    assert_eq!(
        settle(Ok::<u8, _>(1), Err("rec".to_owned()), words),
        Err("after: rec".to_owned())
    );
    assert_eq!(
        settle(Err::<u8, _>("run".to_owned()), Ok(()), words),
        Err("run".to_owned())
    );
    assert_eq!(
        settle(Err::<u8, _>("run".to_owned()), Err("rec".to_owned()), words),
        Err("run\nalso: rec".to_owned())
    );
}

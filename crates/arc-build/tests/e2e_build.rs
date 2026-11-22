//! End to end (M4/06a, X1): `build_cache` rebuilds the GSM8K cache of `guests/gsm8k/` on
//! scripted B, J and T fakes (§2.2.1 Phases 1–5, root validation, registration), saves it into a
//! 0700 temp store signed with a test key (`StoreKey::at`, no real `store.key`), and serves it
//! from disk in a fresh environment: the original query and a reworded variant with other
//! numbers are matched against the loaded entry points and the root runs on their parameters
//! (§2.2.2 IS1, IS3–IS4; IS2's extraction is scripted, as T would answer).
//!
//! No network and no model: fake clients, `FakeEmbedder`, the template's crates pre-fetched by
//! `scripts/gate`. Candidates are built for real with `build_component` (offline, source gate).

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_build::{BuildEnv, CacheStore, LoadEnv, RootTexts, StoreKey, build_cache};
use arc_core::{Context, ContextConfig, Outputs};
use arc_embed::{Embedder, FakeEmbedder};
use arc_host::{Executor, FunctionBuildConfig, HostConfig, SourceGate};
use arc_llm::{FakeTransport, LlmClient, RoleConfigs};
use serde_json::{Value, json};

const ADD_RS: &str = include_str!("../../../guests/gsm8k/add.rs");
const MULTIPLY_RS: &str = include_str!("../../../guests/gsm8k/multiply.rs");
const ENTRY_RS: &str = include_str!("../../../guests/gsm8k/entry.rs");

const ROOT: &str =
    "compute the total picked when the afternoon amount is a fraction of the morning amount";
const MORNING: &str = "apples picked in the morning";
const FRACTION: &str = "fraction picked in the afternoon relative to the morning";
const TOTAL: &str = "total apples picked";
const QUERY: &str = "Maya picks 24 apples in the morning and 0.5 times as many in the \
                     afternoon. How many apples does she pick in total?";
const TEMPLATE: &str = "Maya picks {{1}} apples in the morning and {{2}} times as many in the \
                        afternoon. How many apples does she pick in total?";
/// A rewording with other numbers: 40 + 40 × 0.25 = 50.
const VARIANT: &str = "Maya picks 40 apples in the morning and 0.25 times as many in the \
                       afternoon. How many apples does she pick in total?";
const TRANSCRIPT: &str = "In the afternoon she picks 24 * 0.5 = 12 apples. In total she picks \
                          24 + 12 = 36 apples. The answer is 36.";
const GOLDEN: &str = "36";
const DIM: usize = 256;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .filter(|h| !h.is_empty())
        .map_or_else(
            || Path::new(&std::env::var_os("HOME").unwrap()).join(".cargo"),
            PathBuf::from,
        )
}

/// A temp directory only its owner can use, whatever the umask.
fn private_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    builder.tempdir().unwrap()
}

/// One reply of a fake client (100 input, 50 output tokens).
fn reply(text: &str) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": [{"type": "text", "text": text}], "stop_reason": "end_turn",
        "usage": {"input_tokens": 100, "output_tokens": 50},
    })
    .to_string()
}

fn function(
    id: &str,
    description: &str,
    inputs: &[&str],
    outputs: &[&str],
    calls: &[&str],
) -> Value {
    json!({"id": id, "description": description, "inputs": inputs, "outputs": outputs,
           "calls": calls})
}

/// B's replies: Phases 1–4 and the three sources, bottom-up; then T's extractions.
fn models_script() -> Vec<String> {
    let param = |description: &str, value: Value, example: &str| {
        json!({"description": description, "value": value, "format_example": example,
               "valid_range": "a non-negative number"})
    };
    vec![
        json!({"input": QUERY, "expected_output": GOLDEN}).to_string(),
        json!({"operations": [{"id": "o1", "description": "add the morning and afternoon apples",
                               "inputs": [MORNING, FRACTION], "children": [], "reusable": false}]})
        .to_string(),
        json!({"template": TEMPLATE,
               "parameters": [param(MORNING, json!(24), "3"), param(FRACTION, json!(0.5), "0.5")]})
        .to_string(),
        json!({
            "functions": [
                function("total", ROOT, &[MORNING, FRACTION], &[TOTAL], &["multiply", "add"]),
                function("multiply", "multiply a quantity by a fraction",
                         &["quantity to multiply", "fraction to multiply by"], &["the product"], &[]),
                function("add", "add two quantities",
                         &["first quantity to add", "second quantity to add"], &["the sum"], &[]),
            ],
            "order": ["multiply", "add", "total"], "root": "total",
        })
        .to_string(),
        json!({"source": MULTIPLY_RS,
               "test_inputs": {"quantity to multiply": 24, "fraction to multiply by": 0.5}})
        .to_string(),
        json!({"source": ADD_RS,
               "test_inputs": {"first quantity to add": 3, "second quantity to add": 4}})
        .to_string(),
        json!({"source": ENTRY_RS}).to_string(),
        json!({"parameters": {MORNING: 24, FRACTION: 0.5}}).to_string(),
        json!({"parameters": {MORNING: 24, FRACTION: 0.5}}).to_string(),
    ]
}

/// Shares the function-build directories of the other build tests, so dependencies stay warm.
fn build_config(store: &Path) -> FunctionBuildConfig {
    let root = workspace_root();
    let mut config = FunctionBuildConfig::new(store);
    config.target_dir = root.join("target/guests-fn");
    config.work_dir = root.join("target/guests-fn-work");
    config.registry_source = cargo_home();
    config
}

#[tokio::test(flavor = "multi_thread")]
async fn rebuilds_gsm8k_and_serves_it_from_disk() {
    let dir = private_tempdir();
    let store = dir.path().join("store");
    let key_path = dir.path().join("key/store.key");
    let (models, judge) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    for r in models_script() {
        models.push_raw(reply(&r));
    }
    for _ in 0..6 {
        judge.push_raw(reply(r#"{"pass": true, "critiques": []}"#));
    }
    let client = |fake: &Arc<FakeTransport>| {
        Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(fake)))
    };
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(DIM).unwrap());
    let mut env = BuildEnv::new(
        client(&models),
        client(&judge),
        Arc::clone(&embedder),
        build_config(&store),
    );
    env.builder.extraction_round_trips = 2;
    let texts = RootTexts {
        query: QUERY,
        transcript: TRANSCRIPT,
        golden: GOLDEN,
    };
    let key = StoreKey::at(&key_path).unwrap();
    let outcome = build_cache(texts, &store, key, &env)
        .await
        .unwrap_or_else(|e| panic!("build failed: {e}"));
    assert_eq!((models.calls(), judge.calls()), (9, 6));
    assert_eq!(outcome.attempts, 1);
    assert_eq!(outcome.functions.len(), 3);
    assert!(outcome.spent.0 > 0);

    // Serve from disk, in a fresh environment (new executor, embedder and key handle).
    let host = HostConfig::default();
    let executor = Arc::new(Executor::new(&host).unwrap());
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(DIM).unwrap());
    let load_env = LoadEnv {
        executor: Arc::clone(&executor),
        gate: Arc::new(SourceGate::default()),
        config: Arc::new(env.builder.clone()),
        embedder: Arc::clone(&embedder),
        entry_min_score: 0.5,
    };
    let store_handle = CacheStore::new(&store, StoreKey::at(&key_path).unwrap());
    let loaded = tokio::task::spawn_blocking(move || store_handle.load(&load_env))
        .await
        .unwrap()
        .unwrap();

    // IS1: both the original query and the reworded variant resolve to the root's record.
    // IS2 (as T would extract): the variant's parameters. IS3–IS4: run the root on them.
    let cases = [
        (QUERY, 24.0, 0.5, json!(36)),
        (VARIANT, 40.0, 0.25, json!(50)),
    ];
    for (query, morning, fraction, expected) in cases {
        let entries = loaded.entry_points.registry();
        let hit = entries
            .resolve(query)
            .unwrap()
            .unwrap_or_else(|| panic!("no entry for {query}"));
        let record = Arc::clone(hit.item);
        assert_eq!(record.root, ROOT);
        let names: Vec<&str> = record
            .parameters
            .iter()
            .map(|p| p.description.as_str())
            .collect();
        assert_eq!(names, [MORNING, FRACTION]);
        let module = Arc::clone(loaded.library.registry().get_exact(&record.root).unwrap());
        let registry = Arc::clone(loaded.library.registry());
        let (exec, embedder) = (Arc::clone(&executor), Arc::clone(&embedder));
        let payload: Outputs = [
            (MORNING.to_owned(), json!(morning)),
            (FRACTION.to_owned(), json!(fraction)),
        ]
        .into_iter()
        .collect();
        let invocation = tokio::task::spawn_blocking(move || {
            let mut ctx = Context::new(embedder, ContextConfig::default()).unwrap();
            exec.invoke(&mut ctx, &registry, &module, &payload)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(invocation.outputs.get(TOTAL), Some(&expected), "{query}");
        assert!(
            invocation.narration.len() >= 3,
            "{:?}",
            invocation.narration
        );
    }
}

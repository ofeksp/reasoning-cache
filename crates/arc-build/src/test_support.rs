//! Fixtures shared by more than one of this crate's test suites: scripted replies and request
//! readers, the gsm8k guest sources and their seed analysis, the memoised real build, the
//! builder/judge/host constructors, priced replies and an embedder that fails on one text.
//! Fixtures one suite uses stay in that suite.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use arc_core::Value;
use arc_embed::{EmbedError, Embedder, Embedding, FakeEmbedder};
use arc_host::function_build::{component_file_name, publish_component};
use arc_host::{
    BuiltComponent, CacheModule, ComponentDigest, Executor, FunctionBuildConfig, HostConfig,
    HostError, SourceGate, build_component,
};
use arc_llm::wire::{InputBlock, MessageRole, MessagesRequest};
use arc_llm::{BudgetConfig, BudgetGuard, FakeTransport, LlmClient, MicroUsd, RoleConfigs};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use crate::artifacts::{
    Analysis, Contract, Contracts, Decomposition, Isolation, Kind, Operation, Parameter,
    Parameters, Plan, PlannedFunction, Shape,
};
use crate::config::Granularity;
use crate::cost::BuildBudget;
use crate::implement::HostEnv;
use crate::library::{FunctionLibrary, LibraryEntry};
use crate::phases::Builder;
use crate::root::RootTexts;
use crate::{BuilderConfig, Judge, prompts};

// ---- scripted replies and request readers ----

/// A message reply with `text` that used 100 input and `output` output tokens on Opus 5.5.
fn reply(text: &str, stop: &str, output: u64) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": [{"type": "text", "text": text}], "stop_reason": stop,
        "usage": {"input_tokens": 100, "output_tokens": output},
    })
    .to_string()
}

pub(crate) fn body(text: &str, stop: &str) -> String {
    reply(text, stop, 50)
}

pub(crate) fn fenced(json: &str) -> String {
    format!("Here is the artifact.\n\n```json\n{json}\n```\n\nDone.")
}

pub(crate) fn script(fake: &FakeTransport, replies: &[&str]) {
    for r in replies {
        fake.push_raw(body(r, "end_turn"));
    }
}

/// A paid client over `fake`: its budget guard has a run cap of `run_cap` micro-dollars and keeps
/// its ledger (and so its run id) in `dir`.
pub(crate) fn paid_client(
    fake: &Arc<FakeTransport>,
    dir: &tempfile::TempDir,
    run_cap: u64,
) -> LlmClient {
    let ledger_path = dir.path().join("ledger.jsonl");
    let config = BudgetConfig {
        run_cap: MicroUsd(run_cap),
        monthly_cap: MicroUsd(100_000_000),
        run_id: format!("arc-build-test:{}", ledger_path.display()),
        ledger_path,
        lock_timeout: Duration::from_secs(5),
    };
    let guard = BudgetGuard::for_tests(config).unwrap();
    LlmClient::fake_paid(RoleConfigs::defaults(), Arc::clone(fake), guard)
}

/// A fresh build budget with `cfg`'s cap.
pub(crate) fn budget(cfg: &BuilderConfig) -> Arc<BuildBudget> {
    Arc::new(BuildBudget::new(cfg).unwrap())
}

pub(crate) fn texts(req: &MessagesRequest) -> Vec<(MessageRole, String)> {
    req.messages
        .iter()
        .map(|m| {
            let text = m
                .content
                .iter()
                .filter_map(|b| match b {
                    InputBlock::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            (m.role, text)
        })
        .collect()
}

pub(crate) fn system_text(req: &MessagesRequest) -> String {
    req.system
        .iter()
        .flatten()
        .map(|b| {
            serde_json::to_value(b).unwrap()["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

/// A temporary directory only its owner can use (0700 on unix), whatever the umask: the
/// budget guard refuses a group- or world-writable ledger directory (`UnsafeLedger`).
pub(crate) fn private_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    builder.tempdir().unwrap()
}

/// The text between the data markers of the (only) user message; asserts it is delimited.
pub(crate) fn data_section(user: &str) -> &str {
    assert_eq!(user.matches(prompts::DATA_OPEN).count(), 1, "{user}");
    assert_eq!(user.matches(prompts::DATA_CLOSE).count(), 1, "{user}");
    let start = user.find(prompts::DATA_OPEN).unwrap() + prompts::DATA_OPEN.len();
    let end = user.find(prompts::DATA_CLOSE).unwrap();
    assert!(start <= end);
    &user[start..end]
}

/// The problems a re-ask user turn lists in its data section (D57 c): the section's one JSON
/// object, `{"problems": [...]}`.
pub(crate) fn reask_problems(user: &str) -> Vec<String> {
    let data: Value = serde_json::from_str(data_section(user).trim()).unwrap();
    let map = data.as_object().unwrap();
    assert_eq!(map.len(), 1, "{data}");
    serde_json::from_value(map["problems"].clone()).unwrap()
}

/// Mixed text for the escaped-size boundary tests (X1): `<` (six bytes as sent), `"` and `\`
/// (two each), a control character (six), a two-byte character and a plain one.
pub(crate) const MIXED: &str = "<\"\\\u{1}\u{e9}x";

// ---- the gsm8k guests and the memoised real build ----

pub(crate) const ADD_RS: &str = include_str!("../../../guests/gsm8k/add.rs");
pub(crate) const MULTIPLY_RS: &str = include_str!("../../../guests/gsm8k/multiply.rs");
pub(crate) const ENTRY_RS: &str = include_str!("../../../guests/gsm8k/entry.rs");

/// `source` with `from` replaced by `to`. `from` must occur exactly once, so a patch can never
/// silently leave the source as it was (or change more than the one place it names).
#[track_caller]
pub(crate) fn patched(source: &str, from: &str, to: &str) -> String {
    assert_ne!(from, to, "a patch must change the source");
    let n = source.matches(from).count();
    assert_eq!(n, 1, "{from:?} occurs {n} times in the source, not once");
    source.replacen(from, to, 1)
}

pub(crate) const ROOT_DESC: &str =
    "compute the total picked when the afternoon amount is a fraction of the morning amount";
pub(crate) const MULTIPLY_DESC: &str = "multiply a quantity by a fraction";
pub(crate) const ADD_DESC: &str = "add two quantities";
pub(crate) const MORNING: &str = "apples picked in the morning";
pub(crate) const FRACTION: &str = "fraction picked in the afternoon relative to the morning";
pub(crate) const FIRST: &str = "first quantity to add";
pub(crate) const SECOND: &str = "second quantity to add";
pub(crate) const TRANSCRIPT: &str =
    "TRANSCRIPT-SENTINEL: 24 * 0.5 = 12; 24 + 12 = 36. The answer is 36.";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Built components are cached by source under a directory named after everything else that
/// goes into a build (template, SDK, WIT, `rustc -V`, the default build options), so a stale
/// component is never reused.
pub(crate) fn cache_dir() -> PathBuf {
    static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let key = KEY.get_or_init(|| {
        let mut h = Sha256::new();
        for part in [
            include_str!("../../../guests/template/Cargo.toml"),
            include_str!("../../../guests/template/Cargo.lock"),
            include_str!("../../../guests/template/src/lib.rs"),
            include_str!("../../../guests/arc-guest/Cargo.toml"),
            include_str!("../../../guests/arc-guest/src/lib.rs"),
            include_str!("../../../wit/arc-cache.wit"),
        ] {
            h.update(part.as_bytes());
        }
        let rustc = std::process::Command::new("rustc")
            .arg("-V")
            .output()
            .unwrap();
        h.update(&rustc.stdout);
        let options = FunctionBuildConfig::new(Path::new("/")).build;
        h.update(format!("{options:?}").as_bytes());
        hex::encode(h.finalize())
    });
    workspace_root()
        .join("target/arc-build-fn")
        .join(&key[..16])
}

pub(crate) fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .filter(|h| !h.is_empty())
        .map_or_else(
            || Path::new(&std::env::var_os("HOME").unwrap()).join(".cargo"),
            PathBuf::from,
        )
}

/// Shares `arc-host`'s function-build directories, so the template's dependencies stay warm
/// (the `function-build` nextest group serialises these builds). `target_per_source` off
/// (tooling/03, B3): with the production default (on, D40) every memo miss compiled the guest
/// dependencies from scratch in a fresh per-source target. The default stays covered by
/// `arc-host`'s `tests::per_source` and `tests::limits` tests and by this crate's probe tests.
pub(crate) fn build_config() -> FunctionBuildConfig {
    let root = workspace_root();
    let mut config = FunctionBuildConfig::new(&cache_dir());
    config.target_dir = root.join("target/guests-fn");
    config.work_dir = root.join("target/guests-fn-work");
    config.target_per_source = false;
    config.registry_source = cargo_home();
    config
}

/// `<cache>/<sha256 of source>.wasm`, where `build_function` writes a source's component.
pub(crate) fn wasm_path(cache: &Path, source: &str) -> PathBuf {
    cache.join(component_file_name(source))
}

/// The real build into the shared [`cache_dir`], skipped when this exact source was already
/// built there (same gate check first). Like `build_component` (D60 d), nothing is written into
/// `cache` (each test's own directory): the returned component's path is `cache`'s name for it
/// and its bytes are the shared file's.
pub(crate) fn memo_build(
    source: &str,
    gate: &SourceGate,
    cache: &Path,
    config: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    gate.check(source).map_err(HostError::SourceRejected)?;
    let shared = wasm_path(&cache_dir(), source);
    let mut parent = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(parent.recursive(true), 0o700);
    parent.create(cache_dir()).unwrap();
    // M4/07b L2: one process builds a source while the others wait for its result. Without
    // this lock every test process that finds the shared file missing builds the same source
    // itself, all queued on the build directories' D35 `flock`: on a cold cache ten store
    // tests built the same four sources ten times, and a `function-build` test behind them
    // (`driver::tests::d1_…`) waited past its 180 s watchdog. Released when `_lock` drops
    // (or the process dies). The `<sha>.lock` file stays beside each memoised component; it
    // never ends in `.wasm`, so nothing that lists components counts it.
    let _lock = {
        let path = shared.with_extension("lock");
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(false).write(true);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(path).unwrap();
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive).unwrap();
        file
    };
    if !shared.is_file() {
        // Guest builds are not byte-reproducible: publish without replacing (D60 d). Under the
        // memo lock only one process builds each source; the no-replace publication still
        // keeps the shared bytes fixed if a writer that skips this lock (or a crashed earlier
        // run) got there first.
        let built = build_component(source, gate, &cache_dir(), config)?;
        match publish_component(&cache_dir(), source, &built.bytes) {
            Ok(_) | Err(HostError::ComponentConflict { .. }) => {}
            Err(e) => panic!("{e}"),
        }
    }
    let mut built = component_at(shared);
    built.path = wasm_path(cache, source);
    Ok(built)
}

/// What `build_component` returns for the component at `path`.
pub(crate) fn component_at(path: PathBuf) -> BuiltComponent {
    let bytes = std::fs::read(&path).unwrap();
    let digest = ComponentDigest(Sha256::digest(&bytes).into());
    BuiltComponent {
        path,
        digest,
        bytes,
    }
}

pub(crate) fn built(exec: &Executor, source: &str) -> (PathBuf, Arc<CacheModule>) {
    let built = memo_build(
        source,
        &SourceGate::default(),
        &cache_dir(),
        &build_config(),
    )
    .unwrap();
    let module = CacheModule::compile(exec.engine(), &built.bytes).unwrap();
    (built.path, Arc::new(module))
}

/// A function already in the library: description, source, inputs, outputs.
pub(crate) type Existing<'a> = (&'a str, &'a str, &'a [&'a str], &'a [&'a str]);

/// A host environment plus what goes into the fresh library of each call.
pub(crate) struct Env {
    pub(crate) host: HostEnv,
    /// The embedder of `host` and of each fresh library.
    embedder: Arc<dyn Embedder>,
    /// The host's cache directory (this test's own).
    pub(crate) cache: tempfile::TempDir,
    registry_host: HostConfig,
    pub(crate) existing: Vec<(String, Arc<CacheModule>, LibraryEntry)>,
}

impl Env {
    /// A fresh library holding the environment's existing functions.
    pub(crate) fn library(&self) -> FunctionLibrary {
        let embedder = Arc::clone(&self.embedder);
        let mut library = FunctionLibrary::new(embedder, &self.registry_host).unwrap();
        for (desc, module, entry) in &self.existing {
            library.insert(desc, Arc::clone(module), entry.clone());
        }
        library
    }
}

impl std::ops::Deref for Env {
    type Target = HostEnv;
    fn deref(&self) -> &HostEnv {
        &self.host
    }
}

impl std::ops::DerefMut for Env {
    fn deref_mut(&mut self) -> &mut HostEnv {
        &mut self.host
    }
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// An environment with `callees` (description, source) in the library, with their planned
/// inputs and outputs.
pub(crate) fn env_with(
    host: &HostConfig,
    registry_host: &HostConfig,
    callees: &[(&str, &str)],
) -> Env {
    let plan = analysis().plan;
    let io: Vec<(Vec<&str>, Vec<&str>)> = callees
        .iter()
        .map(|(desc, _)| {
            let f = plan.functions.iter().find(|f| f.description == *desc);
            f.map_or((vec![], vec![]), |f| (strs(&f.inputs), strs(&f.outputs)))
        })
        .collect();
    let existing: Vec<Existing> = callees
        .iter()
        .zip(&io)
        .map(|((d, s), (i, o))| (*d, *s, i.as_slice(), o.as_slice()))
        .collect();
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(256).unwrap());
    env_full(host, registry_host, embedder, &existing)
}

/// An environment over `embedder` with `existing` functions in the library.
pub(crate) fn env_full(
    host: &HostConfig,
    registry_host: &HostConfig,
    embedder: Arc<dyn Embedder>,
    existing: &[Existing],
) -> Env {
    let none: Arc<dyn arc_host::Primitives> = Arc::new(arc_host::NoPrimitives);
    env_primitives(host, registry_host, embedder, existing, none)
}

/// [`env_full`] whose executor dispatches with `primitives`.
pub(crate) fn env_primitives(
    host: &HostConfig,
    registry_host: &HostConfig,
    embedder: Arc<dyn Embedder>,
    existing: &[Existing],
    primitives: Arc<dyn arc_host::Primitives>,
) -> Env {
    let exec = Arc::new(Executor::with_primitives(host, primitives).unwrap());
    let existing = existing
        .iter()
        .map(|(desc, source, inputs, outputs)| {
            let (component, module) = built(&exec, source);
            let strings = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
            let entry = LibraryEntry {
                source: (*source).to_owned(),
                inputs: strings(inputs),
                outputs: strings(outputs),
                component,
                digest: module.digest(),
            };
            ((*desc).to_owned(), module, entry)
        })
        .collect();
    let cache = private_tempdir();
    let host = HostEnv::new(
        exec,
        Arc::clone(&embedder),
        SourceGate::default(),
        build_config(),
        cache.path().to_owned(),
    )
    .metered(None, memo_build);
    Env {
        host,
        embedder,
        cache,
        registry_host: registry_host.clone(),
        existing,
    }
}

fn planned(
    id: &str,
    desc: &str,
    inputs: &[&str],
    outputs: &[&str],
    calls: &[&str],
) -> PlannedFunction {
    let strings = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
    PlannedFunction {
        id: id.into(),
        description: desc.into(),
        inputs: strings(inputs),
        outputs: strings(outputs),
        calls: strings(calls),
    }
}

/// The seed analysis's contracts (D67 a): the morning apples a non-negative integer, the
/// fraction a non-negative number, the answer a non-negative number; no conditions.
pub(crate) fn seed_contracts() -> Contracts {
    let contract = |kind| Contract {
        kind,
        shape: Shape::Scalar,
        min: Some(0.into()),
        max: None,
    };
    Contracts {
        parameters: vec![contract(Kind::Integer), contract(Kind::Number)],
        answer: contract(Kind::Number),
        conditions: vec![],
        other_conditions: false,
    }
}

/// The contract fields of a scalar or collection `value` as a test reply writes them: kind
/// from the first leaf (a whole number is an integer), shape from the nesting, no bounds.
fn contract_of(value: &Value) -> Value {
    let (shape, leaf) = match value {
        Value::Array(rows) if rows.first().is_some_and(Value::is_array) => ("table", &rows[0][0]),
        Value::Array(items) if items.first().is_some_and(Value::is_object) => {
            ("record", &items[0]["value"])
        }
        Value::Array(items) => ("list", items.first().unwrap_or(&Value::Null)),
        leaf => ("scalar", leaf),
    };
    let kind = match leaf {
        Value::Number(n) if n.as_i64().is_some() => "integer",
        Value::Number(_) => "number",
        Value::Bool(_) => "boolean",
        _ => "text",
    };
    json!({"kind": kind, "shape": shape, "min": null, "max": null})
}

/// A Phase 3 test reply `reply` (template and parameters as before D67 a) completed with D67
/// a's fields where it lacks them: each parameter's contract from its value
/// ([`contract_of`]), a number answer with no bounds, no conditions.
pub(crate) fn typed_reply(mut reply: Value) -> String {
    if let Some(params) = reply["parameters"].as_array_mut() {
        for p in params {
            let contract = contract_of(&p["value"]);
            for (k, v) in contract.as_object().into_iter().flatten() {
                if p.get(k).is_none() {
                    p[k] = v.clone();
                }
            }
        }
    }
    let defaults = json!({
        "answer": {"kind": "number", "shape": "scalar", "min": null, "max": null},
        "conditions": [], "other_conditions": false,
    });
    for (k, v) in defaults.as_object().into_iter().flatten() {
        if reply.get(k).is_none() {
            reply[k] = v.clone();
        }
    }
    reply.to_string()
}

/// `a`'s Phase 3 as B writes it (D67 a): each parameter with its contract's fields, then the
/// answer, the conditions (slot names) and `other_conditions`.
pub(crate) fn parameters_reply(a: &Analysis) -> String {
    let c = &a.contracts;
    let parameters: Vec<Value> = (a.parameters.parameters.iter().zip(&c.parameters))
        .map(|(p, k)| {
            let mut v = serde_json::to_value(p).unwrap();
            let k = serde_json::to_value(k).unwrap();
            v.as_object_mut()
                .unwrap()
                .extend(k.as_object().unwrap().clone());
            v
        })
        .collect();
    let conditions: Vec<Value> = (c.conditions.iter())
        .map(|k| json!({"name": k.relation.name(), "first": k.first, "second": k.second}))
        .collect();
    json!({"template": a.parameters.template, "parameters": parameters, "answer": c.answer,
           "conditions": conditions, "other_conditions": c.other_conditions})
    .to_string()
}

pub(crate) fn analysis() -> Analysis {
    let param = |description: &str, value: Value| Parameter {
        description: description.into(),
        value,
        format_example: "3".into(),
        valid_range: "a non-negative number".into(),
    };
    Analysis {
        isolation: Isolation {
            input: "Maya picks apples.".into(),
            expected_output: "36".into(),
        },
        decomposition: Decomposition {
            operations: vec![Operation {
                id: "o1".into(),
                description: "add the apples".into(),
                inputs: vec![MORNING.into()],
                children: vec![],
                reusable: false,
            }],
        },
        parameters: Parameters {
            // [`QUERY`] with its values replaced by their slots (D68 d: it gives the query back).
            template: "QUERY-SENTINEL Maya picks {{1}} apples in the morning and {{2}} times as many in the \
                       afternoon. How many apples does she pick?"
                .into(),
            parameters: vec![param(MORNING, json!(24)), param(FRACTION, json!(0.5))],
        },
        contracts: seed_contracts(),
        plan: Plan {
            functions: vec![
                planned(
                    "total",
                    ROOT_DESC,
                    &[MORNING, FRACTION],
                    &["total apples picked"],
                    &["multiply", "add"],
                ),
                planned(
                    "multiply",
                    MULTIPLY_DESC,
                    &["quantity to multiply", "fraction to multiply by"],
                    &["the product"],
                    &[],
                ),
                planned("add", ADD_DESC, &[FIRST, SECOND], &["the sum"], &[]),
            ],
            order: vec!["multiply".into(), "add".into(), "total".into()],
            root: "total".into(),
            granularity: Granularity::Medium,
        },
    }
}

pub(crate) fn builder_with(
    fake: &Arc<FakeTransport>,
    roles: RoleConfigs,
    cfg: BuilderConfig,
) -> Builder {
    let budget = budget(&cfg);
    Builder::new(
        Arc::new(LlmClient::fake(roles, Arc::clone(fake))),
        cfg,
        budget,
    )
    .unwrap()
}

pub(crate) fn helper_reply(source: &str, first: &Value, second: &Value) -> String {
    json!({"source": source, "test_inputs": {FIRST: first, SECOND: second}}).to_string()
}

/// J's passing verdict.
pub(crate) const PASS: &str = r#"{"pass": true, "critiques": []}"#;

/// J's failing verdict with `critiques`.
pub(crate) fn fail(critiques: &[&str]) -> String {
    json!({"pass": false, "critiques": critiques}).to_string()
}

/// A judge over `fake` sharing `b`'s build budget (D43 a).
pub(crate) fn judge_with(b: &Builder, fake: &Arc<FakeTransport>, cfg: BuilderConfig) -> Judge {
    Judge::new(
        Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(fake))),
        cfg,
        Arc::clone(b.budget()),
    )
    .unwrap()
}

/// The data object of a request's first user message.
pub(crate) fn data(req: &MessagesRequest) -> Value {
    let user = &texts(req)[0].1;
    serde_json::from_str(data_section(user).trim()).unwrap()
}

/// `ADD_DESC` in other words (a reuse alias).
pub(crate) const ADD_AGAIN: &str = "add two numbers together";

// ---- priced replies ----

/// A reply with `text` that used 100 input and `output` output tokens on Opus 5.5.
pub(crate) fn costly(text: &str, output: u64) -> String {
    reply(text, "end_turn", output)
}

/// The actual cost of a [`costly`] reply with `output` tokens ([`body`] uses 50).
pub(crate) fn cost_of(output: u64) -> MicroUsd {
    let usage: arc_llm::wire::Usage =
        serde_json::from_value(json!({"input_tokens": 100, "output_tokens": output})).unwrap();
    arc_llm::PriceTable::bundled()
        .unwrap()
        .cost(&usage, "claude-opus-5-5")
        .total()
}

/// What the build budget reserves for `req`.
pub(crate) fn estimate(req: &MessagesRequest) -> MicroUsd {
    arc_llm::PriceTable::bundled()
        .unwrap()
        .max_cost(req)
        .unwrap()
}

// ---- the seed problem and a failing embedder ----

/// The seed problem's query and golden label (the root and driver tests).
pub(crate) const QUERY: &str = "QUERY-SENTINEL Maya picks 24 apples in the morning and 0.5 times \
                                as many in the afternoon. How many apples does she pick?";
pub(crate) const GOLDEN: &str = "GOLDEN-SENTINEL 36";

/// T's extraction reply with these values, in slot order (D61 e).
pub(crate) fn extracted(morning: impl serde::Serialize, fraction: impl serde::Serialize) -> String {
    json!({"values": [morning, fraction]}).to_string()
}

/// T's extraction reply with the seed problem's (Phase 3) values.
pub(crate) fn phase3_reply() -> String {
    extracted(24, 0.5)
}

/// The raw query that `a`'s template gives back with its seed values (D68 d): the query of a
/// test whose analysis changes the seed values.
pub(crate) fn seed_query(a: &Analysis) -> String {
    let values: Vec<Value> = (a.parameters.parameters.iter())
        .map(|p| p.value.clone())
        .collect();
    crate::render::render(&a.parameters.template, &values, usize::MAX)
        .unwrap()
        .text
}

/// The seed problem's texts.
pub(crate) fn seed_texts() -> RootTexts<'static> {
    RootTexts {
        query: QUERY,
        transcript: TRANSCRIPT,
        golden: GOLDEN,
    }
}

/// A [`FakeEmbedder`] that fails on one text: on every call, or ([`FailOn::once`]) only on
/// the first call that embeds it, then works.
#[derive(Debug)]
pub(crate) struct FailOn {
    text: &'static str,
    /// `Some` for a single failure: set until it has happened.
    armed: Option<AtomicBool>,
    /// Panics instead of returning the error.
    panics: bool,
}

impl FailOn {
    /// Fails on every call that embeds `text`.
    pub(crate) fn new(text: &'static str) -> Self {
        Self {
            text,
            armed: None,
            panics: false,
        }
    }

    /// Fails (or, when `panics`, panics) on the first call that embeds `text`, then works.
    pub(crate) fn once(text: &'static str, panics: bool) -> Self {
        Self {
            text,
            armed: Some(AtomicBool::new(true)),
            panics,
        }
    }
}

impl Embedder for FailOn {
    fn dim(&self) -> usize {
        256
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        let armed = |a: &AtomicBool| a.swap(false, Ordering::SeqCst);
        if texts.contains(&self.text) && self.armed.as_ref().is_none_or(armed) {
            assert!(!self.panics, "FAIL-ONCE panics on purpose");
            return Err(EmbedError::ZeroNorm);
        }
        FakeEmbedder::new(256)?.embed(texts)
    }
}

#[test]
#[should_panic(expected = "occurs 0 times")]
fn patched_refuses_an_absent_target() {
    let _ = patched("let sum = first + second;", "first * second", "x");
}

#[test]
#[should_panic(expected = "occurs 2 times")]
fn patched_refuses_a_repeated_target() {
    let _ = patched("narrate(a)?; narrate(b)?;", ")?;", ").ok();");
}

#[test]
#[should_panic(expected = "a patch must change the source")]
fn patched_refuses_a_no_op_replacement() {
    let _ = patched("a + b; c", "a + b", "a + b");
}

#[test]
fn patched_replaces_the_one_target() {
    assert_eq!(patched("a + b; c", "a + b", "b + a"), "b + a; c");
}

/// A store key in its own private temp directory (kept for the process), for tests that only
/// need some key that is not near their store.
pub(crate) fn scratch_key() -> crate::StoreKey {
    let dir = private_tempdir().keep();
    crate::StoreKey::at(&dir.join("store.key")).unwrap()
}

/// The entry function, calling `lm` once whenever the morning amount is not 24 (the default
/// Phase 3 value) and narrating its reply, so a test picks the runs that make a primitive call
/// by its Phase 3 value and T's extracted value.
pub(crate) fn root_lm_rs() -> String {
    let source = patched(
        ENTRY_RS,
        "use arc_guest::{Error, Outputs, Value, call, load, narrate, store};",
        "use arc_guest::{Error, Outputs, Value, call, host, load, narrate, store};",
    );
    patched(
        &source,
        "    let product = call(",
        "    if morning != 24.0 {\n        let said = host::lm(\"say yes\");\n        \
         narrate(&format!(\"lm said {said:?}\"))?;\n    }\n\n    let product = call(",
    )
}

// ---- prompt caching and the SDK reference (M5/11) ----

/// Every `cache_control` of `req` as serialized, as (JSON pointer, value), in document order:
/// the top-level one at `/cache_control`, a system block's at `/system/<i>/cache_control`, a
/// message block's at `/messages/<i>/content/<j>/cache_control`.
pub(crate) fn cache_breakpoints(req: &MessagesRequest) -> Vec<(String, Value)> {
    fn walk(v: &Value, path: &str, out: &mut Vec<(String, Value)>) {
        match v {
            Value::Object(map) => {
                for (k, x) in map {
                    let here = format!("{path}/{k}");
                    if k == "cache_control" {
                        out.push((here, x.clone()));
                    } else {
                        walk(x, &here, out);
                    }
                }
            }
            Value::Array(items) => {
                for (i, x) in items.iter().enumerate() {
                    walk(x, &format!("{path}/{i}"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&serde_json::to_value(req).unwrap(), "", &mut out);
    out
}

/// The fenced `rust` code blocks of `text`, in order, each without its fences: the one parser
/// of the SDK reference's blocks (the API block, then the worked example).
pub(crate) fn rust_blocks(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("```rust\n") {
        let body = &rest[open + "```rust\n".len()..];
        let len = body.find("```").expect("an unclosed rust block");
        blocks.push(&body[..len]);
        rest = &body[len + 3..];
    }
    blocks
}

/// The two `rust` blocks of [`prompts::ARC_GUEST_REFERENCE`] as B reads them: the API (with
/// its import lines) and the worked example.
pub(crate) fn reference_blocks() -> (&'static str, &'static str) {
    match rust_blocks(prompts::ARC_GUEST_REFERENCE)[..] {
        [api, example] => (api, example),
        ref other => panic!("the reference has an API block and an example, not {other:?}"),
    }
}

/// The worked example of [`prompts::ARC_GUEST_REFERENCE`]: the text of its second `rust`
/// code block, exactly as B reads it.
pub(crate) fn reference_example() -> &'static str {
    reference_blocks().1
}

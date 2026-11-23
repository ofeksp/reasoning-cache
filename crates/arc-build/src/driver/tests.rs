//! `build_cache` (D46) on scripted fakes: B and T share the `models` fake (Phases 1–4, Phase 5
//! sources, then T's extractions), J has its own, the primitives client its own. Candidates are
//! built with the implement tests' memoised real build, copied into each test's store.

// `BuilderConfig` and `LlmPrimitivesConfig` are `#[non_exhaustive]`; tests set fields on defaults.
#![allow(
    clippy::field_reassign_with_default,
    clippy::too_many_lines,
    clippy::many_single_char_names
)]

use std::ffi::OsString;
use std::num::NonZeroU32;
use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use arc_core::Value;
use arc_embed::FakeEmbedder;
use arc_host::{BuiltComponent, HostError, PrimitiveSettings};
use arc_llm::{FakeTransport, Role, RoleConfigs};
use serde_json::json;

use super::*;
use crate::PipelineCaps;
use crate::artifacts::{Analysis, Parameter};
use crate::display::{CUT_MARKER, MAX_DISPLAY_BYTES};
use crate::implement::Feedback;
use crate::implement::Stage;
use crate::implement::tests::{
    ADD_RS, ENTRY_RS, FRACTION, MORNING, MULTIPLY_RS, PASS, ROOT_DESC, TRANSCRIPT, analysis,
    build_config, cost_of, data, fail, helper_reply, memo_build,
};
use crate::phases::tests::{private_tempdir, script};
use crate::prompts;
use crate::store::LoadEnv;

const QUERY: &str = "QUERY-SENTINEL Maya picks 24 apples in the morning and 0.5 times as many \
                     in the afternoon. How many apples does she pick?";
const GOLDEN: &str = "GOLDEN-SENTINEL 36";
const HAIKU: &str = "claude-haiku-5-5";

/// The entry function, calling `lm` once whenever the morning amount is not 24 (the default
/// Phase 3 value), so a test picks the runs that make a primitive call by its Phase 3 value
/// and T's extracted value.
fn root_lm_rs() -> String {
    let source = ENTRY_RS
        .replace(
            "use arc_guest::{Error, Outputs, Value, call, load, narrate, store};",
            "use arc_guest::{Error, Outputs, Value, call, host, load, narrate, store};",
        )
        .replace(
            "    let product = call(",
            "    if morning != 24.0 {\n        let said = host::lm(\"say yes\");\n        \
             narrate(&format!(\"lm said {said:?}\")).map_err(err)?;\n    }\n\n    let product = call(",
        );
    assert!(source.contains("host::lm"));
    source
}

fn texts() -> RootTexts<'static> {
    RootTexts {
        query: QUERY,
        transcript: TRANSCRIPT,
        golden: GOLDEN,
    }
}

/// Phases 1–4 replies for `a`.
fn analysis_replies(a: &Analysis) -> Vec<String> {
    let plan = json!({
        "functions": a.plan.functions, "order": a.plan.order, "root": a.plan.root,
    });
    vec![
        serde_json::to_string(&a.isolation).unwrap(),
        serde_json::to_string(&a.decomposition).unwrap(),
        serde_json::to_string(&a.parameters).unwrap(),
        plan.to_string(),
    ]
}

/// The analysis with the morning amount `morning` in Phase 3.
fn analysis_with(morning: i64) -> Analysis {
    let mut a = analysis();
    a.parameters.parameters[0] = Parameter {
        value: json!(morning),
        ..a.parameters.parameters[0].clone()
    };
    a
}

/// Phases 1–4 and Phase 5's three sources (root source `root`).
fn attempt_replies(a: &Analysis, root: &str) -> Vec<String> {
    let mut replies = analysis_replies(a);
    replies.push(
        json!({"source": MULTIPLY_RS,
               "test_inputs": {"quantity to multiply": 24, "fraction to multiply by": 0.5}})
        .to_string(),
    );
    replies.push(helper_reply(ADD_RS, &json!(3), &json!(4)));
    replies.push(json!({ "source": root }).to_string());
    replies
}

/// T's reply with this morning amount.
fn extracted(morning: i64) -> String {
    json!({"parameters": {MORNING: morning, FRACTION: 0.5}}).to_string()
}

/// One build's fakes and environment.
struct Rig {
    models: Arc<FakeTransport>,
    judge: Arc<FakeTransport>,
    prims: Arc<FakeTransport>,
    env: BuildEnv,
    dir: tempfile::TempDir,
}

impl Rig {
    fn new(cfg: BuilderConfig) -> Self {
        let (models, judge, prims) = (
            Arc::new(FakeTransport::new()),
            Arc::new(FakeTransport::new()),
            Arc::new(FakeTransport::new()),
        );
        let client = |fake: &Arc<FakeTransport>| {
            Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(fake)))
        };
        let embedder = Arc::new(FakeEmbedder::new(256).unwrap());
        let mut env = BuildEnv::new(client(&models), client(&judge), embedder, build_config())
            .with_build_fn(memo_build);
        env.builder = cfg;
        env.primitives = Some((client(&prims), LlmPrimitivesConfig::default()));
        Self {
            models,
            judge,
            prims,
            env,
            dir: private_tempdir(),
        }
    }

    fn script(&self, models: &[String], judge: &[&str]) {
        let models: Vec<&str> = models.iter().map(String::as_str).collect();
        script(&self.models, &models);
        script(&self.judge, judge);
    }

    fn store(&self) -> PathBuf {
        self.dir.path().join("store")
    }

    fn key(&self) -> StoreKey {
        StoreKey::at(&self.dir.path().join("key/store.key")).unwrap()
    }

    async fn build(&self) -> Result<BuildOutcome, BuildFailure> {
        build_cache(texts(), &self.store(), self.key(), &self.env).await
    }

    fn requests(&self) -> (usize, usize, usize) {
        (self.models.calls(), self.judge.calls(), self.prims.calls())
    }

    /// Every `.wasm` file in the store (listed independently of the sweep's own filter).
    fn wasm_files(&self) -> BTreeSet<OsString> {
        let Ok(entries) = fs::read_dir(self.store()) else {
            return BTreeSet::new();
        };
        let names = entries.map(|e| e.unwrap().file_name());
        names
            .filter(|n| n.to_string_lossy().ends_with(".wasm"))
            .collect()
    }

    fn load(&self) -> crate::LoadedCache {
        let env = LoadEnv {
            executor: Arc::new(Executor::new(&HostConfig::default()).unwrap()),
            gate: Arc::new(SourceGate::default()),
            config: Arc::new(self.env.builder.clone()),
            embedder: Arc::clone(&self.env.embedder),
            entry_min_score: 0.5,
        };
        CacheStore::new(self.store(), self.key())
            .load(&env)
            .unwrap()
    }
}

/// N extraction rounds.
fn cfg(rounds: u8) -> BuilderConfig {
    let mut c = BuilderConfig::default();
    c.extraction_round_trips = rounds;
    c
}

#[track_caller]
fn err(r: Result<BuildOutcome, BuildFailure>) -> BuildFailure {
    match r {
        Err(e) => e,
        Ok(o) => panic!("expected a failure, got {o:?}"),
    }
}

fn ok(r: Result<BuildOutcome, BuildFailure>) -> BuildOutcome {
    r.unwrap_or_else(|e| panic!("build failed: {e}"))
}

fn wasm_name(source: &str) -> OsString {
    use sha2::Digest as _;
    format!("{}.wasm", hex::encode(sha2::Sha256::digest(source))).into()
}

/// A reply's cost on the primitives fake (`arc-llm` default T usage of the replies scripted).
fn haiku_cost() -> u64 {
    let usage: arc_llm::wire::Usage =
        serde_json::from_value(json!({"input_tokens": 120, "output_tokens": 30})).unwrap();
    let prices = arc_llm::PriceTable::bundled().unwrap();
    prices.cost(&usage, HAIKU).total().0
}

fn haiku_reply(text: &str) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": HAIKU,
        "content": [{"type": "text", "text": text}], "stop_reason": "end_turn",
        "usage": {"input_tokens": 120, "output_tokens": 30},
    })
    .to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn d1_builds_saves_and_reports_a_loadable_cache() {
    let rig = Rig::new(cfg(2));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.extend([extracted(24), extracted(24)]);
    rig.script(&models, &[PASS; 6]);
    let out = ok(rig.build().await);
    // Phases 1–4, three sources, two T rounds; J: three functions, stage 1, two rounds.
    assert_eq!(rig.requests(), (9, 6, 0));
    assert_eq!(out.attempts, 1);
    assert_eq!(out.store_dir, rig.store());
    let template = analysis().parameters.template;
    let keys: BTreeSet<&str> = out.entry_keys.iter().map(String::as_str).collect();
    assert_eq!(keys, BTreeSet::from([template.as_str(), QUERY]));
    let mut functions = out.functions.clone();
    functions.sort();
    let mut planned: Vec<String> = (analysis().plan.functions.iter())
        .map(|f| f.description.clone())
        .collect();
    planned.sort();
    assert_eq!(functions, planned);
    // Every call charged its actual cost at the bundled prices (15 replies of 100/50 tokens).
    assert_eq!(out.spent, MicroUsd(15 * cost_of(50)));
    // Bottom-up: Phase 5 asked for multiply, add, then the root.
    let reqs = rig.models.requests();
    let asked: Vec<Value> = reqs[4..7]
        .iter()
        .map(|r| data(r)["function"]["root"].clone())
        .collect();
    assert_eq!(asked, [json!(false), json!(false), json!(true)]);

    let loaded = rig.load();
    assert_eq!(loaded.library.len(), 3);
    let reg = loaded.entry_points.registry();
    let record = reg.get_exact(QUERY).unwrap();
    assert_eq!(record.root, ROOT_DESC);
    assert!(reg.get_exact(&template).is_some());
    // The listed components are there and nothing else the build made.
    let listed: BTreeSet<OsString> = [MULTIPLY_RS, ADD_RS, ENTRY_RS]
        .iter()
        .map(|s| wasm_name(s))
        .collect();
    assert_eq!(rig.wasm_files(), listed);
    let shown = out.to_string();
    assert!(
        shown.contains("QUERY-SENTINEL") && shown.contains("1 attempt"),
        "{shown}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d2_caller_errors_are_refused_before_any_call() {
    type Setup = Box<dyn Fn(&mut BuildEnv) -> RootTexts<'static>>;
    // Each case breaks one thing of a setup that otherwise builds (scripted in full), and must
    // be refused for that reason, with nothing sent and no store directory created.
    let cases: Vec<(&str, &str, Setup)> = vec![
        (
            "blank query",
            "the query is empty",
            Box::new(|_| RootTexts {
                query: "  ",
                ..texts()
            }),
        ),
        (
            "blank golden",
            "the golden label is empty",
            Box::new(|_| RootTexts {
                golden: "",
                ..texts()
            }),
        ),
        (
            "long transcript",
            "the transcript is at least 67 bytes as sent, over the cap of 8",
            Box::new(|e| {
                e.builder.max_transcript_bytes = 8;
                texts()
            }),
        ),
        (
            "long golden",
            "the golden label is at least 18 bytes as sent, over the cap of 8",
            Box::new(|e| {
                e.builder.max_text_bytes = 8;
                texts()
            }),
        ),
        (
            "attempts 0",
            "build_attempts must be at least 1",
            Box::new(|e| {
                e.builder.build_attempts = 0;
                texts()
            }),
        ),
        (
            "attempts 4",
            "build_attempts 4 is above 3",
            Box::new(|e| {
                e.builder.build_attempts = 4;
                texts()
            }),
        ),
        (
            "bad threshold",
            "min_score",
            Box::new(|e| {
                e.entry_min_score = 2.0;
                texts()
            }),
        ),
        (
            "bad primitives",
            "call_timeout must not be zero",
            Box::new(|e| {
                let mut p = LlmPrimitivesConfig::default();
                p.call_timeout = Duration::ZERO;
                let client = e.primitives.as_ref().unwrap().0.clone();
                e.primitives = Some((client, p));
                texts()
            }),
        ),
        (
            "bad host config",
            "invalid host config: max_primitive_calls",
            Box::new(|e| {
                e.host.max_primitive_calls = 0;
                texts()
            }),
        ),
    ];
    for (what, needle, setup) in cases {
        let mut rig = Rig::new(cfg(1));
        let mut models = attempt_replies(&analysis(), ENTRY_RS);
        models.push(extracted(24));
        rig.script(&models, &[PASS; 5]);
        let t = setup(&mut rig.env);
        let e = err(build_cache(t, &rig.store(), rig.key(), &rig.env).await);
        assert_eq!(rig.requests(), (0, 0, 0), "{what}");
        assert_eq!((e.attempts, e.spent), (0, MicroUsd::ZERO), "{what}");
        let shown = e.to_string();
        assert!(shown.contains(needle), "{what}: {shown}");
        let config = matches!(e.error, BuildError::Config(_));
        assert_eq!(config, what.starts_with("attempts"), "{what}: {e:?}");
        assert!(
            !rig.store().exists(),
            "{what}: a refused config created the store"
        );
    }
    // The same setup builds.
    let rig = Rig::new(cfg(1));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24));
    rig.script(&models, &[PASS; 5]);
    ok(rig.build().await);

    // A symlinked or group-writable store directory.
    let rig = Rig::new(cfg(1));
    let real = rig.dir.path().join("real");
    fs::create_dir(&real).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&real, rig.store()).unwrap();
    let e = err(rig.build().await);
    assert!(
        matches!(&e.error, BuildError::StoreDir(s) if matches!(**s, StoreError::UnsafeDir { problem: FileProblem::Symlink, .. })),
        "{e:?}"
    );
    fs::remove_file(rig.store()).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o770)).unwrap();
    let e = err(build_cache(texts(), &real, rig.key(), &rig.env).await);
    assert!(
        matches!(&e.error, BuildError::StoreDir(s) if matches!(**s, StoreError::UnsafeDir { problem: FileProblem::Writable, .. })),
        "{e:?}"
    );
    assert_eq!(rig.requests(), (0, 0, 0));
    assert!(!real.join(LOCK_FILE).exists());
    // A missing store directory and its ancestors are created 0700.
    let nested = rig.dir.path().join("a/b/store");
    let guard = lock_store(&nested).unwrap();
    for dir in [rig.dir.path().join("a"), nested.clone()] {
        let mode = fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
    }
    drop(guard);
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
    let held = lock_store(&rig.store()).unwrap();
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
    let pending = build_cache(texts(), &store, slow.key(), &env);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), pending)
            .await
            .is_err()
    );
    assert_eq!(delayed.calls(), 1, "the build was mid-call");
    drop(lock_store(&store).unwrap());
    // A symlinked lock file.
    let target = slow.dir.path().join("elsewhere");
    fs::write(&target, b"").unwrap();
    fs::remove_file(store.join(LOCK_FILE)).unwrap();
    std::os::unix::fs::symlink(&target, store.join(LOCK_FILE)).unwrap();
    let e = err(build_cache(texts(), &store, slow.key(), &slow.env).await);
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
async fn d4_root_failure_fails_once_or_is_retried_with_an_attempt_index() {
    // Stage 1 fails (J), one attempt: the failure, no manifest, components swept.
    let rig = Rig::new(cfg(1));
    rig.script(
        &attempt_replies(&analysis(), ENTRY_RS),
        &[PASS, PASS, PASS, &fail(&["STAGE1-CRITIQUE"])],
    );
    let e = err(rig.build().await);
    match &e.error {
        BuildError::RootFailed { failure, attempts } => {
            assert_eq!((failure.stage, *attempts), (RootStage::Correctness, 1));
        }
        other => panic!("{other:?}"),
    }
    assert!(e.to_string().contains("STAGE1-CRITIQUE"), "{e}");
    assert_eq!(e.spent, MicroUsd(11 * cost_of(50)));
    assert!(!rig.store().join(MANIFEST_FILE).exists());
    assert!(rig.wasm_files().is_empty(), "{:?}", rig.wasm_files());
    assert!(rig.store().join(LOCK_FILE).is_file());

    // Stage 2 fails (T's values make J fail), one attempt.
    let rig = Rig::new(cfg(1));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(25));
    rig.script(&models, &[PASS, PASS, PASS, PASS, &fail(&["wrong"])]);
    let e = err(rig.build().await);
    assert!(
        matches!(&e.error, BuildError::RootFailed { failure, attempts: 1 }
            if failure.stage == RootStage::Extraction { round: 0 }),
        "{e:?}"
    );
    assert!(rig.wasm_files().is_empty());

    // Two attempts: the first fails Stage 1, the second passes.
    let mut c = cfg(1);
    c.build_attempts = 2;
    let rig = Rig::new(c);
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    models.push(extracted(24));
    let critique = fail(&["try again"]);
    rig.script(
        &models,
        &[PASS, PASS, PASS, &critique, PASS, PASS, PASS, PASS, PASS],
    );
    let out = ok(rig.build().await);
    assert_eq!(out.attempts, 2);
    assert_eq!(rig.requests(), (15, 9, 0));
    let reqs = rig.models.requests();
    assert!(data(&reqs[0]).get("attempt").is_none());
    assert_eq!(data(&reqs[7])["attempt"], json!(1));
    assert_eq!(data(&reqs[7])["query"], json!(QUERY));
    assert_eq!(rig.load().library.len(), 3);
}

/// A build function that fails as the build environment would (a host fault).
fn faulty_build(
    _: &str,
    _: &SourceGate,
    _: &Path,
    _: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    Err(HostError::InvalidComponent)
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

#[tokio::test(flavor = "multi_thread")]
async fn d6_sweep_keeps_pre_existing_files_and_listed_components() {
    let rig = Rig::new(cfg(1));
    let store = rig.store();
    fs::create_dir(&store).unwrap();
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
    let stray: OsString = format!("{}.wasm", "0".repeat(64)).into();
    fs::write(store.join(&stray), b"not a component").unwrap();
    // A failed build: only the stray stays.
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24));
    rig.script(&models, &[PASS, PASS, PASS, &fail(&["no"])]);
    err(rig.build().await);
    assert_eq!(rig.wasm_files(), BTreeSet::from([stray.clone()]));
    // A successful build: the listed components and the stray.
    let rig2 = Rig::new(cfg(1));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24));
    rig2.script(&models, &[PASS; 5]);
    let out = ok(build_cache(texts(), &store, rig2.key(), &rig2.env).await);
    assert_eq!(out.attempts, 1);
    let mut expected: BTreeSet<OsString> = [MULTIPLY_RS, ADD_RS, ENTRY_RS]
        .iter()
        .map(|s| wasm_name(s))
        .collect();
    expected.insert(stray);
    assert_eq!(rig.wasm_files(), expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_m2_m4_primitive_calls_in_phase_5_and_root_runs_are_charged() {
    let rig = Rig::new(cfg(1));
    let root = root_lm_rs();
    let a = analysis_with(26);
    let mut models = attempt_replies(&a, &root);
    models.push(extracted(26));
    rig.script(&models, &[PASS; 5]);
    for _ in 0..3 {
        rig.prims.push_raw(haiku_reply("yes"));
    }
    let out = ok(rig.build().await);
    // The root's Phase 5 run, its Stage 1 run and its Stage 2 run each called `lm` once.
    assert_eq!(rig.requests(), (8, 5, 3));
    assert_eq!(out.spent, MicroUsd(13 * cost_of(50) + 3 * haiku_cost()));
}

#[tokio::test(flavor = "multi_thread")]
async fn m3_a_refused_primitive_ends_the_build_naming_the_function_or_stage() {
    let huge = PrimitiveSettings {
        role: Role::Target,
        max_tokens: NonZeroU32::MAX,
    };
    let refusing = |rig: &mut Rig| {
        let mut p = LlmPrimitivesConfig::default();
        p.lm = huge;
        let client = rig.env.primitives.as_ref().unwrap().0.clone();
        rig.env.primitives = Some((client, p));
    };
    // Phase 5: the root's run (morning 26) is refused.
    let mut rig = Rig::new(cfg(1));
    refusing(&mut rig);
    let root = root_lm_rs();
    let mut models = attempt_replies(&analysis_with(26), &root);
    models.push(extracted(26));
    rig.script(&models, &[PASS; 5]);
    rig.prims.push_raw(haiku_reply("never"));
    let e = err(rig.build().await);
    match &e.error {
        BuildError::CostCap {
            phase: Phase::Primitive { stage: None },
            function: Some(f),
            refusal,
        } => {
            assert_eq!(f, "total");
            assert!(matches!(**refusal, CostCapError::OverCap { .. }));
        }
        other => panic!("{other:?}"),
    }
    // No J call for the root, no T call, nothing sent by the primitive.
    assert_eq!(rig.requests(), (7, 2, 0));
    assert!(e.to_string().contains("function total"), "{e}");

    // Root validation Stage 2: Phase 5 and Stage 1 run with 24, T extracts 26.
    let mut rig = Rig::new(cfg(2));
    refusing(&mut rig);
    let mut models = attempt_replies(&analysis(), &root);
    models.extend([extracted(26), extracted(26)]);
    rig.script(&models, &[PASS; 6]);
    let e = err(rig.build().await);
    assert!(
        matches!(
            &e.error,
            BuildError::CostCap {
                phase: Phase::Primitive {
                    stage: Some(RootStage::Extraction { round: 0 })
                },
                function: None,
                ..
            }
        ),
        "{e:?}"
    );
    // J judged three functions and Stage 1; nothing after the refusal.
    assert_eq!(rig.requests(), (8, 4, 0));
    assert!(e.to_string().contains("stage 2 (round 0)"), "{e}");
    assert!(!rig.store().join(MANIFEST_FILE).exists());
}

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

#[tokio::test(flavor = "multi_thread")]
async fn d4_retry_success_sweeps_a_first_attempt_only_component() {
    let mut c = cfg(1);
    c.build_attempts = 2;
    let rig = Rig::new(c);
    // The first attempt's root source differs from the second's.
    let mut models = attempt_replies(&analysis(), &root_lm_rs());
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    models.push(extracted(24));
    let critique = fail(&["try again"]);
    rig.script(
        &models,
        &[PASS, PASS, PASS, &critique, PASS, PASS, PASS, PASS, PASS],
    );
    let out = ok(rig.build().await);
    assert_eq!(out.attempts, 2);
    let listed: BTreeSet<OsString> = [MULTIPLY_RS, ADD_RS, ENTRY_RS]
        .iter()
        .map(|s| wasm_name(s))
        .collect();
    assert_eq!(
        rig.wasm_files(),
        listed,
        "the first attempt's root is swept"
    );
    // The lock is released after a success: a later build reaches the manifest check.
    let again = lock_store(&rig.store());
    assert!(
        matches!(again, Err(BuildError::ManifestExists { .. })),
        "{:?}",
        again.err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn d4_exhausted_attempts_report_the_last_failure() {
    let mut c = cfg(1);
    c.build_attempts = 2;
    let rig = Rig::new(c);
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    let (f1, f2) = (fail(&["FIRST-CRIT"]), fail(&["SECOND-CRIT"]));
    rig.script(&models, &[PASS, PASS, PASS, &f1, PASS, PASS, PASS, &f2]);
    let e = err(rig.build().await);
    assert!(
        matches!(&e.error, BuildError::RootFailed { attempts: 2, .. }),
        "{e:?}"
    );
    let shown = e.to_string();
    assert!(
        shown.contains("SECOND-CRIT") && !shown.contains("FIRST-CRIT"),
        "{shown}"
    );
    assert_eq!(e.attempts, 2);
    assert!(rig.wasm_files().is_empty());
}

/// The lm call of `root_lm_rs`, made to fail the run with the host's error (`?`).
fn root_lm_propagating() -> String {
    let root = root_lm_rs().replace(
        "let said = host::lm(\"say yes\");",
        "let said = host::lm(\"say yes\").map_err(|e| err(Error::Host(e)))?;",
    );
    assert!(root.contains("Error::Host(e)))?"));
    root
}

fn refusing_primitives(rig: &mut Rig) {
    let mut p = LlmPrimitivesConfig::default();
    p.lm = PrimitiveSettings {
        role: Role::Target,
        max_tokens: NonZeroU32::MAX,
    };
    let client = rig.env.primitives.as_ref().unwrap().0.clone();
    rig.env.primitives = Some((client, p));
}

#[tokio::test(flavor = "multi_thread")]
async fn m3_a_refusal_the_guest_propagates_is_still_the_cost_cap_error() {
    let mut rig = Rig::new(cfg(1));
    refusing_primitives(&mut rig);
    let mut models = attempt_replies(&analysis_with(26), &root_lm_propagating());
    // What B would be asked for next if the refusal became feedback.
    models.push(json!({ "source": ENTRY_RS }).to_string());
    models.push(extracted(26));
    rig.script(&models, &[PASS; 6]);
    let e = err(rig.build().await);
    assert!(
        matches!(
            e.error,
            BuildError::CostCap {
                phase: Phase::Primitive { stage: None },
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(rig.requests(), (7, 2, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn d6_a_dropped_future_sweeps_built_components_and_unlocks() {
    let rig = Rig::new(cfg(1));
    // The root's Phase 5 `lm` call hangs, after multiply and add were accepted.
    let slow = Arc::new(FakeTransport::new().with_delay(Duration::from_secs(120)));
    slow.push_raw(haiku_reply("late"));
    let mut env = rig.env.clone();
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&slow)));
    env.primitives = Some((client, LlmPrimitivesConfig::default()));
    rig.script(
        &attempt_replies(&analysis_with(26), &root_lm_rs()),
        &[PASS, PASS],
    );
    let store = rig.store();
    let mut pending = Box::pin(build_cache(texts(), &store, rig.key(), &env));
    let deadline = Instant::now() + Duration::from_secs(150);
    while slow.calls() == 0 {
        assert!(Instant::now() < deadline, "the primitive was never called");
        tokio::select! {
            r = &mut pending => panic!("build ended early: {:?}", r.err()),
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
    let accepted = BTreeSet::from([wasm_name(MULTIPLY_RS), wasm_name(ADD_RS)]);
    assert!(
        rig.wasm_files().is_superset(&accepted),
        "{:?}",
        rig.wasm_files()
    );
    drop(pending);
    assert!(rig.wasm_files().is_empty(), "{:?}", rig.wasm_files());
    assert!(!store.join(MANIFEST_FILE).exists());
    drop(lock_store(&store).unwrap());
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

#[tokio::test(flavor = "multi_thread")]
async fn d2_a_golden_label_exactly_at_its_cap_is_accepted() {
    let mut rig = Rig::new(cfg(1));
    rig.env.builder.max_text_bytes = GOLDEN.len();
    let e = err(rig.build().await);
    // Past the driver's checks: Phase 1 is asked (and finds no scripted reply).
    assert!(matches!(e.error, BuildError::Phase(_)), "{e:?}");
    assert_eq!(rig.requests(), (1, 0, 0));
}

/// Builds as `memo_build`, then makes the store group-writable once the root is built, so the
/// final `CacheStore::save` refuses the directory.
fn build_then_break_store(
    source: &str,
    gate: &SourceGate,
    dir: &Path,
    cfg: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    let built = memo_build(source, gate, dir, cfg);
    if source.contains("host::lm") {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o770)).unwrap();
    }
    built
}

#[tokio::test(flavor = "multi_thread")]
async fn d6_a_failed_save_sweeps_every_component() {
    let mut rig = Rig::new(cfg(1));
    rig.env = rig.env.clone().with_build_fn(build_then_break_store);
    let mut models = attempt_replies(&analysis(), &root_lm_rs());
    models.push(extracted(24));
    rig.script(&models, &[PASS; 5]);
    let e = err(rig.build().await);
    fs::set_permissions(rig.store(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(e.error, BuildError::Store(_)), "{e:?}");
    assert!(rig.wasm_files().is_empty(), "{:?}", rig.wasm_files());
    assert!(!rig.store().join(MANIFEST_FILE).exists());
    drop(lock_store(&rig.store()).unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn d6_a_future_dropped_during_the_save_leaves_a_loadable_store() {
    let mut rig = Rig::new(cfg(1));
    let barrier = Arc::new(std::sync::Barrier::new(2));
    rig.env.after_save = Some(Arc::clone(&barrier));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24));
    rig.script(&models, &[PASS; 5]);
    let store = rig.store();
    let mut pending = Box::pin(build_cache(texts(), &store, rig.key(), &rig.env));
    let b = Arc::clone(&barrier);
    let mut saved = tokio::task::spawn_blocking(move || {
        b.wait();
    });
    tokio::select! {
        r = &mut pending => panic!("build ended before the save hook: {:?}", r.err()),
        r = &mut saved => r.unwrap(),
    }
    // The manifest is written; the save task holds the guard. Drop the build, then release it.
    drop(pending);
    assert!(matches!(lock_store(&store), Err(BuildError::Locked { .. })));
    let b = Arc::clone(&barrier);
    tokio::task::spawn_blocking(move || {
        b.wait();
    })
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match lock_store(&store) {
            Err(BuildError::Locked { .. }) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(BuildError::ManifestExists { .. }) => break,
            other => panic!(
                "expected the manifest after the save, got {:?}",
                other.err()
            ),
        }
    }
    let loaded = rig.load();
    assert_eq!(loaded.library.len(), 3);
    let listed: BTreeSet<OsString> = [MULTIPLY_RS, ADD_RS, ENTRY_RS]
        .iter()
        .map(|s| wasm_name(s))
        .collect();
    assert_eq!(rig.wasm_files(), listed);
}

/// Bytes of the requests a fake received, serialised as sent (C3's prompt-byte measure).
fn prompt_bytes(fakes: &[&FakeTransport]) -> u64 {
    let len = |r: &arc_llm::wire::MessagesRequest| serde_json::to_vec(r).unwrap().len() as u64;
    fakes
        .iter()
        .flat_map(|f| f.requests())
        .map(|r| len(&r))
        .sum()
}

/// Bytes of a scripted reply's content blocks as received (C3's response-byte measure).
fn reply_bytes(text: &str) -> u64 {
    json!([{"type": "text", "text": text}]).to_string().len() as u64
}

/// The d1 workload with the lm-calling root (morning 26), two rounds: 7 B, 6 J, 2 T calls,
/// 3 builds; the root is dispatched four times (Phase 5, Stage 1, two rounds), each one `lm`.
fn usage_rig(caps: PipelineCaps) -> (Rig, Vec<String>) {
    let mut c = cfg(2);
    c.caps = caps;
    let rig = Rig::new(c);
    let mut models = attempt_replies(&analysis_with(26), &root_lm_rs());
    models.extend([extracted(26), extracted(26)]);
    rig.script(&models, &[PASS; 6]);
    for _ in 0..4 {
        rig.prims.push_raw(haiku_reply("yes"));
    }
    (rig, models)
}

/// C6 (`outcome_reports_usage`), C1/C3 boundary: the counters of a successful build match the
/// fakes' requests and the scripted replies; a build whose every cap is exactly its use
/// succeeds with the same usage; Bounds: dispatches ≤ builds + attempts × (1 + N).
#[tokio::test(flavor = "multi_thread")]
async fn outcome_reports_usage_and_caps_at_their_use_succeed() {
    let (rig, models) = usage_rig(PipelineCaps::default());
    let out = ok(rig.build().await);
    assert_eq!(rig.requests(), (9, 6, 4));
    let u = out.usage;
    assert_eq!(
        (
            u.builder_calls,
            u.judge_calls,
            u.target_calls,
            u.candidate_builds
        ),
        (7, 6, 2, 3)
    );
    assert_eq!(u.prompt_bytes, prompt_bytes(&[&rig.models, &rig.judge]));
    let replies: u64 = models.iter().map(|r| reply_bytes(r)).sum::<u64>() + 6 * reply_bytes(PASS);
    assert_eq!(u.response_bytes, replies);
    assert!(u.elapsed > Duration::ZERO);
    // Dispatches: two helpers once each, the root four times (one `lm` each, no primitive call
    // counted against the B/J/T caps); bounded by builds + reuse (0) + attempts × (1 + N).
    let dispatches = 2 + u32::try_from(rig.prims.calls()).unwrap();
    assert!(dispatches <= u.candidate_builds + u32::from(out.attempts) * (1 + 2));
    assert!(
        out.to_string().contains("7 B, 6 J and 2 T calls, 3 builds"),
        "{out}"
    );

    let exact = PipelineCaps {
        max_builder_calls: u.builder_calls,
        max_judge_calls: u.judge_calls,
        max_target_calls: u.target_calls,
        max_candidate_builds: u.candidate_builds,
        max_prompt_bytes: u.prompt_bytes,
        max_response_bytes: u.response_bytes,
        ..PipelineCaps::default()
    };
    let (rig, _) = usage_rig(exact);
    let again = ok(rig.build().await);
    assert_eq!(
        again.usage,
        PipelineUsage {
            elapsed: again.usage.elapsed,
            ..u
        }
    );
}

/// A cap set, the cap it hits, its limit and use, and the B/T and J calls sent.
type CapCase = (PipelineCaps, Cap, u64, u64, (usize, usize));

/// C1/C3/C5 (each cap): a run that would exceed a cap ends with the typed cap error naming it,
/// its counter at the limit, the refused call not sent; never retried (`build_attempts` 3).
#[tokio::test(flavor = "multi_thread")]
async fn each_cap_ends_the_build_before_the_call_that_would_exceed_it() {
    let (rig, models) = usage_rig(PipelineCaps::default());
    let full = ok(rig.build().await).usage;
    // B1-4, B5 build J1, B6 build J2, B7 build J3, J4, T1 J5, T2 J6.
    let t2 = reply_bytes(&models[8]);
    let j6 = reply_bytes(PASS);
    let last_j = serde_json::to_vec(&rig.judge.requests()[5]).unwrap().len() as u64;
    let through_j5 = full.response_bytes - t2 - j6;
    let d = PipelineCaps::default();
    let cases: [CapCase; 6] = [
        (
            PipelineCaps {
                max_builder_calls: 6,
                ..d
            },
            Cap::BuilderCalls,
            6,
            6,
            (6, 2),
        ),
        (
            PipelineCaps {
                max_judge_calls: 5,
                ..d
            },
            Cap::JudgeCalls,
            5,
            5,
            (9, 5),
        ),
        (
            PipelineCaps {
                max_target_calls: 1,
                ..d
            },
            Cap::TargetCalls,
            1,
            1,
            (8, 5),
        ),
        (
            PipelineCaps {
                max_candidate_builds: 2,
                ..d
            },
            Cap::CandidateBuilds,
            2,
            2,
            (7, 2),
        ),
        (
            PipelineCaps {
                max_prompt_bytes: full.prompt_bytes - 1,
                ..d
            },
            Cap::PromptBytes,
            full.prompt_bytes - 1,
            full.prompt_bytes - last_j,
            (9, 5),
        ),
        // J5's reply crosses the cap: accepted, and T2 is not sent.
        (
            PipelineCaps {
                max_response_bytes: through_j5 - 1,
                ..d
            },
            Cap::ResponseBytes,
            through_j5 - 1,
            through_j5,
            (8, 5),
        ),
    ];
    for (caps, cap, limit, used, calls) in cases {
        let (mut rig, _) = usage_rig(caps);
        rig.env.builder.build_attempts = 3;
        let e = err(rig.build().await);
        let expected = CapExceeded { cap, limit, used };
        assert!(
            matches!(e.error, BuildError::Cap(c) if c == expected) && e.attempts == 1,
            "{cap}: {e:?}"
        );
        let (m, j, _) = rig.requests();
        assert_eq!((m, j), calls, "{cap}: the refused call was not sent");
        let u = e.usage;
        match cap {
            Cap::BuilderCalls => assert_eq!(u.builder_calls, 6),
            Cap::JudgeCalls => assert_eq!(u.judge_calls, 5),
            Cap::TargetCalls => assert_eq!(u.target_calls, 1),
            Cap::CandidateBuilds => assert_eq!(u.candidate_builds, 2),
            Cap::PromptBytes => assert!(u.prompt_bytes <= limit),
            _ => assert_eq!(u.response_bytes, used),
        }
        assert!(e.to_string().contains(&cap.to_string()), "{e}");
        assert!(rig.wasm_files().is_empty(), "{cap}: swept");
        assert!(!rig.store().join(MANIFEST_FILE).exists());
    }
}

/// E4: an `Exhausted` function is retried by `build_attempts` from Phase 1, blind (nothing of
/// the failure reaches a later request); when the last attempt ends `Exhausted`, the build
/// fails with it.
#[tokio::test(flavor = "multi_thread")]
async fn exhausted_is_retried_blindly() {
    let gated = json!({"source": "use std::collections::HashMap;\n// GATED-SENTINEL\n",
                       "test_inputs": {"quantity to multiply": 1, "fraction to multiply by": 1}})
    .to_string();
    let mut c = cfg(1);
    c.max_function_iterations = 1;
    c.build_attempts = 2;
    let rig = Rig::new(c.clone());
    let mut models = analysis_replies(&analysis());
    models.push(gated.clone());
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    models.push(extracted(24));
    rig.script(&models, &[PASS; 5]);
    let out = ok(rig.build().await);
    assert_eq!((out.attempts, rig.requests()), (2, (13, 5, 0)));
    let reqs = rig.models.requests();
    assert_eq!(data(&reqs[5])["attempt"], json!(1));
    for req in &reqs[5..] {
        let sent = serde_json::to_string(req).unwrap();
        assert!(!sent.contains("GATED-SENTINEL"));
    }
    // Both attempts exhausted: the build fails with the last one.
    let rig = Rig::new(c);
    let mut models = analysis_replies(&analysis());
    models.push(gated.clone());
    models.extend(analysis_replies(&analysis()));
    models.push(gated);
    rig.script(&models, &[]);
    let e = err(rig.build().await);
    assert!(
        matches!(&e.error, BuildError::Implement(i) if matches!(**i, ImplementError::Exhausted { .. })),
        "{e:?}"
    );
    assert_eq!((e.attempts, rig.requests()), (2, (10, 0, 0)));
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

/// A rig whose B (and T) never answers within the test.
fn hanging_rig(wall: Duration) -> (Rig, Arc<FakeTransport>) {
    let mut c = cfg(1);
    c.caps.max_wall_time = wall;
    let mut rig = Rig::new(c);
    let slow = Arc::new(FakeTransport::new().with_delay(Duration::from_secs(600)));
    slow.push_raw(haiku_reply("late"));
    rig.env.models = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&slow)));
    (rig, slow)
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
    drop(lock_store(&store).unwrap());
}

/// C4b: after the wall-time cap error, a dispatched function's primitive call through the
/// build's own metered executor is refused and never sent.
#[tokio::test(flavor = "multi_thread")]
async fn no_primitive_call_after_the_wall_time_cap() {
    let (mut rig, _slow) = hanging_rig(Duration::from_millis(200));
    let host_out = Arc::new(std::sync::Mutex::new(None));
    rig.env.host_out = Some(Arc::clone(&host_out));
    rig.prims.push_raw(haiku_reply("yes"));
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
    match run_lm_root(&rig, &host_out).await {
        Err(crate::implement::RunError::CostCap(CostCapError::Pipeline(c))) => {
            assert_eq!(c.cap, Cap::WallTime);
        }
        other => panic!("expected the closed budget's refusal, got {other:?}"),
    }
    assert_eq!(rig.prims.calls(), 0, "no primitive call was sent");
}

/// Runs the root that calls `lm` (morning 26) through the build's host environment, as a
/// dispatch still running after `build_cache` returned would.
async fn run_lm_root(
    rig: &Rig,
    host_out: &HostOut,
) -> Result<Result<crate::judge::CandidateRun, Vec<Feedback>>, crate::implement::RunError> {
    let (host, executor) = host_out.lock().unwrap().take().unwrap();
    let built = memo_build(
        &root_lm_rs(),
        &SourceGate::default(),
        rig.dir.path(),
        &build_config(),
    );
    let compiled = arc_host::CacheModule::compile(executor.engine(), &built.unwrap().bytes);
    let module = Arc::new(compiled.unwrap());
    let a = analysis_with(26);
    let root = a
        .plan
        .functions
        .iter()
        .find(|f| f.id == a.plan.root)
        .unwrap();
    let payload = (a.parameters.parameters.iter())
        .map(|p| (p.description.clone(), p.value.clone()))
        .collect();
    let library = FunctionLibrary::new(Arc::clone(&rig.env.embedder), &rig.env.host).unwrap();
    crate::implement::run_function(root, &module, payload, &host, library.registry(), false).await
}

/// X1: the up-front check measures the query, transcript and golden label as sent; exactly at
/// the cap passes (Phase 1 is asked), one escaped byte more is refused with nothing sent.
#[tokio::test(flavor = "multi_thread")]
async fn up_front_texts_are_measured_as_sent() {
    use crate::phases::tests::MIXED;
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

// ---- Round-1 review of PR #103 ----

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

/// C4 (reviewer-tests M2): once the save has started the deadline is not enforced: a save
/// held past the wall time still reports the written manifest as a success. Tokio's clock is
/// paused (a current-thread runtime, so no primitives client): it does not move while a
/// blocking task runs, so the pipeline takes no tokio time whatever the machine's load; the
/// test moves the clock past the deadline while the save is held.
#[tokio::test(start_paused = true)]
async fn a_save_past_the_wall_time_is_a_success() {
    let wall = Duration::from_secs(3600);
    let mut c = cfg(1);
    c.caps.max_wall_time = wall;
    let mut rig = Rig::new(c);
    rig.env.primitives = None;
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24));
    rig.script(&models, &[PASS; 5]);
    let barrier = Arc::new(std::sync::Barrier::new(2));
    rig.env.after_save = Some(Arc::clone(&barrier));
    let store = rig.store();
    let pending = build_cache(texts(), &store, rig.key(), &rig.env);
    let release = async {
        let b = Arc::clone(&barrier);
        tokio::task::spawn_blocking(move || {
            b.wait();
        })
        .await
        .unwrap();
        // In the save: the deadline passes before the save task returns.
        tokio::time::advance(wall * 2).await;
        let b = Arc::clone(&barrier);
        tokio::task::spawn_blocking(move || {
            b.wait();
        })
        .await
        .unwrap();
    };
    let (out, ()) = tokio::join!(pending, release);
    ok(out);
    assert!(store.join(MANIFEST_FILE).exists());
}

/// C4 (rust m2, reviewer-tests survivor): a runtime without tokio's time driver cannot enforce
/// the wall time: refused up front, before any call (not a panic mid-pipeline).
#[test]
fn a_runtime_without_timers_is_refused_up_front() {
    let rig = Rig::new(cfg(1));
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 8]);
    let rt = tokio::runtime::Builder::new_multi_thread().build().unwrap();
    let e = err(rt.block_on(build_cache(texts(), &rig.store(), rig.key(), &rig.env)));
    assert!(
        matches!(&e.error, BuildError::InvalidInput { problems }
            if problems.iter().any(|p| p.contains("time driver"))),
        "{e:?}"
    );
    assert_eq!(rig.requests(), (0, 0, 0));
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

/// C4b (security m1): a caller that drops the build future (its own timeout, Ctrl-C) ends the
/// build too: a dispatch still running gets no further primitive call.
#[tokio::test(flavor = "multi_thread")]
async fn no_primitive_call_after_the_build_future_is_dropped() {
    let (mut rig, slow) = hanging_rig(Duration::from_secs(600));
    let host_out = Arc::new(std::sync::Mutex::new(None));
    rig.env.host_out = Some(Arc::clone(&host_out));
    rig.prims.push_raw(haiku_reply("yes"));
    let mut pending = Box::pin(rig.build());
    while slow.calls() == 0 {
        tokio::select! {
            r = &mut pending => panic!("build ended early: {:?}", r.err()),
            () = tokio::time::sleep(Duration::from_millis(5)) => {}
        }
    }
    drop(pending);
    match run_lm_root(&rig, &host_out).await {
        Err(crate::implement::RunError::CostCap(CostCapError::Pipeline(c))) => {
            assert_eq!(c.cap, Cap::Ended);
        }
        other => panic!("expected the ended build's refusal, got {other:?}"),
    }
    assert_eq!(rig.prims.calls(), 0, "no primitive call was sent");
}

/// C4 (Codex M3): the wall time counts from the call; setup that used it all admits no model
/// call (the timeout would otherwise poll the pipeline once before looking at the clock).
#[tokio::test(flavor = "multi_thread")]
async fn setup_past_the_wall_time_admits_no_model_call() {
    let mut c = cfg(1);
    c.caps.max_wall_time = Duration::from_nanos(1);
    let rig = Rig::new(c);
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24));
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

/// Takes 8 s per candidate build, longer than the wall time below, then builds it.
fn sleepy_build(
    source: &str,
    gate: &SourceGate,
    cache: &Path,
    config: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    std::thread::sleep(Duration::from_secs(8));
    memo_build(source, gate, cache, config)
}

/// C4 (spec m2): the wall-time cap returns within the wall time plus 1 s also while a
/// candidate build is in flight.
#[tokio::test(flavor = "multi_thread")]
async fn wall_time_cap_returns_in_time_with_a_build_in_flight() {
    let mut c = cfg(1);
    c.caps.max_wall_time = Duration::from_secs(3);
    let mut rig = Rig::new(c);
    rig.env.build_fn = sleepy_build;
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 8]);
    let started = Instant::now();
    let e = err(rig.build().await);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(4), "returned after {took:?}");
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
    // A build was started and, taking 8 s, was still running at the 3 s deadline.
    assert_eq!(e.usage.candidate_builds, 1);
}

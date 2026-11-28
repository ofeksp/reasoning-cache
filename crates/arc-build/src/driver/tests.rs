//! `build_cache` (D46) on scripted fakes: B and T share the `models` fake (Phases 1–4, Phase 5
//! sources, then T's extractions), J has its own, the primitives client its own. Candidates are
//! built with the shared memoised real build (`test_support`), copied into each test's store.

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
use crate::artifacts::{Analysis, Decomposition, Parameter};
use crate::implement::Feedback;
use crate::prompts;
use crate::store::LoadEnv;
use crate::test_support::{
    ADD_RS, ENTRY_RS, GOLDEN, MULTIPLY_RS, PASS, QUERY, ROOT_DESC, TRANSCRIPT, analysis,
    build_config, cost_of, data, extracted, fail, helper_reply, memo_build, parameters_reply,
    patched, private_tempdir, root_lm_rs, script, seed_query, seed_texts,
};

const HAIKU: &str = "claude-haiku-5-5";

/// Phases 1–4 replies for `a`.
fn analysis_replies(a: &Analysis) -> Vec<String> {
    let plan = json!({
        "functions": a.plan.functions, "order": a.plan.order, "root": a.plan.root,
    });
    vec![
        serde_json::to_string(&a.isolation).unwrap(),
        decomposition_reply(&a.decomposition),
        parameters_reply(a),
        plan.to_string(),
    ]
}

/// `d` as B writes it (D61 e): an empty `children` (which the artifact omits) on every
/// operation, as the schema requires above the depth cap (these trees are shallow).
fn decomposition_reply(d: &Decomposition) -> String {
    fn fill(ops: &mut Value) {
        for op in ops.as_array_mut().into_iter().flatten() {
            let op = op.as_object_mut().unwrap();
            fill(op.entry("children").or_insert_with(|| json!([])));
        }
    }
    let mut value = serde_json::to_value(d).unwrap();
    fill(&mut value["operations"]);
    value.to_string()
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

/// One build's fakes and environment.
struct Rig {
    models: Arc<FakeTransport>,
    judge: Arc<FakeTransport>,
    prims: Arc<FakeTransport>,
    env: BuildEnv,
    dir: tempfile::TempDir,
    /// The seed query ([`QUERY`] unless [`Rig::seeded`] changed it).
    query: String,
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
        let mut env = BuildEnv::new(
            client(&models),
            client(&judge),
            embedder,
            EmbedderIdentity::for_tests(256),
            build_config(),
        )
        .with_build_fn(memo_build);
        env.builder = cfg;
        env.primitives = Some((client(&prims), LlmPrimitivesConfig::default()));
        Self {
            models,
            judge,
            prims,
            env,
            dir: private_tempdir(),
            query: QUERY.to_owned(),
        }
    }

    /// Builds with the query `a`'s template gives back with its seed values (D68 d).
    fn seeded(mut self, a: &Analysis) -> Self {
        self.query = seed_query(a);
        self
    }

    /// The seed problem's texts with this rig's query.
    fn texts(&self) -> RootTexts<'_> {
        RootTexts {
            query: &self.query,
            ..seed_texts()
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
        build_cache(self.texts(), &self.store(), self.key(), &self.env).await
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
            embedder_identity: self.env.embedder_identity.clone(),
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
    arc_host::function_build::component_file_name(source).into()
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
    models.extend([extracted(24, 0.5), extracted(24, 0.5)]);
    rig.script(&models, &[PASS; 6]);
    let out = ok(rig.build().await);
    // Phases 1–4, three sources, two T rounds; J: three functions and stage 1 (both rounds
    // recover the Phase 3 values, so J's pass is reused, D56).
    assert_eq!(rig.requests(), (9, 4, 0));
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
    // Every call charged its actual cost at the bundled prices (13 replies of 100/50 tokens).
    assert_eq!(out.spent, MicroUsd(13 * cost_of(50).0));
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

/// M5/10b2 B5: a saved build exposes each accepted function's Phase 5 case in registration
/// order: the input it ran with (a helper's `test_inputs`, the root's Phase 3 values) and the
/// outputs J accepted.
#[tokio::test(flavor = "multi_thread")]
async fn a_saved_build_exposes_each_functions_phase5_case() {
    let rig = Rig::new(cfg(2));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.extend([extracted(24, 0.5), extracted(24, 0.5)]);
    rig.script(&models, &[PASS; 6]);
    let out = ok(rig.build().await);
    let tests = out.tests();
    let ids: Vec<&str> = tests.iter().map(|t| t.function.as_str()).collect();
    assert_eq!(ids, ["multiply", "add", "total"]);
    let described: Vec<&String> = tests.iter().map(|t| &t.description).collect();
    assert_eq!(described, out.functions.iter().collect::<Vec<_>>());
    let cases: Vec<(Value, Value)> = (tests.iter())
        .map(|t| {
            assert_eq!(t.cases.len(), 1, "{}", t.function);
            (t.cases[0].input.clone(), t.cases[0].output.clone())
        })
        .collect();
    assert_eq!(
        cases[0].0,
        json!({"quantity to multiply": 24, "fraction to multiply by": 0.5})
    );
    assert_eq!(cases[2].0[ROOT_INPUT_MORNING], json!(24));
    // The outputs J accepted, values included (Codex r1 #7).
    let outputs: Vec<&Value> = cases.iter().map(|(_, output)| output).collect();
    assert_eq!(
        outputs,
        [
            &json!({"the product": 12}),
            &json!({"the sum": 7}),
            &json!({"total apples picked": 36}),
        ]
    );
}

/// The root's first input (Phase 3's morning amount).
const ROOT_INPUT_MORNING: &str = crate::test_support::MORNING;

/// C1 (D67 b; reviewer-tests r1 m1): the saved provenance says what this build ran with:
/// primitives on (the rig has a primitives client) or off, J's chain from the judge client, the
/// declared S id.
#[tokio::test(flavor = "multi_thread")]
async fn build_records_primitives_judge_and_source() {
    for with_primitives in [true, false] {
        let mut rig = Rig::new(cfg(1));
        let mut roles = RoleConfigs::defaults();
        roles.get_mut(Role::Judge).fallbacks = vec!["claude-haiku-5-5".into()];
        rig.env.judge = Arc::new(LlmClient::fake(roles, Arc::clone(&rig.judge)));
        rig.env.source_model = Some("claude-src-1".into());
        if !with_primitives {
            rig.env.primitives = None;
        }
        let mut models = attempt_replies(&analysis(), ENTRY_RS);
        models.push(extracted(24, 0.5));
        rig.script(&models, &[PASS; 6]);
        ok(rig.build().await);
        let p = rig.load().provenance;
        assert_eq!(p.primitives(), with_primitives);
        let judge = p.model(Role::Judge).unwrap();
        assert_eq!(judge.1, &["claude-haiku-5-5".to_owned()][..]);
        assert_eq!(p.model(Role::Builder).unwrap().1, &[] as &[String]);
        assert_eq!(p.model(Role::Source).unwrap().0, "claude-src-1");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn d2_caller_errors_are_refused_before_any_call() {
    type Setup = Box<dyn Fn(&mut BuildEnv) -> RootTexts<'static>>;
    // Each case breaks one thing of a setup that otherwise builds (scripted in full), and must
    // be refused for that reason, with nothing sent and no store directory created.
    let cases: Vec<(&str, &str, Setup)> = vec![
        (
            "declared S id outside the pattern (D67 b)",
            "a source model id is not of the form [A-Za-z0-9._:-]{1,64}",
            Box::new(|e| {
                e.source_model = Some("claude opus".into());
                seed_texts()
            }),
        ),
        (
            "key-like declared S id (D67 b)",
            "provenance: it may hold a secret (an API key)",
            Box::new(|e| {
                e.source_model = Some("sk-ant-api03-SYNTHETICTESTKEY".into());
                seed_texts()
            }),
        ),
        (
            "query naming the key header (D67 b, security r2 L3)",
            "the query may hold a secret (an API key)",
            Box::new(|_| RootTexts {
                query: "Maya sends the X-API-Key header 24 times; how many headers?",
                ..seed_texts()
            }),
        ),
        (
            "transcript with a key-like token (D67 b)",
            "the transcript may hold a secret (an API key)",
            Box::new(|_| RootTexts {
                transcript: "First, sk-ant-SYNTHETIC; then 24 + 12 = 36.",
                ..seed_texts()
            }),
        ),
        (
            "embedder identity of another dimension (D67 b)",
            "the embedder identity has dimension 128, the embedder 256",
            Box::new(|e| {
                e.embedder_identity = EmbedderIdentity::for_tests(128);
                seed_texts()
            }),
        ),
        (
            "blank query",
            "the query is empty",
            Box::new(|_| RootTexts {
                query: "  ",
                ..seed_texts()
            }),
        ),
        (
            "blank golden",
            "the golden label is empty",
            Box::new(|_| RootTexts {
                golden: "",
                ..seed_texts()
            }),
        ),
        (
            "long transcript",
            "the transcript is at least 67 bytes as sent, over the cap of 8",
            Box::new(|e| {
                e.builder.max_transcript_bytes = 8;
                seed_texts()
            }),
        ),
        (
            "long golden",
            "the golden label is at least 18 bytes as sent, over the cap of 8",
            Box::new(|e| {
                e.builder.max_text_bytes = 8;
                seed_texts()
            }),
        ),
        (
            "attempts 0",
            "build_attempts must be at least 1",
            Box::new(|e| {
                e.builder.build_attempts = 0;
                seed_texts()
            }),
        ),
        (
            "attempts 4",
            "build_attempts 4 is above 3",
            Box::new(|e| {
                e.builder.build_attempts = 4;
                seed_texts()
            }),
        ),
        (
            "bad threshold",
            "min_score",
            Box::new(|e| {
                e.entry_min_score = 2.0;
                seed_texts()
            }),
        ),
        // M4/15b D (C9): an invalid context config, before any paid phase.
        (
            "context score 2.0",
            "load_min_score 2 is not a cosine score in [-1, 1]",
            Box::new(|e| {
                e.context.load_min_score = 2.0;
                seed_texts()
            }),
        ),
        (
            "context score NaN",
            "load_min_score NaN is not a cosine score in [-1, 1]",
            Box::new(|e| {
                e.context.load_min_score = f32::NAN;
                seed_texts()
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
                seed_texts()
            }),
        ),
        (
            "bad host config",
            "invalid host config: max_primitive_calls",
            Box::new(|e| {
                e.host.max_primitive_calls = 0;
                seed_texts()
            }),
        ),
    ];
    for (what, needle, setup) in cases {
        let mut rig = Rig::new(cfg(1));
        let mut models = attempt_replies(&analysis(), ENTRY_RS);
        models.push(extracted(24, 0.5));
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
    models.push(extracted(24, 0.5));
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
    let e = err(build_cache(seed_texts(), &real, rig.key(), &rig.env).await);
    assert!(
        matches!(&e.error, BuildError::StoreDir(s) if matches!(**s, StoreError::UnsafeDir { problem: FileProblem::Writable, .. })),
        "{e:?}"
    );
    assert_eq!(rig.requests(), (0, 0, 0));
    assert!(!real.join(LOCK_FILE).exists());
    // A missing store directory and its ancestors are created 0700.
    let nested = rig.dir.path().join("a/b/store");
    let guard = lock_store(&nested, &rig.key()).unwrap();
    for dir in [rig.dir.path().join("a"), nested.clone()] {
        let mode = fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
    }
    drop(guard);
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
    assert_eq!(e.spent, MicroUsd(11 * cost_of(50).0));
    // M4/15b E: nothing was in flight when it ended.
    assert_eq!(e.reserved, MicroUsd::ZERO);
    assert!(!e.to_string().contains("reserved"), "{e}");
    assert!(!rig.store().join(MANIFEST_FILE).exists());
    assert!(rig.wasm_files().is_empty(), "{:?}", rig.wasm_files());
    assert!(rig.store().join(LOCK_FILE).is_file());

    // Stage 2 fails (T's values make J fail), one attempt.
    let rig = Rig::new(cfg(1));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(25, 0.5));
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
    models.push(extracted(24, 0.5));
    let critique = fail(&["try again"]);
    rig.script(
        &models,
        &[PASS, PASS, PASS, &critique, PASS, PASS, PASS, PASS, PASS],
    );
    let out = ok(rig.build().await);
    assert_eq!(out.attempts, 2);
    // The second attempt's Stage 2 repeats its Stage 1 evidence: no J call (D56).
    assert_eq!(rig.requests(), (15, 8, 0));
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

/// D46 e: a failed build leaves no component; a successful one leaves exactly the listed ones.
/// M5/02b A3 (security round 1 M1): a store holding a component file it did not publish (here
/// `multiply`'s real component planted under `add`'s name, a hand-made or copied file) is
/// refused before any call, and the file is left as it was.
#[tokio::test(flavor = "multi_thread")]
async fn d6_sweep_keeps_listed_components_and_planted_ones_are_refused() {
    let rig = Rig::new(cfg(1));
    let store = rig.store();
    fs::create_dir(&store).unwrap();
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
    // A failed build: nothing stays.
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS, PASS, PASS, &fail(&["no"])]);
    err(rig.build().await);
    assert_eq!(rig.wasm_files(), BTreeSet::new());
    // A planted component: refused before any call, left untouched.
    let planted = store.join(wasm_name(ADD_RS));
    let multiply = memo_build(MULTIPLY_RS, &SourceGate::default(), &store, &build_config());
    fs::write(&planted, &multiply.unwrap().bytes).unwrap();
    let rig2 = Rig::new(cfg(1));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24, 0.5));
    rig2.script(&models, &[PASS; 5]);
    let e = err(build_cache(seed_texts(), &store, rig2.key(), &rig2.env).await);
    assert!(
        matches!(e.error, BuildError::LeftoverComponents { count: 1, .. }),
        "{e:?}"
    );
    assert_eq!(rig2.requests(), (0, 0, 0), "refused before any call");
    let planted_bytes = fs::read(&planted).unwrap();
    assert_eq!(
        planted_bytes,
        memo_build(MULTIPLY_RS, &SourceGate::default(), &store, &build_config())
            .unwrap()
            .bytes
    );
    // Without it, a successful build: exactly the listed components.
    fs::remove_file(&planted).unwrap();
    let out = ok(build_cache(seed_texts(), &store, rig2.key(), &rig2.env).await);
    assert_eq!(out.attempts, 1);
    let expected: BTreeSet<OsString> = [MULTIPLY_RS, ADD_RS, ENTRY_RS]
        .iter()
        .map(|s| wasm_name(s))
        .collect();
    assert_eq!(rig.wasm_files(), expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn m1_m2_m4_primitive_calls_in_phase_5_and_root_runs_are_charged() {
    let rig = Rig::new(cfg(1)).seeded(&analysis_with(26));
    let root = root_lm_rs();
    let a = analysis_with(26);
    let mut models = attempt_replies(&a, &root);
    models.push(extracted(26, 0.5));
    rig.script(&models, &[PASS; 5]);
    for _ in 0..3 {
        rig.prims.push_raw(haiku_reply("yes"));
    }
    let out = ok(rig.build().await);
    // The root's Phase 5 run, its Stage 1 run and its Stage 2 run each called `lm` once; the
    // Stage 2 run repeats Stage 1's evidence, so J's pass is reused (D56).
    assert_eq!(rig.requests(), (8, 4, 3));
    assert_eq!(out.spent, MicroUsd(12 * cost_of(50).0 + 3 * haiku_cost()));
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
    let mut rig = Rig::new(cfg(1)).seeded(&analysis_with(26));
    refusing(&mut rig);
    let root = root_lm_rs();
    let mut models = attempt_replies(&analysis_with(26), &root);
    models.push(extracted(26, 0.5));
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
    models.extend([extracted(26, 0.5), extracted(26, 0.5)]);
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

#[tokio::test(flavor = "multi_thread")]
async fn d4_retry_success_sweeps_a_first_attempt_only_component() {
    let mut c = cfg(1);
    c.build_attempts = 2;
    let rig = Rig::new(c);
    // The first attempt's root source differs from the second's.
    let mut models = attempt_replies(&analysis(), &root_lm_rs());
    models.extend(attempt_replies(&analysis(), ENTRY_RS));
    models.push(extracted(24, 0.5));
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
    let again = lock_store(&rig.store(), &crate::test_support::scratch_key());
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

/// 09c C1 (#223 Codex B1; D68 d): built through the scripted build fakes, a Phase 3 template
/// that says something else than the seed query ("loses" for "picks") is re-asked until Phase
/// 3 fails, so it never reaches the saved cache: a "loses" question can never get the "picks"
/// answer as a witnessed, fast-accepted hit. The same build with the template that gives back
/// the query saves (d1).
#[tokio::test(flavor = "multi_thread")]
async fn changed_operator_in_registered_template_cannot_authorize_witnessed_hit() {
    let c = cfg(1);
    let tries = usize::try_from(c.max_format_retries).unwrap() + 1;
    let rig = Rig::new(c);
    let mut wrong = analysis();
    let template = &mut wrong.parameters.template;
    *template = template.replace("picks", "loses");
    let replies = analysis_replies(&wrong);
    let mut models = replies[..2].to_vec();
    models.extend(std::iter::repeat_n(replies[2].clone(), tries));
    rig.script(&models, &[]);
    let e = err(rig.build().await);
    let BuildError::Phase(phase) = &e.error else {
        panic!("expected a Phase 3 failure, got {e:?}")
    };
    let PhaseError::Invalid {
        phase: Phase::Parameters,
        problems,
        ..
    } = &**phase
    else {
        panic!("expected Phase 3 invalid, got {phase:?}")
    };
    assert!(
        problems
            .iter()
            .any(|p| p.contains("does not give back the query")),
        "{problems:?}"
    );
    assert_eq!(rig.requests(), (2 + tries, 0, 0));
    assert!(!rig.store().join(MANIFEST_FILE).exists());
    assert!(rig.wasm_files().is_empty());
}

/// The lm call of `root_lm_rs`, made to fail the run with the host's error (`?`).
fn root_lm_propagating() -> String {
    let root = patched(
        &root_lm_rs(),
        "let said = host::lm(\"say yes\");",
        "let said = host::lm(\"say yes\").map_err(Error::Host)?;",
    );
    assert!(
        root.contains("map_err(Error::Host)?;"),
        "the guest propagates the refusal"
    );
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
    let mut rig = Rig::new(cfg(1)).seeded(&analysis_with(26));
    refusing_primitives(&mut rig);
    let mut models = attempt_replies(&analysis_with(26), &root_lm_propagating());
    // What B would be asked for next if the refusal became feedback.
    models.push(json!({ "source": ENTRY_RS }).to_string());
    models.push(extracted(26, 0.5));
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
    let rig = Rig::new(cfg(1)).seeded(&analysis_with(26));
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
    let mut pending = Box::pin(build_cache(rig.texts(), &store, rig.key(), &env));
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
    drop(lock_store(&store, &crate::test_support::scratch_key()).unwrap());
}

/// Builds as `memo_build`; once the root is built, overwrites the component `multiply`
/// published at its acceptance, so the final `CacheStore::save` refuses its digest (the store
/// must stay usable for the root's own publication, M5/02b A2).
fn build_then_break_store(
    source: &str,
    gate: &SourceGate,
    dir: &Path,
    cfg: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    let built = memo_build(source, gate, dir, cfg);
    if source.contains("host::lm") {
        fs::write(dir.join(wasm_name(MULTIPLY_RS)), b"TAMPERED").unwrap();
    }
    built
}

#[tokio::test(flavor = "multi_thread")]
async fn d6_a_failed_save_sweeps_every_component() {
    let mut rig = Rig::new(cfg(1));
    rig.env = rig.env.clone().with_build_fn(build_then_break_store);
    let mut models = attempt_replies(&analysis(), &root_lm_rs());
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 5]);
    let e = err(rig.build().await);
    assert!(matches!(e.error, BuildError::Store(_)), "{e:?}");
    assert!(rig.wasm_files().is_empty(), "{:?}", rig.wasm_files());
    assert!(!rig.store().join(MANIFEST_FILE).exists());
    drop(lock_store(&rig.store(), &crate::test_support::scratch_key()).unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn d6_a_future_dropped_during_the_save_leaves_a_loadable_store() {
    let mut rig = Rig::new(cfg(1));
    let barrier = Arc::new(std::sync::Barrier::new(2));
    rig.env.after_save = Some(Arc::clone(&barrier));
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 5]);
    let store = rig.store();
    let mut pending = Box::pin(build_cache(seed_texts(), &store, rig.key(), &rig.env));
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
    assert!(matches!(
        lock_store(&store, &crate::test_support::scratch_key()),
        Err(BuildError::Locked { .. })
    ));
    let b = Arc::clone(&barrier);
    tokio::task::spawn_blocking(move || {
        b.wait();
    })
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match lock_store(&store, &crate::test_support::scratch_key()) {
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
/// T extracts `27`, then `28`, so each round's evidence differs from every earlier run and J
/// judges it (no D56 reuse in these cap tests).
fn usage_rig(caps: PipelineCaps) -> (Rig, Vec<String>) {
    let mut c = cfg(2);
    c.caps = caps;
    let rig = Rig::new(c).seeded(&analysis_with(26));
    let mut models = attempt_replies(&analysis_with(26), &root_lm_rs());
    models.extend([extracted(27, 0.5), extracted(28, 0.5)]);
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
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 5]);
    let out = ok(rig.build().await);
    // Stage 2 repeats Stage 1's evidence: no J call for it (D56).
    assert_eq!((out.attempts, rig.requests()), (2, (13, 4, 0)));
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

// ---- Round-1 review of PR #103 ----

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
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 5]);
    let barrier = Arc::new(std::sync::Barrier::new(2));
    rig.env.after_save = Some(Arc::clone(&barrier));
    let store = rig.store();
    let pending = build_cache(seed_texts(), &store, rig.key(), &rig.env);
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

/// M4/15b K (D58 c): `build_cache` refuses a store directory holding the signing key's
/// directory before the store or its lock file is created and before any call.
#[tokio::test(flavor = "multi_thread")]
async fn a_store_holding_the_key_directory_is_refused_up_front() {
    let rig = Rig::new(cfg(1));
    let key = rig.key();
    for store in [key.dir().to_owned(), rig.dir.path().to_owned()] {
        let e = err(build_cache(seed_texts(), &store, key.clone(), &rig.env).await);
        assert!(
            matches!(&e.error, BuildError::StoreDir(s) if matches!(**s, StoreError::HoldsKey { .. })),
            "{e:?}"
        );
        assert!(!store.join(LOCK_FILE).exists());
        assert_eq!((e.attempts, e.spent), (0, MicroUsd::ZERO));
    }
    // Codex 2 (round 1): `..` over a missing component would resolve into the key directory
    // once created: refused before anything is created.
    let dotted = key.dir().join("new").join("..");
    let e = err(build_cache(seed_texts(), &dotted, key.clone(), &rig.env).await);
    assert!(
        matches!(&e.error, BuildError::StoreDir(s) if matches!(**s, StoreError::ParentTraversal { .. })),
        "{e:?}"
    );
    assert!(!key.dir().join("new").exists());
    assert!(!key.dir().join(LOCK_FILE).exists());
    // The directory as opened is checked again before the lock file (a path swapped after the
    // first check): `lock_store` alone refuses the key's directory.
    let locked = lock_store(key.dir(), &key);
    assert!(
        matches!(&locked, Err(BuildError::StoreDir(s)) if matches!(**s, StoreError::HoldsKey { .. })),
        "{:?}",
        locked.err()
    );
    assert!(!key.dir().join(LOCK_FILE).exists());
    assert_eq!(rig.requests(), (0, 0, 0));
}

/// M4/15b E (C8): a wall-time stop while the root's Phase 5 run holds a primitive call in its
/// blocking dispatch reports that call's estimate as reserved, next to the settled spend, and
/// shows it; spent plus reserved is what the build can still be charged. The memoised builds
/// are warmed first; the wall time starts short and doubles only when this machine did not
/// reach the primitive call within it (round 1, n3), and the call outlasts it.
#[tokio::test(flavor = "multi_thread")]
async fn timeout_reports_reserved_in_flight_spend() {
    let root = root_lm_rs();
    let warm = private_tempdir();
    for source in [MULTIPLY_RS, ADD_RS, root.as_str()] {
        memo_build(source, &SourceGate::default(), warm.path(), &build_config()).unwrap();
    }
    for secs in [1, 2, 4, 8, 16] {
        let wall = Duration::from_secs(secs);
        let mut c = cfg(1);
        c.caps.max_wall_time = wall;
        let mut rig = Rig::new(c).seeded(&analysis_with(26));
        let slow = Arc::new(FakeTransport::new().with_delay(wall + Duration::from_secs(1)));
        slow.push_raw(haiku_reply("late"));
        let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&slow)));
        rig.env.primitives = Some((client, LlmPrimitivesConfig::default()));
        rig.script(&attempt_replies(&analysis_with(26), &root), &[PASS; 5]);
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
        if slow.calls() == 0 && secs < 16 {
            continue; // The wall time ended before the root ran: try a longer one.
        }
        assert_eq!(slow.calls(), 1, "the root's primitive call was in flight");
        assert!(e.reserved > MicroUsd::ZERO, "{e:?}");
        // Phases 1–4, three sources and two J calls settled; the primitive is only reserved.
        assert_eq!(rig.requests().0, 7);
        assert_eq!(e.spent, MicroUsd(9 * cost_of(50).0));
        let shown = e.to_string();
        let note = format!(
            "spent {} (+{} still reserved by calls in flight)",
            e.spent, e.reserved
        );
        assert!(shown.contains(&note), "{shown}");
        return;
    }
}

/// M4/15b H (C7, round 1 tests m4): `build_cache` gives the budget its deadline, so a call
/// after the wall time is refused even when tokio's timer has not fired. Tokio's clock is
/// paused (it does not move while a blocking build runs) while each build takes 3 s of real
/// time past a 2 s cap: the first J call after the first build is refused and never sent.
#[tokio::test(start_paused = true)]
async fn a_call_past_the_deadline_is_refused_before_the_timer_fires() {
    let mut c = cfg(1);
    c.caps.max_wall_time = Duration::from_secs(2);
    let mut rig = Rig::new(c);
    rig.env.primitives = None;
    rig.env.build_fn = |source, gate, cache, config| {
        std::thread::sleep(Duration::from_secs(3));
        memo_build(source, gate, cache, config)
    };
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 5]);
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
    assert_eq!(rig.requests(), (5, 0, 0), "no J call after the deadline");
    assert_eq!(e.usage.candidate_builds, 1);
}

/// M4/15b G (D56, round 1 Codex 6): a Stage 2 round with the same parameters and outputs as
/// Stage 1 but different narration (the primitive answers differently) is judged, and J's
/// fail fails the round.
#[tokio::test(flavor = "multi_thread")]
async fn a_narration_only_difference_is_judged() {
    let rig = Rig::new(cfg(1)).seeded(&analysis_with(26));
    let mut models = attempt_replies(&analysis_with(26), &root_lm_rs());
    models.push(extracted(26, 0.5));
    let critique = fail(&["NARRATION-CRITIQUE"]);
    rig.script(&models, &[PASS, PASS, PASS, PASS, &critique]);
    for said in ["yes", "yes", "no"] {
        rig.prims.push_raw(haiku_reply(said));
    }
    let e = err(rig.build().await);
    match &e.error {
        BuildError::RootFailed { failure, .. } => {
            assert_eq!(failure.stage, RootStage::Extraction { round: 0 });
        }
        other => panic!("{other:?}"),
    }
    let j = rig.judge.requests();
    assert_eq!(j.len(), 5);
    let (stage1, stage2) = (&data(&j[3])["function"], &data(&j[4])["function"]);
    assert_eq!(stage1["inputs"], stage2["inputs"]);
    assert_eq!(stage1["outputs"], stage2["outputs"]);
    assert_ne!(stage1["narration"], stage2["narration"]);
    let said = |run: &Value, word: &str| {
        let lines = run["narration"].as_array().unwrap();
        lines
            .iter()
            .any(|l| l.as_str().unwrap().contains(&format!("{word:?}")))
    };
    assert!(
        said(stage1, "yes") && said(stage2, "no"),
        "{stage1} / {stage2}"
    );
}

mod input_scan;
mod live_b;
mod pure_tests;
mod secrets;
mod staging;
mod summary;

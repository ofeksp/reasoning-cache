//! Store tests (D45, M4/05): save, load and every refusal of the slice's criteria S1–S3, L1–L7,
//! plus the signed manifest and the store key (D45 c, review round 1). The library holds the
//! gsm8k fixture functions (real components, built once by `test_support`'s memoised build),
//! copied into each test's own private store directory, and an alias (D41 c, D13 many → one);
//! the entry points come from a real `validate_root` with scripted T and J. Each fixture signs
//! with its own key in its own private directory, never the user's.

// `BuilderConfig` and `HostConfig` are `#[non_exhaustive]`; tests set fields on defaults.
#![allow(
    clippy::field_reassign_with_default,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::type_complexity
)]

use arc_core::Outputs;
use arc_embed::FakeEmbedder;
use arc_host::{FunctionBuildConfig, FunctionRegistry, HostConfig};
use arc_llm::{FakeTransport, RoleConfigs};
use serde_json::{Value, json};

use super::*;
use crate::implement::{HostEnv, run_function};
use crate::prompts::sent_text_len;
use crate::root::{RootTexts, RootValidation};
use crate::test_support::{
    ADD_AGAIN, ADD_DESC, ADD_RS, ENTRY_RS, FailOn, MULTIPLY_DESC, MULTIPLY_RS, PASS, ROOT_DESC,
    TRANSCRIPT, analysis, build_config, builder_with, cache_dir, judge_with, memo_build,
    phase3_reply, private_tempdir, script,
};

const QUERY: &str = "STORE-QUERY Maya picks 24 apples in the morning and 0.5 times as many in \
                     the afternoon. How many apples does she pick?";
const GOLDEN: &str = "36";

/// The shared, never-replaced component of `source` (built once per build key).
pub(crate) fn shared_component(source: &str) -> PathBuf {
    memo_build(
        source,
        &SourceGate::default(),
        &cache_dir(),
        &build_config(),
    )
    .unwrap()
    .path
}

/// A built cache in its own private store directory, with its own key.
struct Fixture {
    dir: tempfile::TempDir,
    _key_dir: tempfile::TempDir,
    key: StoreKey,
    exec: Arc<Executor>,
    embedder: Arc<dyn Embedder>,
    env: HostEnv,
    config: Arc<BuilderConfig>,
    library: FunctionLibrary,
    entries: EntryPoints,
}

impl Fixture {
    fn store(&self) -> CacheStore {
        CacheStore::new(self.dir.path(), self.key.clone())
    }

    fn load_env(&self) -> LoadEnv {
        LoadEnv {
            executor: Arc::clone(&self.exec),
            gate: Arc::new(SourceGate::default()),
            config: Arc::clone(&self.config),
            embedder: Arc::clone(&self.embedder),
            embedder_identity: EmbedderIdentity::for_tests(256),
            entry_min_score: 0.5,
        }
    }

    fn load(&self) -> Result<LoadedCache, StoreError> {
        self.store().load(&self.load_env())
    }

    fn save(&self) {
        self.try_save(&self.library, &self.entries).unwrap();
    }

    fn try_save(&self, library: &FunctionLibrary, entries: &EntryPoints) -> Result<(), StoreError> {
        self.store()
            .save(library, entries, &self.exec, &provenance(None))
    }

    fn manifest_path(&self) -> PathBuf {
        self.dir.path().join(MANIFEST_FILE)
    }

    /// The signed manifest's JSON.
    fn manifest(&self) -> Value {
        let file = fs::read(self.manifest_path()).unwrap();
        serde_json::from_slice(self.key.verify(&file).unwrap()).unwrap()
    }

    /// Rewrites the manifest after `change` and **re-signs** it with the fixture's key, so the
    /// checks after the MAC are reached (a hand edit by the key's owner).
    fn edit(&self, change: impl FnOnce(&mut Value)) {
        let mut m = self.manifest();
        change(&mut m);
        self.write_signed(&serde_json::to_vec(&m).unwrap());
    }

    fn write_signed(&self, body: &[u8]) {
        fs::write(self.manifest_path(), self.key.sign(body)).unwrap();
    }

    fn component(&self, source: &str) -> PathBuf {
        self.dir.path().join(component_file_name(source))
    }

    /// The manifest's function record index for `description`.
    fn function_index(&self, description: &str) -> usize {
        let m = self.manifest();
        let functions = m["functions"].as_array().unwrap();
        (functions.iter())
            .position(|f| f["description"] == description)
            .unwrap()
    }

    fn library_in(&self, change: impl Fn(&str, &mut LibraryEntry)) -> FunctionLibrary {
        library_in(&self.exec, &self.embedder, self.dir.path(), change)
    }
}

/// The functions of the fixture library: description, source.
const FUNCTIONS: [(&str, &str); 4] = [
    (MULTIPLY_DESC, MULTIPLY_RS),
    (ADD_DESC, ADD_RS),
    (ADD_AGAIN, ADD_RS),
    (ROOT_DESC, ENTRY_RS),
];

/// A library over `exec` whose components are in `dir`; `change` may alter each entry.
fn library_in(
    exec: &Executor,
    embedder: &Arc<dyn Embedder>,
    dir: &Path,
    change: impl Fn(&str, &mut LibraryEntry),
) -> FunctionLibrary {
    let plan = analysis().plan;
    let mut library = FunctionLibrary::new(Arc::clone(embedder), exec.config()).unwrap();
    let mut modules: BTreeMap<&str, Arc<CacheModule>> = BTreeMap::new();
    for (desc, source) in FUNCTIONS {
        // Copy first, then compile what is in the store, so module and file always agree.
        let dest = dir.join(component_file_name(source));
        if !dest.exists() {
            fs::copy(shared_component(source), &dest).unwrap();
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let module = Arc::clone(modules.entry(source).or_insert_with(|| {
            let bytes = fs::read(&dest).unwrap();
            Arc::new(CacheModule::compile(exec.engine(), &bytes).unwrap())
        }));
        let planned = plan.functions.iter().find(|f| f.description == desc);
        let mut entry = LibraryEntry {
            source: source.to_owned(),
            inputs: planned.map_or_default(|f| f.inputs.clone()),
            outputs: planned.map_or_default(|f| f.outputs.clone()),
            component: dest,
            digest: module.digest(),
        };
        change(desc, &mut entry);
        library.insert(desc, module, entry);
    }
    library
}

/// A fresh key in its own private directory.
fn test_key() -> (tempfile::TempDir, StoreKey) {
    let dir = private_tempdir();
    let key = StoreKey::at(&dir.path().join("keys").join("store.key")).unwrap();
    (dir, key)
}

async fn fixture() -> Fixture {
    fixture_with(analysis()).await
}

/// [`fixture`] whose root was validated for analysis `a`.
async fn fixture_with(a: crate::Analysis) -> Fixture {
    let dir = private_tempdir();
    let (key_dir, key) = test_key();
    let exec = Arc::new(Executor::new(&HostConfig::default()).unwrap());
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(256).unwrap());
    let library = library_in(&exec, &embedder, dir.path(), |_, _| {});
    let env = HostEnv::new(
        Arc::clone(&exec),
        Arc::clone(&embedder),
        SourceGate::default(),
        FunctionBuildConfig::new(dir.path()),
        dir.path().to_owned(),
    );
    let (t, j) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&t, &[&phase3_reply()]);
    script(&j, &[PASS, PASS]);
    let mut config = BuilderConfig::default();
    config.extraction_round_trips = 1;
    config.max_format_retries = 0;
    let b = builder_with(&t, RoleConfigs::defaults(), config.clone());
    let judge = judge_with(&b, &j, config.clone());
    let texts = RootTexts {
        query: QUERY,
        transcript: TRANSCRIPT,
        golden: GOLDEN,
    };
    let validated = b.validate_root(&a, texts, &env, &judge, &library);
    let Ok(RootValidation::Passed(root)) = validated.await else {
        panic!("the fixture root did not validate");
    };
    let mut entries = EntryPoints::new(Arc::clone(&embedder), 0.5).unwrap();
    entries.register(&root).await.unwrap();
    Fixture {
        dir,
        _key_dir: key_dir,
        key,
        exec,
        embedder,
        env,
        config: Arc::new(config),
        library,
        entries,
    }
}

fn template() -> String {
    analysis().parameters.template
}

/// Runs the root of `library` on the Phase 3 values.
async fn run_root(f: &Fixture, library: &FunctionLibrary) -> crate::judge::CandidateRun {
    let a = analysis();
    let root = a
        .plan
        .functions
        .iter()
        .find(|p| p.id == a.plan.root)
        .unwrap();
    let module = library.registry().get_exact(ROOT_DESC).unwrap();
    let payload: Outputs = (a.parameters.parameters.iter())
        .map(|p| (p.description.clone(), p.value.clone()))
        .collect();
    let run = run_function(root, module, payload, &f.env, library.registry(), false);
    run.await.unwrap().unwrap()
}

fn files_in(dir: &Path) -> BTreeSet<String> {
    (fs::read_dir(dir).unwrap())
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

/// `path` with a trailing `/`.
fn with_slash(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push("/");
    PathBuf::from(s)
}

/// Sets the process umask until dropped, then restores the previous one. nextest runs each
/// test in its own process; under plain `cargo test` threads the umask is still process-wide.
struct Umask(Mode);

impl Umask {
    fn set(bits: rustix::fs::RawMode) -> Self {
        Self(rustix::process::umask(Mode::from_raw_mode(bits)))
    }
}

impl Drop for Umask {
    fn drop(&mut self) {
        rustix::process::umask(self.0);
    }
}

#[track_caller]
fn assert_entry_err(r: Result<LoadedCache, StoreError>, problem: EntryProblem) {
    match r {
        Err(StoreError::Entry {
            template: t,
            problem: p,
        }) => {
            assert_eq!(p, problem);
            assert_eq!(t, clip(&template()));
        }
        other => panic!("expected Entry({problem}), got {other:?}"),
    }
}

#[track_caller]
fn assert_unsafe_file(r: Result<LoadedCache, StoreError>, path: &Path, problem: FileProblem) {
    match r {
        Err(StoreError::UnsafeFile {
            path: p,
            problem: q,
        }) => {
            assert_eq!((p.as_path(), q), (path, problem));
        }
        other => panic!("expected UnsafeFile({problem}), got {other:?}"),
    }
}

/// S1, L1: the manifest lists every description and entry; the loaded cache resolves the same
/// descriptions and keys (exactly and by similarity) to the same digests and records, and the
/// loaded root dispatches to the same outputs.
#[tokio::test]
async fn round_trip_resolves_and_dispatches() {
    let f = fixture().await;
    f.save();
    let m = f.manifest();
    assert_eq!(
        (m["format"].as_str(), m["version"].as_u64()),
        (Some(FORMAT), Some(VERSION))
    );
    let functions = m["functions"].as_array().unwrap();
    assert_eq!(functions.len(), FUNCTIONS.len());
    for (desc, source) in FUNCTIONS {
        let rec = &functions[f.function_index(desc)];
        let entry = f.library.entry(desc).unwrap();
        assert_eq!(rec["source"], source);
        assert_eq!(rec["inputs"], json!(entry.inputs));
        assert_eq!(rec["outputs"], json!(entry.outputs));
        assert_eq!(rec["component"], component_file_name(source));
        assert_eq!(rec["digest"], entry.digest.to_string());
    }
    let e = &m["entry_points"][0];
    assert_eq!(m["entry_points"].as_array().unwrap().len(), 1);
    assert_eq!(
        (e["template"].as_str(), e["query"].as_str()),
        (Some(template().as_str()), Some(QUERY))
    );
    assert_eq!(e["root"], ROOT_DESC);
    assert_eq!(e["component"], component_file_name(ENTRY_RS));

    let loaded = f.load().unwrap();
    let (before, after) = (f.library.registry(), loaded.library.registry());
    assert_eq!(after.len(), before.len());
    for (desc, _) in FUNCTIONS {
        let digest = |r: &FunctionRegistry| r.get_exact(desc).unwrap().digest();
        assert_eq!(digest(after), digest(before), "{desc}");
        assert_eq!(loaded.library.entry(desc), f.library.entry(desc));
        let component = &loaded.library.entry(desc).unwrap().component;
        assert!(component.starts_with(f.dir.path()));
    }
    for query in [
        ADD_DESC,
        "add up two amounts",
        "multiply by a fraction",
        QUERY,
    ] {
        let found = |r: &FunctionRegistry| {
            (r.resolve(query).unwrap()).map(|h| (h.description.to_owned(), h.item.digest()))
        };
        assert_eq!(found(after), found(before), "{query}");
    }
    let (eb, ea) = (f.entries.registry(), loaded.entry_points.registry());
    assert_eq!(ea.len(), 2);
    for key in [
        template(),
        QUERY.to_owned(),
        "Maya picks 30 apples".to_owned(),
    ] {
        let found = |r: &DescriptionRegistry<Arc<EntryRecord>>| {
            (r.resolve(&key).unwrap()).map(|h| (h.description.to_owned(), (**h.item).clone()))
        };
        assert_eq!(found(ea), found(eb), "{key}");
    }
    let record = ea.get_exact(QUERY).unwrap();
    assert_eq!(**record, **eb.get_exact(QUERY).unwrap());
    assert!(Arc::ptr_eq(record, ea.get_exact(&template()).unwrap()));
    assert_eq!(record.component, f.component(ENTRY_RS));

    let run_before = run_root(&f, &f.library).await;
    let run_after = run_root(&f, &loaded.library).await;
    assert_eq!(run_after, run_before);
    assert_ne!(run_after.narration.len(), 0);
}

/// S1: an empty cache round-trips.
#[tokio::test]
async fn empty_cache_round_trips() {
    let f = fixture().await;
    let none = FunctionLibrary::new(Arc::clone(&f.embedder), f.exec.config()).unwrap();
    let empty = EntryPoints::new(Arc::clone(&f.embedder), 0.5).unwrap();
    f.try_save(&none, &empty).unwrap();
    let loaded = f.load().unwrap();
    assert!(loaded.library.is_empty());
    assert!(loaded.entry_points.registry().is_empty());
}

/// Entry points over hand-made records (the loader's crate-private path), each with `keys`.
fn forged<K: AsRef<str>>(f: &Fixture, records: &[(EntryRecord, Vec<K>)]) -> EntryPoints {
    let mut registry = DescriptionRegistry::new(Arc::clone(&f.embedder), 0.5).unwrap();
    for (record, keys) in records {
        let record = Arc::new(record.clone());
        for key in keys {
            registry
                .register(key.as_ref(), Arc::clone(&record))
                .unwrap();
        }
    }
    EntryPoints::from_registry(registry)
}

fn good_record(f: &Fixture) -> EntryRecord {
    (**f.entries.registry().get_exact(QUERY).unwrap()).clone()
}

/// S1, M4/07b S2: saving twice and saving the loaded cache give byte-identical manifests;
/// entries registered in the other order are a different cache (D13 ties) and serialise
/// differently, each in its registration order, not sorted.
#[tokio::test]
async fn save_is_deterministic() {
    let f = fixture().await;
    f.save();
    let first = fs::read(f.manifest_path()).unwrap();
    f.save();
    assert_eq!(fs::read(f.manifest_path()).unwrap(), first);
    let loaded = f.load().unwrap();
    f.try_save(&loaded.library, &loaded.entry_points).unwrap();
    assert_eq!(fs::read(f.manifest_path()).unwrap(), first);

    let (ta, tz, az, za) = two_records(&f, "query a", "query z");
    f.try_save(&f.library, &forged(&f, &az)).unwrap();
    let ordered = fs::read(f.manifest_path()).unwrap();
    assert_eq!(f.manifest()["entry_points"][0]["template"], json!(ta));
    f.try_save(&f.library, &forged(&f, &za)).unwrap();
    assert_ne!(fs::read(f.manifest_path()).unwrap(), ordered);
    assert_eq!(f.manifest()["entry_points"][0]["template"], json!(tz));
}

/// Two valid entry records, templates "AAA …" and "ZZZ …" with queries `qa` and `qz`, with
/// their keys, in the orders A then Z and Z then A.
fn two_records(
    f: &Fixture,
    qa: &str,
    qz: &str,
) -> (
    String,
    String,
    Vec<(EntryRecord, Vec<String>)>,
    Vec<(EntryRecord, Vec<String>)>,
) {
    let (mut a, mut z) = (good_record(f), good_record(f));
    a.template = format!("AAA {}", a.template);
    z.template = format!("ZZZ {}", z.template);
    let (ta, tz) = (a.template.clone(), z.template.clone());
    let ra = (a, vec![ta.clone(), qa.to_owned()]);
    let rz = (z, vec![tz.clone(), qz.to_owned()]);
    (ta, tz, vec![ra.clone(), rz.clone()], vec![rz, ra])
}

/// Two descriptions with the same bag of words: under the fake embedder they tie exactly for
/// every query (D13: the earlier registration wins). Registered in this order, sorting would
/// reverse them.
const TIE_FIRST: &str = "two numbers add";
const TIE_SECOND: &str = "add two numbers";

/// The fixture library plus [`TIE_FIRST`] then [`TIE_SECOND`], both aliases of the adder.
fn tie_library(f: &Fixture) -> FunctionLibrary {
    let mut library = f.library_in(|_, _| {});
    let module = Arc::clone(library.registry().get_exact(ADD_DESC).unwrap());
    let entry = library.entry(ADD_DESC).unwrap().clone();
    for desc in [TIE_FIRST, TIE_SECOND] {
        library.insert(desc, Arc::clone(&module), entry.clone());
    }
    library
}

/// The library's descriptions in the order it lists them.
fn listed(library: &FunctionLibrary) -> Vec<String> {
    library.entries().map(|(d, _)| d.to_owned()).collect()
}

/// M4/07b S1: a query on which two functions tie exactly resolves to the same function after
/// a save and a load as before (D13's registration-order tiebreak survives the round trip).
#[tokio::test]
async fn a_round_trip_keeps_the_tie_winner() {
    let f = fixture().await;
    let library = tie_library(&f);
    assert!(
        TIE_SECOND < TIE_FIRST,
        "sorting would put the later one first"
    );
    let winner = |l: &FunctionLibrary, q: &str| {
        let hits = l.registry().search(q, 2).unwrap();
        assert_eq!(hits.len(), 2, "{q}");
        assert_eq!(
            hits[0].score.to_bits(),
            hits[1].score.to_bits(),
            "a tie: {q}"
        );
        hits[0].description.to_owned()
    };
    for q in [TIE_FIRST, TIE_SECOND, "add numbers"] {
        assert_eq!(winner(&library, q), TIE_FIRST, "{q}");
    }
    f.try_save(&library, &f.entries).unwrap();
    let loaded = f.load().unwrap();
    for q in [TIE_FIRST, TIE_SECOND, "add numbers"] {
        assert_eq!(winner(&loaded.library, q), TIE_FIRST, "{q}");
        let hit = loaded.library.registry().resolve(q).unwrap().unwrap();
        assert_eq!(hit.description, TIE_FIRST, "{q}");
    }
    // Every other description keeps its place too.
    assert_eq!(listed(&loaded.library), listed(&library));
}

/// M4/07b S1: the order the production [`FunctionLibrary::register`] records (not the test
/// `insert` helper) is the order a save writes and a load restores, tie winner included.
#[tokio::test]
async fn registered_functions_keep_registration_order() {
    let f = fixture().await;
    let mut library = f.library_in(|_, _| {});
    let module = Arc::clone(library.registry().get_exact(ADD_DESC).unwrap());
    let entry = library.entry(ADD_DESC).unwrap().clone();
    for desc in [TIE_FIRST, TIE_SECOND] {
        library
            .register(desc.to_owned(), Arc::clone(&module), entry.clone())
            .await
            .unwrap();
    }
    let names = listed(&library);
    assert_eq!(names[names.len() - 2..], [TIE_FIRST, TIE_SECOND]);
    f.try_save(&library, &f.entries).unwrap();
    let loaded = f.load().unwrap();
    assert_eq!(listed(&loaded.library), names);
    let hit = (loaded.library.registry())
        .resolve("add numbers")
        .unwrap()
        .unwrap();
    assert_eq!(hit.description, TIE_FIRST);
}

/// M4/07b S1: the same for entry keys (IS1 matching over the loaded keys): two queries with
/// the same bag of words, the "ZZZ" record registered first.
#[tokio::test]
async fn entry_points_keep_registration_order() {
    let f = fixture().await;
    let (_, tz, _, za) = two_records(&f, "zebra yak apples", "apples yak zebra");
    let entries = forged(&f, &za);
    let winner = |e: &EntryPoints| {
        let hits = e.registry().search("yak zebra apples", 2).unwrap();
        assert_eq!(hits[0].score.to_bits(), hits[1].score.to_bits(), "a tie");
        hits[0].item.template.clone()
    };
    assert_eq!(winner(&entries), tz);
    f.try_save(&f.library, &entries).unwrap();
    let loaded = f.load().unwrap();
    assert_eq!(winner(&loaded.entry_points), tz);
    let hit = (loaded.entry_points.registry())
        .resolve("yak zebra apples")
        .unwrap()
        .unwrap();
    assert_eq!(hit.item.template, tz);
    let keys = |e: &EntryPoints| {
        (e.registry().iter())
            .map(|(k, _)| k.to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(&loaded.entry_points), keys(&entries));
}

/// M4/07b S2: a loaded cache re-saves to the bytes it was loaded from, functions and entries
/// both in a registration order that is not sorted.
#[tokio::test]
async fn a_reloaded_cache_resaves_identically() {
    let f = fixture().await;
    let library = tie_library(&f);
    let (_, _, _, za) = two_records(&f, "query a", "query z");
    f.try_save(&library, &forged(&f, &za)).unwrap();
    let saved = fs::read(f.manifest_path()).unwrap();
    let m = f.manifest();
    let in_manifest: Vec<&str> = (m["functions"].as_array().unwrap().iter())
        .map(|r| r["description"].as_str().unwrap())
        .collect();
    assert_eq!(in_manifest, listed(&library));
    let mut sorted = in_manifest.clone();
    sorted.sort_unstable();
    assert_ne!(in_manifest, sorted, "the fixture's order is not sorted");
    let loaded = f.load().unwrap();
    f.try_save(&loaded.library, &loaded.entry_points).unwrap();
    assert_eq!(fs::read(f.manifest_path()).unwrap(), saved);
}

/// M4/07b S3, C2 (D67 b): a version-1 or version-2 manifest (no provenance, contracts or tested
/// tuples) is refused before any component is read or compiled, saying to rebuild.
#[tokio::test]
async fn a_version_1_or_2_manifest_is_refused() {
    let f = fixture().await;
    f.save();
    assert_eq!(VERSION, 3);
    // A missing component would be an I/O error if the loader got that far.
    fs::remove_file(f.component(ADD_RS)).unwrap();
    for old in [1, 2] {
        f.edit(|m| m["version"] = json!(old));
        match f.load() {
            Err(
                e @ StoreError::UnsupportedVersion {
                    found,
                    supported: 3,
                },
            ) if found == old => {
                assert!(e.to_string().ends_with("rebuild the cache"), "{e}");
            }
            other => panic!("expected UnsupportedVersion, got {other:?}"),
        }
    }
}

/// The provenance of the fixture's build: fake clients with the default roles, the fixture's
/// test embedder identity, no primitives; S declared as `source`.
fn provenance(source: Option<&str>) -> Provenance {
    let client = Arc::new(LlmClient::fake(
        RoleConfigs::defaults(),
        FakeTransport::new(),
    ));
    let identity = EmbedderIdentity::for_tests(256);
    Provenance::new(source, &client, &client, &identity, false).unwrap()
}

/// C0, C1 (D67 b): a v3 manifest records the provenance (each role's configured model and
/// fallbacks, S as `unknown` when undeclared, never its default; the embedder; primitives) and
/// each entry's contracts, answer output and tested tuples; it loads back to the same record
/// and provenance, and re-saves byte-identically.
#[tokio::test]
async fn v3_round_trip_records_provenance_and_entry_fields() {
    let f = fixture().await;
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Judge).fallbacks = vec!["claude-sonnet-5-5".into()];
    let (models, judge) = (
        Arc::new(LlmClient::fake(
            RoleConfigs::defaults(),
            FakeTransport::new(),
        )),
        Arc::new(LlmClient::fake(roles, FakeTransport::new())),
    );
    let identity = EmbedderIdentity::for_tests(256);
    let declared = Provenance::new(None, &models, &judge, &identity, true).unwrap();
    f.store()
        .save(&f.library, &f.entries, &f.exec, &declared)
        .unwrap();
    let saved = fs::read(f.manifest_path()).unwrap();
    let m = f.manifest();
    let keys: Vec<&String> = m.as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 5);
    let model = |id: &str, fallbacks: &[&str]| json!({"model": id, "fallbacks": fallbacks});
    assert_eq!(
        m["provenance"],
        json!({
            "models": {
                "source": model("unknown", &[]),
                "builder": model(Role::Builder.default_model(), &[]),
                "judge": model(Role::Judge.default_model(), &["claude-sonnet-5-5"]),
                "target": model(Role::Target.default_model(), &[]),
            },
            "embedder": {"profile": identity.profile(), "dim": 256},
            "primitives": true,
        })
    );
    assert_eq!(identity.profile().len(), 64);
    assert!(!identity.profile().bytes().any(|b| b.is_ascii_uppercase()));
    let e = &m["entry_points"][0];
    let contracts = crate::test_support::seed_contracts();
    assert_eq!(e["contracts"], serde_json::to_value(&contracts).unwrap());
    assert_eq!(e["answer_output"], json!("total apples picked"));
    assert_eq!(e["tested"], json!([[24, 0.5]]));

    let loaded = f.load().unwrap();
    assert_eq!(loaded.provenance, declared);
    let other = provenance(None);
    assert_ne!(
        loaded.provenance, other,
        "equality compares the recorded fields"
    );
    assert_eq!(
        loaded.provenance.model(Role::Source),
        Some(("unknown", &[][..]))
    );
    assert!(loaded.provenance.primitives());
    assert!(
        !provenance(None).primitives(),
        "a build without primitives says so"
    );
    let record = loaded.entry_points.registry().get_exact(QUERY).unwrap();
    assert_eq!(**record, good_record(&f));
    assert_eq!(record.contracts, contracts);
    let store = f.store();
    (store.save(
        &loaded.library,
        &loaded.entry_points,
        &f.exec,
        &loaded.provenance,
    ))
    .unwrap();
    assert_eq!(fs::read(f.manifest_path()).unwrap(), saved);
}

/// C2 (D67 b): a manifest of another embedder profile or dimension is refused with both
/// identities (hex) before any component is read or compiled.
#[tokio::test]
async fn embedder_mismatch_is_refused_before_compile() {
    let f = fixture().await;
    f.save();
    fs::remove_file(f.component(ADD_RS)).unwrap();
    let ours = EmbedderIdentity::for_tests(256);
    for other in [128, 512].map(EmbedderIdentity::for_tests) {
        let mut env = f.load_env();
        env.embedder_identity = other.clone();
        env.embedder = Arc::new(FakeEmbedder::new(other.dim()).unwrap());
        match f.store().load(&env) {
            Err(e @ StoreError::EmbedderMismatch { .. }) => {
                let text = e.to_string();
                assert!(text.contains(ours.profile()), "{text}");
                assert!(text.contains(other.profile()), "{text}");
                assert!(text.contains(&format!("(dim {})", other.dim())), "{text}");
            }
            other => panic!("expected EmbedderMismatch, got {other:?}"),
        }
    }
    // Same dimension, another profile (a real profile's id).
    let mut env = f.load_env();
    let real = EmbeddingProfile::pinned_gemma(256).unwrap();
    env.embedder_identity = EmbedderIdentity::of(&real);
    assert_eq!(env.embedder_identity.dim(), 256);
    let err = f.store().load(&env).unwrap_err();
    assert!(
        matches!(err, StoreError::EmbedderMismatch { .. }),
        "{err:?}"
    );
    assert!(err.to_string().contains(real.id().as_str()), "{err}");
    // The caller's identity is not its embedder's (C2 amended, r1): refused first.
    let mut env = f.load_env();
    env.embedder = Arc::new(FakeEmbedder::new(128).unwrap());
    let err = f.store().load(&env).unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::IdentityMismatch {
                identity_dim: 256,
                embedder_dim: 128
            }
        ),
        "{err:?}"
    );
    // The manifest's own dimension changed under the same profile.
    let saved = fs::read(f.manifest_path()).unwrap();
    f.edit(|m| m["provenance"]["embedder"]["dim"] = json!(128));
    let err = f.load().unwrap_err();
    assert!(
        matches!(err, StoreError::EmbedderMismatch { .. }),
        "{err:?}"
    );
    // A profile that is not 64 lower hex is refused without being echoed (Codex m8, sec L2).
    fs::write(f.manifest_path(), &saved).unwrap();
    f.edit(|m| m["provenance"]["embedder"]["profile"] = json!("\u{1b}[2J FAKE\nline"));
    let text = f.load().unwrap_err().to_string();
    assert!(text.contains("not 64 lower hex"), "{text}");
    assert!(!text.contains('\u{1b}') && !text.contains('\n') && !text.contains("FAKE"));
}

/// C2 (D67 b): each entry rule of a v3 manifest refuses the load (`EntryInvalid`, naming the
/// rule): contracts B2 would refuse, one contract too few, tested tuples no build writes (none,
/// more than `1 + max N`, of the wrong arity, breaking the contracts, a non-canonical integer
/// leaf, a repeat by value, a seed breaking the `mixed` rule), and an answer output that is not
/// the root's single planned output (another name, or null).
#[tokio::test]
async fn load_rechecks_entry_contracts_answer_and_tested() {
    let f = fixture().await;
    f.save();
    let saved = fs::read(f.manifest_path()).unwrap();
    type Edit = Box<dyn Fn(&mut Value)>;
    let tested =
        |t: Value| -> Edit { Box::new(move |m| m["entry_points"][0]["tested"] = t.clone()) };
    let twelve: Vec<Value> = (0..12).map(|k| json!([k, 0.5])).collect();
    let mixed = |m: &mut Value, t: Value| {
        m["entry_points"][0]["contracts"]["parameters"][0] =
            json!({"kind": "mixed", "shape": "list", "min": null, "max": null});
        m["entry_points"][0]["tested"] = t;
    };
    let cases: Vec<(&str, &str, Edit)> = vec![
        (
            "min above max",
            "parameter {{1}} min 5 is greater than its max 1",
            Box::new(|m| {
                let c = &mut m["entry_points"][0]["contracts"]["parameters"][0];
                (c["min"], c["max"]) = (json!(5), json!(1));
            }),
        ),
        (
            "bounds on a text answer",
            "the answer has min, but kind text has no bounds",
            Box::new(|m| m["entry_points"][0]["contracts"]["answer"]["kind"] = json!("text")),
        ),
        (
            "condition slot out of range",
            "names slot {{3}}, outside 1..=2",
            Box::new(|m| {
                m["entry_points"][0]["contracts"]["conditions"] =
                    json!([{"relation": "at_most", "first": 1, "second": 3}]);
            }),
        ),
        (
            "a contract missing",
            "there are 1 contracts for 2 parameters",
            Box::new(|m| {
                let p = &mut m["entry_points"][0]["contracts"]["parameters"];
                p.as_array_mut().unwrap().pop();
                m["entry_points"][0]["tested"] = json!([[24]]);
            }),
        ),
        (
            "no tuples",
            "there are 0 tested tuples, not 1 to 11",
            tested(json!([])),
        ),
        (
            "12 tuples",
            "there are 12 tested tuples, not 1 to 11",
            tested(json!(twelve)),
        ),
        (
            "tuple arity",
            "tested tuple 2 breaks the contracts: there are 1 values for 2 parameters",
            tested(json!([[24, 0.5], [24]])),
        ),
        (
            "tuple breaks a bound",
            "tested tuple 2 breaks the contracts",
            tested(json!([[24, 0.5], [-3, 0.5]])),
        ),
        (
            "tuple breaks a kind",
            "tested tuple 1 breaks the contracts",
            tested(json!([[2.5, 0.5]])),
        ),
        (
            "tuple breaks a condition",
            "tested tuple 1 breaks the contracts: the values break condition 1",
            Box::new(|m| {
                m["entry_points"][0]["contracts"]["conditions"] =
                    json!([{"relation": "at_most", "first": 1, "second": 2}]);
            }),
        ),
        (
            "non-canonical integer",
            "tested tuple 1 has an integer leaf not written as a JSON integer",
            tested(json!([[24.0, 0.5]])),
        ),
        (
            "a repeat",
            "tested tuple 2 repeats an earlier tuple",
            tested(json!([[24, 0.5], [24, 0.5]])),
        ),
        (
            "a repeat by value",
            "tested tuple 3 repeats an earlier tuple",
            tested(json!([[24, 0.5], [12, 2], [12, 2.0]])),
        ),
        (
            "a homogeneous mixed seed",
            "tested tuple 1 (the seed) breaks a seed rule",
            Box::new(move |m| mixed(m, json!([[[1, 2], 0.5], [["a", 1], 0.5]]))),
        ),
        (
            "another answer output",
            "the answer output is not the root's single planned output",
            Box::new(|m| m["entry_points"][0]["answer_output"] = json!("the sum")),
        ),
        (
            "no answer output for a single output",
            "the answer output is not the root's single planned output",
            Box::new(|m| m["entry_points"][0]["answer_output"] = Value::Null),
        ),
    ];
    for (case, needle, change) in cases {
        fs::write(f.manifest_path(), &saved).unwrap();
        f.edit(change);
        match f.load() {
            Err(StoreError::EntryInvalid { problems, .. }) => {
                assert!(
                    problems.iter().any(|p| p.contains(needle)),
                    "{case}: {problems:?}"
                );
            }
            other => panic!("{case}: expected EntryInvalid, got {other:?}"),
        }
    }
    // The unedited manifest loads (each case above broke exactly one rule), and so does a
    // mixed seed holding a number and a text with a homogeneous later extraction.
    fs::write(f.manifest_path(), &saved).unwrap();
    f.load().unwrap();
    f.edit(|m| mixed(m, json!([[["a", 1], 0.5], [[1, 2], 0.5]])));
    f.load().unwrap();
    fs::write(f.manifest_path(), &saved).unwrap();
    // 1 + max N distinct tuples load.
    let eleven: Vec<Value> = (0..11).map(|k| json!([k, 0.5])).collect();
    f.edit(|m| m["entry_points"][0]["tested"] = json!(eleven));
    f.load().unwrap();
    // With several planned outputs the answer output must be null.
    fs::write(f.manifest_path(), &saved).unwrap();
    f.edit(|m| {
        let i = (m["functions"].as_array().unwrap().iter())
            .position(|r| r["description"] == ROOT_DESC)
            .unwrap();
        m["functions"][i]["outputs"] = json!(["total apples picked", "item count"]);
    });
    assert!(matches!(f.load(), Err(StoreError::EntryInvalid { .. })));
    f.edit(|m| m["entry_points"][0]["answer_output"] = Value::Null);
    f.load().unwrap();
}

/// C2 (D45 b, D67 b): every v3 field must be present; an explicit null is read where allowed.
/// A missing `min`, `max`, `answer_output`, `tested` or `provenance` is `Malformed`.
#[tokio::test]
async fn missing_v3_fields_are_refused() {
    let f = fixture().await;
    f.save();
    let saved = fs::read(f.manifest_path()).unwrap();
    let remove = |path: &[&str], key: &'static str| {
        let path: Vec<String> = path.iter().map(|s| (*s).to_owned()).collect();
        move |m: &mut Value| {
            let mut at = m;
            for p in &path {
                at = match p.parse::<usize>() {
                    Ok(i) => &mut at[i],
                    Err(_) => &mut at[p.as_str()],
                };
            }
            assert!(at.as_object_mut().unwrap().remove(key).is_some(), "{key}");
        }
    };
    let contract = ["entry_points", "0", "contracts", "parameters", "0"];
    let cases: Vec<(&str, Box<dyn Fn(&mut Value)>)> = vec![
        ("min", Box::new(remove(&contract, "min"))),
        ("max", Box::new(remove(&contract, "max"))),
        (
            "answer max",
            Box::new(remove(&["entry_points", "0", "contracts", "answer"], "max")),
        ),
        (
            "answer_output",
            Box::new(remove(&["entry_points", "0"], "answer_output")),
        ),
        ("tested", Box::new(remove(&["entry_points", "0"], "tested"))),
        ("provenance", Box::new(remove(&[], "provenance"))),
        (
            "fallbacks",
            Box::new(remove(&["provenance", "models", "judge"], "fallbacks")),
        ),
    ];
    for (case, change) in cases {
        fs::write(f.manifest_path(), &saved).unwrap();
        f.edit(change);
        assert!(matches!(f.load(), Err(StoreError::Malformed(_))), "{case}");
    }
    // An explicit null bound loads (the seed's tuple still fits).
    fs::write(f.manifest_path(), &saved).unwrap();
    f.edit(|m| m["entry_points"][0]["contracts"]["parameters"][0]["min"] = Value::Null);
    let loaded = f.load().unwrap();
    let record = loaded.entry_points.registry().get_exact(QUERY).unwrap();
    assert_eq!(record.contracts.parameters[0].min, None);
}

/// C1 (D67 b, Codex r1 B1): the whole serialised manifest passes the secret scan before it is
/// written: a key-like text in a tested tuple, or in a loaded (signed) provenance being saved
/// again, refuses the save and leaves the destination as it was.
#[tokio::test]
async fn save_refuses_secret_in_tested_or_reloaded_provenance() {
    let key = ["sk", "ant", "api03", "SYNTHETIC"].join("-");
    let f = fixture().await;
    let mut record = good_record(&f);
    record.tested.push(vec![json!(key), json!(0.5)]);
    let template = record.template.clone();
    let entries = forged(&f, &[(record, vec![template, QUERY.to_owned()])]);
    let r = f.try_save(&f.library, &entries);
    assert!(matches!(r, Err(StoreError::SecretDetected)), "{r:?}");
    assert!(!f.manifest_path().exists(), "nothing written");

    f.save();
    f.edit(|m| m["provenance"]["models"]["source"]["model"] = json!(key.to_uppercase()));
    let before = fs::read(f.manifest_path()).unwrap();
    let loaded = f.load().unwrap();
    let r = (f.store()).save(
        &loaded.library,
        &loaded.entry_points,
        &f.exec,
        &loaded.provenance,
    );
    assert!(matches!(r, Err(StoreError::SecretDetected)), "{r:?}");
    assert_eq!(fs::read(f.manifest_path()).unwrap(), before, "unchanged");
}

/// C1 (reviewer-tests r1): B's and T's models and chains come from the models client, J's from
/// the judge client; a declared S id is recorded as given, never S's default.
#[test]
fn roles_come_from_their_clients_and_a_declared_source_is_kept() {
    let identity = EmbedderIdentity::for_tests(256);
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Target).fallbacks = vec!["t-fallback".into()];
    roles.get_mut(Role::Builder).fallbacks = vec!["b-fallback".into()];
    roles.get_mut(Role::Judge).fallbacks = vec!["not-this-one".into()];
    let models = Arc::new(LlmClient::fake(roles, FakeTransport::new()));
    let judge = Arc::new(LlmClient::fake(
        RoleConfigs::defaults(),
        FakeTransport::new(),
    ));
    let p = Provenance::new(Some("claude-x-1"), &models, &judge, &identity, false).unwrap();
    assert_eq!(
        p.model(Role::Target).unwrap().1,
        &["t-fallback".to_owned()][..]
    );
    assert_eq!(
        p.model(Role::Builder).unwrap().1,
        &["b-fallback".to_owned()][..]
    );
    assert_eq!(p.model(Role::Judge).unwrap().1, &[] as &[String]);
    assert_eq!(p.model(Role::Source), Some(("claude-x-1", &[][..])));
    assert_eq!(p.model(Role::Generator), None);
}

/// C1 (reviewer-tests r1): odd numbers in contracts and tuples (`-0.0`, `1e300`, 2^53 + 1,
/// `1e-300`) survive load and re-save as a fixpoint.
#[tokio::test]
async fn odd_numbers_resave_identically() {
    let f = fixture().await;
    f.save();
    f.edit(|m| {
        let e = &mut m["entry_points"][0];
        e["contracts"]["parameters"][1]["max"] = json!(1e300);
        e["contracts"]["parameters"][1]["min"] = json!(-0.0);
        e["contracts"]["parameters"][0]["max"] = json!(9_007_199_254_740_993_u64);
        e["tested"] = json!([[24, 0.5], [7, 0.1], [9_007_199_254_740_992_u64, 1e-300]]);
    });
    let a = f.load().unwrap();
    f.store()
        .save(&a.library, &a.entry_points, &f.exec, &a.provenance)
        .unwrap();
    let first = fs::read(f.manifest_path()).unwrap();
    let b = f.load().unwrap();
    f.store()
        .save(&b.library, &b.entry_points, &f.exec, &b.provenance)
        .unwrap();
    assert_eq!(fs::read(f.manifest_path()).unwrap(), first);
}

/// C1, C2 (D67 b): a model id outside `[A-Za-z0-9._:-]{1,64}` is refused when a provenance is
/// made (a declared S id, a role's model or fallback) and when a manifest holding one loads.
#[tokio::test]
async fn model_ids_outside_the_pattern_are_refused() {
    let identity = EmbedderIdentity::for_tests(256);
    let fake = || {
        Arc::new(LlmClient::fake(
            RoleConfigs::defaults(),
            FakeTransport::new(),
        ))
    };
    let refused = |r: Result<Provenance, StoreError>| match r {
        Err(StoreError::Provenance { problems }) => problems,
        other => panic!("expected Provenance, got {other:?}"),
    };
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Builder).fallbacks = vec!["m".into(); MAX_FALLBACKS + 1];
    let chain = Arc::new(LlmClient::fake(roles.clone(), FakeTransport::new()));
    let problems = refused(Provenance::new(None, &chain, &fake(), &identity, false));
    assert_eq!(
        problems,
        ["the builder fallback chain has 9 models, over the cap of 8"]
    );
    roles.get_mut(Role::Builder).fallbacks.pop();
    let chain = Arc::new(LlmClient::fake(roles, FakeTransport::new()));
    Provenance::new(None, &chain, &fake(), &identity, false).unwrap();
    let long = "m".repeat(65);
    for bad in [
        "",
        "claude opus",
        "claude/opus",
        "opus\n",
        "ópus",
        long.as_str(),
    ] {
        let problems = refused(Provenance::new(
            Some(bad),
            &fake(),
            &fake(),
            &identity,
            false,
        ));
        assert_eq!(problems.len(), 1, "{bad:?}");
        assert!(problems[0].contains("source"), "{problems:?}");
        if !bad.is_empty() {
            assert!(
                !problems[0].contains(bad),
                "the id is not echoed: {problems:?}"
            );
        }
    }
    let ok = "m".repeat(64);
    for good in ["claude-opus-5-5", "a.b_c:d-1", ok.as_str()] {
        Provenance::new(Some(good), &fake(), &fake(), &identity, false).unwrap();
    }
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Target).fallbacks = vec!["bad id".into()];
    let target = Arc::new(LlmClient::fake(roles, FakeTransport::new()));
    let problems = refused(Provenance::new(None, &target, &fake(), &identity, false));
    assert!(problems[0].contains("target"), "{problems:?}");
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Judge).model = "bad id".into();
    let judge = Arc::new(LlmClient::fake(roles, FakeTransport::new()));
    let problems = refused(Provenance::new(None, &fake(), &judge, &identity, false));
    assert!(problems[0].contains("judge"), "{problems:?}");

    let f = fixture().await;
    f.save();
    f.edit(|m| m["provenance"]["models"]["builder"]["fallbacks"] = json!(["x y"]));
    assert!(matches!(f.load(), Err(StoreError::Provenance { .. })));
}

/// C1 (D67 b, spec review B7): a provenance that may hold a secret (a key-like declared S id or
/// fallback, any case) is refused before anything is written; the manifest never holds it.
#[tokio::test]
async fn configured_test_key_absent_from_manifest() {
    let key = "sk-ant-api03-SYNTHETICTESTKEY0123456789";
    let identity = EmbedderIdentity::for_tests(256);
    let fake = || {
        Arc::new(LlmClient::fake(
            RoleConfigs::defaults(),
            FakeTransport::new(),
        ))
    };
    let secret = |r: Result<Provenance, StoreError>| match r {
        Err(StoreError::Provenance { problems }) => {
            assert!(
                problems.iter().any(|p| p.contains("secret")),
                "{problems:?}"
            );
            assert!(!problems.iter().any(|p| p.contains(key)), "{problems:?}");
        }
        other => panic!("expected Provenance, got {other:?}"),
    };
    secret(Provenance::new(
        Some(key),
        &fake(),
        &fake(),
        &identity,
        false,
    ));
    let upper = key.to_ascii_uppercase();
    secret(Provenance::new(
        Some(&upper),
        &fake(),
        &fake(),
        &identity,
        false,
    ));
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Builder).fallbacks = vec![key.into()];
    let models = Arc::new(LlmClient::fake(roles, FakeTransport::new()));
    secret(Provenance::new(None, &models, &fake(), &identity, false));
    // A build with such an id is refused before any call or file (`driver::tests`); a saved
    // manifest holds no key marker.
    let f = fixture().await;
    f.save();
    let manifest = fs::read_to_string(f.manifest_path()).unwrap();
    assert!(!manifest.to_ascii_lowercase().contains("sk-ant-"));
}

/// S2: a directory the store creates is exactly `0700` and the manifest exactly `0600` (both
/// set explicitly, so independent of the umask); the manifest is replaced by rename (a new
/// inode, no temp file left). H1/H2 modes of the build itself: `arc-host`
/// `tests::function::{cache_dir_owner_mode_checked, component_mode_is_private_under_umask_zero}`.
#[tokio::test]
async fn files_are_private_under_permissive_umask() {
    let f = fixture().await;
    let fresh = CacheStore::new(f.dir.path().join("fresh"), f.key.clone());
    let empty = EntryPoints::new(Arc::clone(&f.embedder), 0.5).unwrap();
    let none = FunctionLibrary::new(Arc::clone(&f.embedder), f.exec.config()).unwrap();
    fresh
        .save(&none, &empty, &f.exec, &provenance(None))
        .unwrap();
    assert_eq!(mode_of(fresh.dir()), 0o700);
    assert_eq!(mode_of(&fresh.dir().join(MANIFEST_FILE)), 0o600);

    f.save();
    assert_eq!(mode_of(&f.manifest_path()), 0o600);
    let inode = fs::metadata(f.manifest_path()).unwrap().ino();
    let before = files_in(f.dir.path());
    f.save();
    assert_ne!(fs::metadata(f.manifest_path()).unwrap().ino(), inode);
    assert_eq!(files_in(f.dir.path()), before);
    assert_eq!(mode_of(&f.manifest_path()), 0o600);
}

/// S3: a component outside the store, under another name, whose module was compiled from
/// other bytes, or whose bytes differ from the pinned digest, is refused and nothing written.
#[tokio::test]
async fn save_refuses_foreign_or_mismatched_component() {
    let f = fixture().await;
    let other = private_tempdir();
    fs::copy(
        f.component(ADD_RS),
        other.path().join(component_file_name(ADD_RS)),
    )
    .unwrap();
    let relocate = |dir: PathBuf| {
        move |d: &str, e: &mut LibraryEntry| {
            if d == ADD_DESC {
                e.component = dir.join(e.component.file_name().unwrap());
            }
        }
    };
    let renamed = |d: &str, e: &mut LibraryEntry| {
        if d == ADD_DESC {
            e.component = e.component.with_file_name(component_file_name(MULTIPLY_RS));
        }
    };
    let nested = f.dir.path().join("sub");
    fs::create_dir(&nested).unwrap();
    for (case, library) in [
        ("outside", f.library_in(relocate(other.path().into()))),
        ("nested", f.library_in(relocate(nested.clone()))),
        ("renamed", f.library_in(renamed)),
    ] {
        match f.try_save(&library, &f.entries) {
            Err(StoreError::BadComponentName { description }) => {
                assert_eq!(description, ADD_DESC);
            }
            other => panic!("{case}: expected BadComponentName, got {other:?}"),
        }
        assert!(!f.manifest_path().exists(), "{case}");
    }
    let multiply = component_file_name(MULTIPLY_RS);
    // An entry digest that is not the module's (the bytes on disk differ too).
    let wrong = f.library_in(|d, e| {
        if d == MULTIPLY_DESC {
            e.digest = ComponentDigest([7; 32]);
        }
    });
    let err = f.try_save(&wrong, &f.entries).unwrap_err();
    assert!(
        matches!(err, StoreError::DigestMismatch(ref n) if *n == multiply),
        "{err:?}"
    );
    fs::write(f.component(MULTIPLY_RS), b"TAMPERED").unwrap();
    let err = f.try_save(&f.library, &f.entries).unwrap_err();
    assert!(
        matches!(err, StoreError::DigestMismatch(ref n) if *n == multiply),
        "{err:?}"
    );
    assert!(!f.manifest_path().exists());
    // Over `max_component_bytes` at save.
    fs::copy(f.component(ADD_RS), f.component(MULTIPLY_RS)).unwrap();
    let mut host = HostConfig::default();
    host.max_component_bytes = 10;
    let small = Executor::new(&host).unwrap();
    let err = f
        .store()
        .save(&f.library, &f.entries, &small, &provenance(None))
        .unwrap_err();
    assert!(
        matches!(err, StoreError::TooLarge { max: 10, .. }),
        "{err:?}"
    );
    assert!(!f.manifest_path().exists());
}

/// S3 (review round 1, M2): an entry whose pinned digest and bytes on disk agree but whose
/// registered module was compiled from other bytes is refused (only the module check fails).
#[tokio::test]
async fn save_refuses_module_digest_mismatch() {
    let f = fixture().await;
    let mut library = FunctionLibrary::new(Arc::clone(&f.embedder), f.exec.config()).unwrap();
    for (desc, entry) in f.library.entries() {
        let from = if desc == MULTIPLY_DESC {
            ADD_DESC
        } else {
            desc
        };
        let module = Arc::clone(f.library.registry().get_exact(from).unwrap());
        library.insert(desc, module, entry.clone());
    }
    let err = f.try_save(&library, &f.entries).unwrap_err();
    let multiply = component_file_name(MULTIPLY_RS);
    assert!(
        matches!(err, StoreError::DigestMismatch(ref n) if *n == multiply),
        "{err:?}"
    );
    assert!(!f.manifest_path().exists());
}

/// S3: an entry record whose root, component or digest differs from the library's entry for
/// its root, whose keys are not its template and one query, or that shares its template with
/// another record, is refused.
#[tokio::test]
async fn save_refuses_entry_record_mismatch() {
    let f = fixture().await;
    let good = good_record(&f);
    let t = template();
    let mut cases: Vec<(&str, Vec<(EntryRecord, Vec<&str>)>, EntryProblem)> = Vec::new();
    let one = |r: EntryRecord, keys: Vec<&'static str>| vec![(r, keys)];
    let mut r = good.clone();
    r.digest = ComponentDigest([1; 32]);
    cases.push((
        "digest",
        vec![(r, vec![&t, QUERY])],
        EntryProblem::RootMismatch,
    ));
    let mut r = good.clone();
    r.component = f.component(ADD_RS);
    cases.push((
        "component",
        vec![(r, vec![&t, QUERY])],
        EntryProblem::RootMismatch,
    ));
    let mut r = good.clone();
    r.root = ADD_DESC.to_owned();
    cases.push((
        "root",
        vec![(r, vec![&t, QUERY])],
        EntryProblem::RootMismatch,
    ));
    let mut r = good.clone();
    r.root = "not a function".to_owned();
    cases.push((
        "unknown root",
        vec![(r, vec![&t, QUERY])],
        EntryProblem::RootMismatch,
    ));
    cases.push((
        "template only",
        vec![(good.clone(), vec![&t])],
        EntryProblem::Keys,
    ));
    let three = vec![&t[..], QUERY, "another query"];
    cases.push((
        "two queries",
        vec![(good.clone(), three)],
        EntryProblem::Keys,
    ));
    cases.push((
        "no template key",
        one(good.clone(), vec![QUERY]),
        EntryProblem::Keys,
    ));
    // Two keys of one record, neither of them its template.
    cases.push((
        "two queries, no template key",
        vec![(good.clone(), vec![QUERY, "another query"])],
        EntryProblem::Keys,
    ));
    // M4/07b S2: the list order must be the key order, so the query may not come first.
    cases.push((
        "query before template",
        vec![(good.clone(), vec![QUERY, &t[..]])],
        EntryProblem::Keys,
    ));
    let mut fewer = good.clone();
    fewer.parameters.pop();
    let shared = vec![(good.clone(), vec![&t[..]]), (fewer, vec![QUERY])];
    cases.push(("two records, one template", shared, EntryProblem::Keys));
    for (case, records, problem) in cases {
        let entries = forged(&f, &records);
        match f.try_save(&f.library, &entries) {
            Err(StoreError::Entry { problem: p, .. }) => assert_eq!(p, problem, "{case}"),
            other => panic!("{case}: expected Entry, got {other:?}"),
        }
        assert!(!f.manifest_path().exists(), "{case}");
    }
    // The genuine record through the same path saves.
    let entries = forged(&f, &[(good, vec![&t, QUERY])]);
    f.try_save(&f.library, &entries).unwrap();
}

/// S2, L2 (save side): the store directory is checked like at load, a `dir/` symlink included,
/// and the manifest cap applies at save.
#[tokio::test]
async fn save_checks_dir_and_cap() {
    let f = fixture().await;
    let other = private_tempdir();
    let link = other.path().join("link");
    std::os::unix::fs::symlink(f.dir.path(), &link).unwrap();
    for dir in [link.clone(), with_slash(&link)] {
        let store = CacheStore::new(&dir, f.key.clone());
        let r = store.save(&f.library, &f.entries, &f.exec, &provenance(None));
        let problem = FileProblem::Symlink;
        assert!(
            matches!(r, Err(StoreError::UnsafeDir { problem: p, .. }) if p == problem),
            "{r:?}"
        );
    }
    fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(0o770)).unwrap();
    let r = f.try_save(&f.library, &f.entries);
    let problem = FileProblem::Writable;
    assert!(
        matches!(r, Err(StoreError::UnsafeDir { problem: p, .. }) if p == problem),
        "{r:?}"
    );
    fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!f.manifest_path().exists());

    let r = (f.store().with_max_manifest_bytes(10)).save(
        &f.library,
        &f.entries,
        &f.exec,
        &provenance(None),
    );
    assert!(
        matches!(r, Err(StoreError::TooLarge { max: 10, .. })),
        "{r:?}"
    );
    assert!(!f.manifest_path().exists());
}

/// L2: a symlinked (also as `link/`), group-writable, world-writable or non-directory store is
/// refused.
#[tokio::test]
async fn load_refuses_unsafe_dir() {
    let f = fixture().await;
    f.save();
    let other = private_tempdir();
    let link = other.path().join("link");
    std::os::unix::fs::symlink(f.dir.path(), &link).unwrap();
    let file = other.path().join("file");
    fs::write(&file, "").unwrap();
    let refused = |dir: &Path, problem: FileProblem| {
        let store = CacheStore::new(dir, f.key.clone());
        match store.load(&f.load_env()) {
            Err(StoreError::UnsafeDir { problem: p, .. }) => assert_eq!(p, problem),
            other => panic!("{}: expected UnsafeDir, got {other:?}", dir.display()),
        }
    };
    refused(&link, FileProblem::Symlink);
    refused(&with_slash(&link), FileProblem::Symlink);
    refused(&file, FileProblem::NotDirectory);
    for mode in [0o770, 0o702, 0o777] {
        fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(mode)).unwrap();
        refused(f.dir.path(), FileProblem::Writable);
    }
    if rustix::process::geteuid().as_raw() != 0 {
        refused(Path::new("/usr"), FileProblem::Foreign);
    }
    fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    f.load().unwrap();
}

/// L3: component names other than exactly `sha256(source).wasm` are refused.
#[tokio::test]
async fn load_refuses_bad_component_names() {
    let f = fixture().await;
    f.save();
    let name = component_file_name(ADD_RS);
    let hex = name.trim_end_matches(".wasm").to_owned();
    let i = f.function_index(ADD_DESC);
    for bad in [
        "../x.wasm".to_owned(),
        format!("../{name}"),
        format!("/{name}"),
        format!("a/{name}"),
        format!("./{name}"),
        format!("{}.wasm", hex.to_uppercase()),
        format!("{hex}.wat"),
        hex.clone(),
        component_file_name(MULTIPLY_RS),
    ] {
        f.edit(|m| m["functions"][i]["component"] = json!(bad));
        match f.load() {
            Err(StoreError::BadComponentName { description }) => {
                assert_eq!(description, ADD_DESC);
            }
            other => panic!("{bad}: expected BadComponentName, got {other:?}"),
        }
    }
}

/// L3: a component that is a symlink (to a valid component inside the store or outside), a
/// directory, a FIFO or group-writable is refused; a symlinked manifest too.
#[tokio::test]
async fn load_refuses_symlinked_component() {
    let f = fixture().await;
    f.save();
    let target = f.component(ADD_RS);
    let inside = f.dir.path().join("inside-copy.wasm");
    fs::copy(&target, &inside).unwrap();
    let outside_dir = private_tempdir();
    let outside = outside_dir.path().join(component_file_name(ADD_RS));
    fs::copy(&target, &outside).unwrap();
    for to in [&inside, &outside] {
        fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(to, &target).unwrap();
        assert_unsafe_file(f.load(), &target, FileProblem::Symlink);
    }
    fs::remove_file(&target).unwrap();
    fs::create_dir(&target).unwrap();
    assert_unsafe_file(f.load(), &target, FileProblem::NotRegular);
    fs::remove_dir(&target).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&target)
        .status()
        .unwrap();
    assert!(made.success());
    assert_unsafe_file(f.load(), &target, FileProblem::NotRegular);
    fs::remove_file(&target).unwrap();
    fs::copy(&inside, &target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o620)).unwrap();
    assert_unsafe_file(f.load(), &target, FileProblem::Writable);
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    f.load().unwrap();

    let real = f.dir.path().join("real-manifest.json");
    fs::rename(f.manifest_path(), &real).unwrap();
    std::os::unix::fs::symlink(&real, f.manifest_path()).unwrap();
    assert_unsafe_file(f.load(), &f.manifest_path(), FileProblem::Symlink);
}

/// L3: bytes that do not match the pinned digest are refused before compiling: a valid
/// component that would compile and bytes that are not wasm both get the digest error.
#[tokio::test]
async fn digest_mismatch_is_refused_before_compile() {
    let f = fixture().await;
    f.save();
    let target = f.component(ADD_RS);
    fs::copy(f.component(MULTIPLY_RS), &target).unwrap();
    CacheModule::compile(f.exec.engine(), &fs::read(&target).unwrap()).unwrap();
    let err = f.load().unwrap_err();
    let add = component_file_name(ADD_RS);
    assert!(
        matches!(err, StoreError::DigestMismatch(ref n) if *n == add),
        "{err:?}"
    );
    fs::write(&target, b"NOT WASM AT ALL").unwrap();
    let err = f.load().unwrap_err();
    assert!(matches!(err, StoreError::DigestMismatch(_)), "{err:?}");
    // With the digest pinned to the garbage (and re-signed), the same file reaches compile.
    let garbage = hex::encode(Sha256::digest(b"NOT WASM AT ALL"));
    f.edit(|m| {
        for i in 0..m["functions"].as_array().unwrap().len() {
            if m["functions"][i]["component"] == add {
                m["functions"][i]["digest"] = json!(garbage);
            }
        }
    });
    let err = f.load().unwrap_err();
    let compile = matches!(
        err,
        StoreError::Compile {
            source: HostError::InvalidComponent,
            ..
        }
    );
    assert!(compile, "{err:?}");
}

/// L3: a component over `max_component_bytes` is refused (on the open handle); at the cap it
/// loads.
#[tokio::test]
async fn oversized_component_is_refused() {
    let f = fixture().await;
    f.save();
    let largest = (FUNCTIONS.iter())
        .map(|(_, s)| fs::metadata(f.component(s)).unwrap().len())
        .max()
        .unwrap();
    let load_with = |max: u64| {
        let mut host = HostConfig::default();
        host.max_component_bytes = usize::try_from(max).unwrap();
        let mut env = f.load_env();
        env.executor = Arc::new(Executor::new(&host).unwrap());
        f.store().load(&env)
    };
    match load_with(largest - 1) {
        Err(StoreError::TooLarge { size, max, .. }) => {
            assert_eq!((size, max), (largest, largest - 1));
        }
        other => panic!("expected TooLarge, got {other:?}"),
    }
    load_with(largest).unwrap();
}

/// L4: only listed files are read: unreadable, symlinked and valid-looking stray files and a
/// stray directory are never opened or registered.
#[tokio::test]
async fn stray_files_are_not_loaded() {
    let f = fixture().await;
    f.save();
    let stray = f.dir.path().join(component_file_name("// a stray source"));
    fs::copy(f.component(ADD_RS), &stray).unwrap();
    fs::set_permissions(&stray, fs::Permissions::from_mode(0o000)).unwrap();
    let garbage = f.dir.path().join("garbage.wasm");
    fs::write(&garbage, b"junk").unwrap();
    fs::set_permissions(&garbage, fs::Permissions::from_mode(0o666)).unwrap();
    std::os::unix::fs::symlink("/nonexistent", f.dir.path().join("dangling.wasm")).unwrap();
    fs::create_dir(f.dir.path().join("subdir.wasm")).unwrap();
    let loaded = f.load().unwrap();
    assert_eq!(loaded.library.len(), FUNCTIONS.len());
    assert_eq!(loaded.library.registry().len(), FUNCTIONS.len());
    assert_eq!(loaded.entry_points.registry().len(), 2);
    for e in loaded.library.entries() {
        assert_ne!(e.1.component, stray);
    }
}

/// Replaces `ADD_DESC`'s record with `source` under a matching name and digest (its component
/// is `ADD_RS`'s bytes under the new name), re-signed.
fn swap_source(f: &Fixture, source: &str) {
    let bytes = fs::read(f.component(ADD_RS)).unwrap();
    let dest = f.component(source);
    fs::write(&dest, &bytes).unwrap();
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o600)).unwrap();
    let i = f.function_index(ADD_DESC);
    f.edit(|m| {
        m["functions"][i]["source"] = json!(source);
        m["functions"][i]["component"] = json!(component_file_name(source));
        m["functions"][i]["digest"] = json!(hex::encode(Sha256::digest(&bytes)));
    });
}

/// L5: a stored source without narration, or one the gate rejects, is refused by name even
/// with a matching component name and digest (and a valid signature).
#[tokio::test]
async fn load_rechecks_gate_and_narration() {
    let f = fixture().await;
    f.save();
    let silent = "// SILENT-SOURCE\npub fn run() -> Result<(), String> {\n    Ok(())\n}\n";
    SourceGate::default().check(silent).unwrap();
    swap_source(&f, silent);
    match f.load() {
        Err(StoreError::NarrationFailed {
            description,
            problems,
        }) => {
            assert_eq!(description, ADD_DESC);
            assert_ne!(problems.len(), 0);
        }
        other => panic!("expected NarrationFailed, got {other:?}"),
    }
    f.save();
    let gated = format!("{ADD_RS}\nconst K: &str = include_str!(\"/etc/passwd\");\n");
    assert_eq!(narration::check(&gated, &f.config).unwrap().len(), 0);
    swap_source(&f, &gated);
    match f.load() {
        Err(StoreError::SourceRejected {
            description,
            errors,
        }) => {
            assert_eq!(description, ADD_DESC);
            let found = errors.iter().any(|e| e.construct == "include_str!");
            assert!(found, "{errors:?}");
        }
        other => panic!("expected SourceRejected, got {other:?}"),
    }
}

/// L6: the cap (at and one byte over) and every schema refusal (on re-signed manifests).
#[tokio::test]
async fn manifest_cap_and_schema_refusals() {
    let f = fixture().await;
    f.save();
    let len = fs::metadata(f.manifest_path()).unwrap().len();
    (f.store().with_max_manifest_bytes(len))
        .load(&f.load_env())
        .unwrap();
    match (f.store().with_max_manifest_bytes(len - 1)).load(&f.load_env()) {
        Err(StoreError::TooLarge { size, max, .. }) => assert_eq!((size, max), (len, len - 1)),
        other => panic!("expected TooLarge, got {other:?}"),
    }
    // Far over the cap the refusal names the declared size, not the bounded read's `max + 1`
    // (quality/07: the store passes the file's length to the capped read).
    match (f.store().with_max_manifest_bytes(len / 2)).load(&f.load_env()) {
        Err(StoreError::TooLarge { size, max, .. }) => assert_eq!((size, max), (len, len / 2)),
        other => panic!("expected TooLarge, got {other:?}"),
    }
    let saved = fs::read(f.manifest_path()).unwrap();
    let reset = || fs::write(f.manifest_path(), &saved).unwrap();

    let add = f.function_index(ADD_DESC);
    let alias = f.function_index(ADD_AGAIN);
    f.write_signed(b"{\"format\": ");
    assert!(matches!(f.load(), Err(StoreError::Malformed(_))));
    type Edit = Box<dyn Fn(&mut Value)>;
    let malformed: Vec<(&str, Edit)> = vec![
        ("top-level field", Box::new(|m| m["extra"] = json!(1))),
        (
            "function field",
            Box::new(move |m| m["functions"][add]["path"] = json!("/x")),
        ),
        (
            "entry field",
            Box::new(|m| m["entry_points"][0]["values"] = json!({})),
        ),
        (
            "parameter field",
            Box::new(|m| m["entry_points"][0]["parameters"][0]["value"] = json!(3)),
        ),
        (
            "missing field",
            Box::new(move |m| {
                m["functions"][add]
                    .as_object_mut()
                    .unwrap()
                    .remove("digest");
            }),
        ),
    ];
    for (case, change) in malformed {
        reset();
        f.edit(change);
        assert!(matches!(f.load(), Err(StoreError::Malformed(_))), "{case}");
    }
    reset();
    f.edit(|m| m["format"] = json!("something-else"));
    let r = f.load();
    assert!(matches!(r, Err(StoreError::WrongFormat { ref found }) if found == "something-else"));
    reset();
    f.edit(|m| {
        m["version"] = json!(4);
        m["new_in_v4"] = json!(true);
    });
    let r = f.load();
    assert!(matches!(
        r,
        Err(StoreError::UnsupportedVersion {
            found: 4,
            supported: 3
        })
    ));

    reset();
    f.edit(|m| {
        let dup = m["functions"][add].clone();
        m["functions"].as_array_mut().unwrap().push(dup);
    });
    let r = f.load();
    let what = DuplicateKind::Description;
    assert!(
        matches!(r, Err(StoreError::Duplicate { what: w, ref value }) if w == what && value == ADD_DESC)
    );
    reset();
    f.edit(|m| m["entry_points"][0]["query"] = m["entry_points"][0]["template"].clone());
    let what = DuplicateKind::EntryKey;
    assert!(matches!(f.load(), Err(StoreError::Duplicate { what: w, .. }) if w == what));
    reset();
    f.edit(|m| {
        let mut second = m["entry_points"][0].clone();
        second["template"] = json!("another {{1}} template {{2}}");
        m["entry_points"].as_array_mut().unwrap().push(second);
    });
    let r = f.load();
    assert!(
        matches!(r, Err(StoreError::Duplicate { what: w, ref value }) if w == what && value == &clip(QUERY))
    );
    reset();
    f.edit(|m| m["entry_points"][0]["root"] = json!("not a listed function"));
    assert_entry_err(f.load(), EntryProblem::UnknownRoot);
    reset();
    f.edit(|m| m["entry_points"][0]["digest"] = json!("ab".repeat(32)));
    assert_entry_err(f.load(), EntryProblem::RootMismatch);
    reset();
    f.edit(|m| m["entry_points"][0]["component"] = json!(component_file_name(ADD_RS)));
    assert_entry_err(f.load(), EntryProblem::RootMismatch);
    reset();
    f.edit(move |m| m["functions"][alias]["digest"] = json!("cd".repeat(32)));
    let r = f.load();
    assert!(
        matches!(r, Err(StoreError::ConflictingDigest(ref n)) if *n == component_file_name(ADD_RS))
    );
    for bad in [
        "AB".repeat(32),
        "ab".repeat(31),
        format!("{}zz", "ab".repeat(31)),
    ] {
        reset();
        f.edit(move |m| m["functions"][add]["digest"] = json!(bad));
        assert!(matches!(f.load(), Err(StoreError::BadDigest { .. })));
    }
    // Echoed manifest strings are cut (security MINOR-3).
    reset();
    let long = "d".repeat(10_000);
    f.edit(|m| {
        let mut dup = m["functions"][add].clone();
        dup["description"] = json!(long);
        m["functions"].as_array_mut().unwrap().push(dup.clone());
        m["functions"].as_array_mut().unwrap().push(dup);
    });
    match f.load() {
        Err(StoreError::Duplicate { value, .. }) => assert_eq!(value.chars().count(), 81),
        other => panic!("expected Duplicate, got {other:?}"),
    }
    reset();
    f.load().unwrap();
}

/// D44 b at load (security MINOR-1, spec #4): an entry whose template slots do not match its
/// parameters, whose parameter descriptions repeat, whose texts are over the caps, or whose
/// query is blank is refused, signed or not.
#[tokio::test]
async fn load_rechecks_entry_parameters() {
    let f = fixture().await;
    f.save();
    let saved = fs::read(f.manifest_path()).unwrap();
    type Edit = Box<dyn Fn(&mut Value)>;
    let long = "x".repeat(f.config.max_text_bytes + 1);
    let query_cap = f.config.max_query_bytes;
    let cases: Vec<(&str, Edit)> = vec![
        (
            "no slots",
            Box::new(|m| m["entry_points"][0]["template"] = json!("no slots at all")),
        ),
        (
            "missing slot",
            Box::new(|m| {
                m["entry_points"][0]["parameters"]
                    .as_array_mut()
                    .unwrap()
                    .pop();
            }),
        ),
        (
            "extra parameter",
            Box::new(|m| {
                let mut p = m["entry_points"][0]["parameters"][0].clone();
                p["description"] = json!("a third parameter");
                m["entry_points"][0]["parameters"]
                    .as_array_mut()
                    .unwrap()
                    .push(p);
            }),
        ),
        (
            "duplicate description",
            Box::new(|m| {
                let d = m["entry_points"][0]["parameters"][0]["description"].clone();
                m["entry_points"][0]["parameters"][1]["description"] = d;
            }),
        ),
        (
            "over the cap",
            Box::new(move |m| {
                m["entry_points"][0]["parameters"][0]["format_example"] = json!(long);
            }),
        ),
        (
            "no parameters",
            Box::new(|m| m["entry_points"][0]["parameters"] = json!([])),
        ),
        (
            "blank query",
            Box::new(|m| m["entry_points"][0]["query"] = json!("  ")),
        ),
        (
            "query over the cap",
            Box::new(move |m| m["entry_points"][0]["query"] = json!("q".repeat(query_cap + 1))),
        ),
    ];
    for (case, change) in cases {
        fs::write(f.manifest_path(), &saved).unwrap();
        f.edit(change);
        match f.load() {
            Err(StoreError::EntryInvalid { problems, .. }) => assert_ne!(problems.len(), 0),
            other => panic!("{case}: expected EntryInvalid, got {other:?}"),
        }
    }
}

/// quality/01 A2: the loader measures an entry's query as sent (D52 g), as the builder does:
/// a query of `<`s that fits `max_query_bytes` by raw length but not as sent (six bytes each)
/// is refused, naming the cap; the same query loads under a cap it fits as sent.
#[tokio::test]
async fn loader_measures_entry_query_as_sent() {
    let f = fixture().await;
    f.save();
    let cap = f.config.max_query_bytes;
    let query = "<".repeat(cap / 6 + 1);
    assert!(query.len() <= cap && sent_text_len(&query) > cap);
    f.edit(|m| m["entry_points"][0]["query"] = json!(query));
    match f.load() {
        Err(StoreError::EntryInvalid { problems, .. }) => assert_eq!(
            problems,
            [format!(
                "the query is at least {} bytes as sent, over the cap of {cap}",
                sent_text_len(&query)
            )]
        ),
        other => panic!("expected EntryInvalid, got {other:?}"),
    }
    let mut config = (*f.config).clone();
    config.max_query_bytes = sent_text_len(&query);
    let env = LoadEnv {
        config: Arc::new(config),
        ..f.load_env()
    };
    f.store().load(&env).unwrap();
    f.edit(|m| m["entry_points"][0]["query"] = json!(" \n"));
    match f.load() {
        Err(StoreError::EntryInvalid { problems, .. }) => {
            assert_eq!(problems, ["the query is empty"]);
        }
        other => panic!("expected EntryInvalid, got {other:?}"),
    }
}

/// D45 c (security MAJOR-1): the proof of concept (a component swapped for another valid component and its
/// digest re-pinned, without the key) is refused; one flipped byte is refused before parsing;
/// a store signed with key A is refused with key B; an unsigned manifest is refused.
#[tokio::test]
async fn manifest_must_be_signed_by_this_users_key() {
    let f = fixture().await;
    f.save();
    let signed = fs::read(f.manifest_path()).unwrap();
    // The PoC: swap ADD's component for MULTIPLY's bytes and re-pin its digest, unsigned.
    fs::copy(f.component(MULTIPLY_RS), f.component(ADD_RS)).unwrap();
    let multiply = f.library.entry(MULTIPLY_DESC).unwrap().digest.to_string();
    let add = f.library.entry(ADD_DESC).unwrap().digest.to_string();
    let body = f.key.verify(&signed).unwrap();
    let forged_body = String::from_utf8(body.to_vec())
        .unwrap()
        .replace(&add, &multiply);
    let mac_line = &signed[..signed.len() - body.len()];
    fs::write(
        f.manifest_path(),
        [mac_line, forged_body.as_bytes()].concat(),
    )
    .unwrap();
    assert!(matches!(f.load(), Err(StoreError::BadSignature)));
    // Unsigned (the JSON alone) and a garbled MAC line.
    fs::write(f.manifest_path(), forged_body.as_bytes()).unwrap();
    assert!(matches!(f.load(), Err(StoreError::NotSigned)));
    fs::write(
        f.manifest_path(),
        [b"arc-cache-hmac-sha256 zz\n", body].concat(),
    )
    .unwrap();
    assert!(matches!(f.load(), Err(StoreError::NotSigned)));
    // One flipped byte that also breaks the JSON: the MAC refuses it before any parse.
    let mut flipped = signed.clone();
    let brace = flipped.len() - 2;
    assert_eq!(flipped[brace], b'}');
    flipped[brace] = b'!';
    fs::write(f.manifest_path(), &flipped).unwrap();
    assert!(matches!(f.load(), Err(StoreError::BadSignature)));
    // Key B.
    fs::write(f.manifest_path(), &signed).unwrap();
    let (_other, key_b) = test_key();
    let r = CacheStore::new(f.dir.path(), key_b).load(&f.load_env());
    assert!(matches!(r, Err(StoreError::BadSignature)), "{r:?}");
    // Re-signing with the right key is what makes a hand edit load (the MAC is the binding).
    f.write_signed(forged_body.as_bytes());
    f.load().unwrap();
}

/// D45 c: the key is created `0600` in a `0700` directory (missing ancestors too) whatever the
/// umask, read back unchanged, and refused when it has group or world bits, the wrong size or
/// is a symlink, or when its directory is unsafe.
#[test]
fn key_file_is_private_and_checked() {
    let root = private_tempdir();
    let path = root.path().join("state/reasoning-cache/store.key");
    let key = {
        let _umask = Umask::set(0);
        StoreKey::at(&path).unwrap()
    };
    assert_eq!(mode_of(&path), 0o600);
    assert_eq!(mode_of(path.parent().unwrap()), 0o700);
    assert_eq!(mode_of(&root.path().join("state")), 0o700);
    assert_eq!(fs::read(&path).unwrap().len(), 32);
    let again = StoreKey::at(&path).unwrap();
    assert_eq!(key.sign(b"x"), again.sign(b"x"));
    assert_eq!(format!("{key:?}"), "StoreKey(<redacted>)");

    let refused = |problem: FileProblem| match StoreKey::at(&path) {
        Err(StoreError::UnsafeFile { problem: p, .. }) => assert_eq!(p, problem),
        other => panic!("expected UnsafeFile({problem}), got {other:?}"),
    };
    for mode in [0o640, 0o604, 0o610] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        refused(FileProblem::Exposed);
    }
    for mode in [0o620, 0o602] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        refused(FileProblem::Writable);
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&path, [0u8; 31]).unwrap();
    refused(FileProblem::WrongSize);
    fs::write(&path, [0u8; 33]).unwrap();
    refused(FileProblem::WrongSize);
    let real = root.path().join("real.key");
    fs::write(&real, [0u8; 32]).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&real, &path).unwrap();
    refused(FileProblem::Symlink);
    fs::remove_file(&path).unwrap();
    let dir = path.parent().unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o770)).unwrap();
    match StoreKey::at(&path) {
        Err(StoreError::UnsafeDir { problem, .. }) => assert_eq!(problem, FileProblem::Writable),
        other => panic!("expected UnsafeDir, got {other:?}"),
    }
    assert!(!path.exists(), "nothing is created in an unsafe directory");
}

/// D45 c: two creators racing on one key path end with one key both read.
#[test]
fn key_creation_race_yields_one_key() {
    let root = private_tempdir();
    let path = root.path().join("k/store.key");
    let keys: Vec<StoreKey> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..8)
            .map(|_| s.spawn(|| StoreKey::at(&path).unwrap()))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let first = keys[0].sign(b"m");
    assert!(keys.iter().all(|k| k.sign(b"m") == first));
}

/// L7: a refusal at the last step (the last key's embedding) or in the last component returns
/// only an error, and the store still loads in full afterwards.
#[tokio::test]
async fn load_is_all_or_nothing() {
    let f = fixture().await;
    f.save();
    let mut env = f.load_env();
    env.embedder = Arc::new(FailOn::new(QUERY));
    assert!(matches!(f.store().load(&env), Err(StoreError::Registry(_))));
    let last = (FUNCTIONS.iter())
        .map(|(_, s)| component_file_name(s))
        .max()
        .unwrap();
    let path = f.dir.path().join(&last);
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, b"x").unwrap();
    assert!(matches!(f.load(), Err(StoreError::DigestMismatch(ref n)) if *n == last));
    fs::write(&path, bytes).unwrap();
    let loaded = f.load().unwrap();
    assert_eq!(loaded.library.len(), FUNCTIONS.len());
    assert_eq!(loaded.entry_points.registry().len(), 2);
}

/// D41 c, D13: reuse aliases share one compiled module again after a round trip.
#[tokio::test]
async fn reuse_aliases_share_one_module() {
    let f = fixture().await;
    let original = f.library.registry();
    let (oa, ob) = (
        original.get_exact(ADD_DESC).unwrap(),
        original.get_exact(ADD_AGAIN).unwrap(),
    );
    assert!(Arc::ptr_eq(oa, ob));
    f.save();
    let loaded = f.load().unwrap();
    let r = loaded.library.registry();
    let (a, b) = (
        r.get_exact(ADD_DESC).unwrap(),
        r.get_exact(ADD_AGAIN).unwrap(),
    );
    assert!(Arc::ptr_eq(a, b));
    assert!(!Arc::ptr_eq(a, r.get_exact(MULTIPLY_DESC).unwrap()));
    let m = f.manifest();
    let (i, j) = (f.function_index(ADD_DESC), f.function_index(ADD_AGAIN));
    assert_eq!(
        m["functions"][i]["component"],
        m["functions"][j]["component"]
    );
}

// ---- M4/15b ----

/// K (D58 c): a store directory that is the key's directory, an ancestor of it, or a symlinked
/// alias of either is refused before anything is written, naming both paths; a sibling is not.
#[tokio::test]
async fn store_holding_the_key_directory_is_refused() {
    let f = fixture().await;
    let key_dir = f.key.dir().to_owned();
    let root = key_dir.parent().unwrap().to_owned();
    let aliases = private_tempdir();
    let to_key = aliases.path().join("to-key");
    std::os::unix::fs::symlink(&key_dir, &to_key).unwrap();
    let to_root = aliases.path().join("to-root");
    std::os::unix::fs::symlink(&root, &to_root).unwrap();
    for dir in [&key_dir, &root, &to_key, &to_root] {
        let before = (files_in(&key_dir), files_in(&root));
        let r = CacheStore::new(dir, f.key.clone()).save(
            &f.library,
            &f.entries,
            &f.exec,
            &provenance(None),
        );
        match &r {
            Err(e @ StoreError::HoldsKey { store, key_dir: k }) => {
                assert_eq!((store, k), (dir, &key_dir));
                let shown = e.to_string();
                assert!(shown.contains(&dir.display().to_string()), "{shown}");
                assert!(shown.contains(&key_dir.display().to_string()), "{shown}");
            }
            other => panic!("{}: expected HoldsKey, got {other:?}", dir.display()),
        }
        assert_eq!(
            (files_in(&key_dir), files_in(&root)),
            before,
            "nothing written"
        );
    }
    // A `..` component is refused before anything is created (Codex 2, round 1).
    let dotted = key_dir.join("new").join("..");
    let r = CacheStore::new(&dotted, f.key.clone()).save(
        &f.library,
        &f.entries,
        &f.exec,
        &provenance(None),
    );
    assert!(
        matches!(r, Err(StoreError::ParentTraversal { .. })),
        "{r:?}"
    );
    assert!(!key_dir.join("new").exists());
    // The paths are shown display-safe.
    let odd = aliases.path().join("odd\u{1b}[2J");
    std::os::unix::fs::symlink(&key_dir, &odd).unwrap();
    let r = CacheStore::new(&odd, f.key.clone()).save(
        &f.library,
        &f.entries,
        &f.exec,
        &provenance(None),
    );
    let shown = r.unwrap_err().to_string();
    assert!(
        !shown.contains('\u{1b}') && shown.contains("odd\\u{1b}[2J"),
        "{shown}"
    );
    // A sibling of the key directory (and the fixture's own store) is not refused for it.
    let sibling = root.join("sibling");
    let r = CacheStore::new(&sibling, f.key.clone()).save(
        &f.library,
        &f.entries,
        &f.exec,
        &provenance(None),
    );
    assert!(!matches!(r, Err(StoreError::HoldsKey { .. })), "{r:?}");
    f.save();
    f.load().unwrap();
}

/// C (C13): a root validated with a blank `valid_range` saves `""` in the manifest, and loads.
#[tokio::test]
async fn blank_valid_range_is_saved_empty() {
    let mut a = analysis();
    a.parameters.parameters[1].valid_range = "\n".repeat(1025);
    let f = fixture_with(a).await;
    f.save();
    let m = f.manifest();
    let params = &m["entry_points"][0]["parameters"];
    assert_eq!(params[1]["valid_range"], json!(""), "{m}");
    assert_eq!(params[0]["valid_range"], json!("a non-negative number"));
    f.load().unwrap();
}

/// Round 1 (security minor, Codex 1): the key's directory is compared by the identity it had
/// when the key was read. Renamed, with another directory now at its old path, it is still
/// refused as a store (or an ancestor of it), before a manifest is written; the replacement at
/// the old path is not the key's directory.
#[tokio::test]
async fn save_refuses_a_replaced_key_directory() {
    let f = fixture().await;
    let key_dir = f.key.dir().to_owned();
    let root = key_dir.parent().unwrap().to_owned();
    let moved = root.join("moved");
    fs::rename(&key_dir, &moved).unwrap();
    fs::create_dir(&key_dir).unwrap();
    fs::set_permissions(&key_dir, fs::Permissions::from_mode(0o700)).unwrap();
    for dir in [&moved, &root] {
        let r = CacheStore::new(dir, f.key.clone()).save(
            &f.library,
            &f.entries,
            &f.exec,
            &provenance(None),
        );
        assert!(
            matches!(r, Err(StoreError::HoldsKey { .. })),
            "{}: {r:?}",
            dir.display()
        );
        assert!(!dir.join(MANIFEST_FILE).exists());
    }
    let r = CacheStore::new(&key_dir, f.key.clone()).save(
        &f.library,
        &f.entries,
        &f.exec,
        &provenance(None),
    );
    assert!(!matches!(r, Err(StoreError::HoldsKey { .. })), "{r:?}");
    // The check on the directory as opened: a store opened after the path check refuses too.
    let opened = File::open(&moved).unwrap();
    let r = f.key.check_open_store(&opened, &moved);
    assert!(matches!(r, Err(StoreError::HoldsKey { .. })), "{r:?}");
}

/// Round 1 (tests m3): the user's key directory is `<state dir>/reasoning-cache`.
#[test]
fn the_user_key_directory_is_under_the_state_dir() {
    let dir = StoreKey::user_dir().unwrap();
    assert!(dir.ends_with("reasoning-cache"), "{}", dir.display());
    assert!(dir.parent().is_some_and(|p| !p.as_os_str().is_empty()));
}

/// Round 2 (rust major, security minor): an ancestor of the key directory with search but no
/// read permission (a `0711` home) does not break the check: an unrelated store passes, and the
/// key directory and its ancestors are still refused. A failing step names its ancestor.
#[test]
fn a_search_only_ancestor_of_the_key_directory_is_walked() {
    let root = private_tempdir();
    let locked = root.path().join("locked");
    let key = StoreKey::at(&locked.join("keys/store.key")).unwrap();
    let other = root.path().join("other");
    fs::create_dir(&other).unwrap();
    for mode in [0o300, 0o311] {
        fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).unwrap();
        key.check_store_dir(&other).unwrap();
        key.check_store_dir(&root.path().join("missing")).unwrap();
        for store in [locked.join("keys"), locked.clone(), root.path().to_owned()] {
            let r = key.check_store_dir(&store);
            assert!(
                matches!(r, Err(StoreError::HoldsKey { .. })),
                "{mode:o} {r:?}"
            );
        }
    }
    // No search permission on the ancestor: the walk fails there, naming it.
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).unwrap();
    let r = key.check_store_dir(&other);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    match r {
        Err(StoreError::Io { path, .. }) => assert_eq!(path, locked),
        other => panic!("expected an I/O refusal naming the ancestor, got {other:?}"),
    }
}

/// Round 2 (tests m1): `save` checks the store directory again as opened. The key directory is
/// moved onto the store path after the path check (which saw no such directory) and before
/// the open: the save is refused and writes no manifest.
#[tokio::test]
async fn save_refuses_a_key_directory_swapped_in_before_the_open() {
    let f = fixture().await;
    let key_dir = f.key.dir().to_owned();
    let store = key_dir.parent().unwrap().join("fresh");
    let (from, to) = (key_dir.clone(), store.clone());
    BEFORE_OPEN.with(|h| *h.borrow_mut() = Some(Box::new(move || fs::rename(&from, &to).unwrap())));
    let r = CacheStore::new(&store, f.key.clone()).save(
        &f.library,
        &f.entries,
        &f.exec,
        &provenance(None),
    );
    BEFORE_OPEN.with(|h| *h.borrow_mut() = None);
    assert!(matches!(r, Err(StoreError::HoldsKey { .. })), "{r:?}");
    assert!(!store.join(MANIFEST_FILE).exists());
    assert!(
        store.join("store.key").is_file(),
        "the key directory was swapped in"
    );
}

/// M5/02b A4 (triage C4): every alias is compared with the bytes on disk, not only the first
/// one seen. Here `ADD_AGAIN` shares `add`'s component name but pins (and was compiled from)
/// `multiply`'s bytes: `save` refuses it before anything is signed or written. Unreachable
/// through `build_cache` since A3 reuses the published component, so tested on `save`.
#[tokio::test]
async fn a4_save_compares_every_alias_with_the_bytes_on_disk() {
    let f = fixture().await;
    let multiply = Arc::clone(f.library.registry().get_exact(MULTIPLY_DESC).unwrap());
    let mut library = FunctionLibrary::new(Arc::clone(&f.embedder), f.exec.config()).unwrap();
    for (desc, entry) in f.library.entries() {
        let mut entry = entry.clone();
        let module = if desc == ADD_AGAIN {
            entry.digest = multiply.digest();
            Arc::clone(&multiply)
        } else {
            Arc::clone(f.library.registry().get_exact(desc).unwrap())
        };
        library.insert(desc, module, entry);
    }
    let alias = library.entry(ADD_AGAIN).unwrap();
    assert_eq!(alias.component, library.entry(ADD_DESC).unwrap().component);
    assert_ne!(alias.digest, library.entry(ADD_DESC).unwrap().digest);
    let err = f.try_save(&library, &f.entries).unwrap_err();
    let add = component_file_name(ADD_RS);
    assert!(
        matches!(err, StoreError::DigestMismatch(ref n) if *n == add),
        "{err:?}"
    );
    assert!(!f.manifest_path().exists(), "nothing written");
    // Control: the fixture's own aliases (same digest) save.
    f.save();
}

/// M5/10a: the read-only view of the fixture's store (D69 a).
fn inspect(f: &Fixture) -> Result<StoredCache, StoreError> {
    f.store().inspect(&SourceGate::default(), &f.config)
}

/// M5/10a A2: a store `load` accepts is shown with every manifest field, in order and
/// unchanged, and the loaded provenance; a missing or tampered component does not stop it (no
/// component is read), while `load` still refuses that store.
#[tokio::test]
async fn inspect_shows_what_load_accepts_without_reading_components() {
    let f = fixture().await;
    f.save();
    let loaded = f.load().unwrap();
    let m = f.manifest();
    let check = |shown: &StoredCache| {
        let functions = m["functions"].as_array().unwrap();
        assert_eq!(shown.functions.len(), functions.len());
        for (s, j) in shown.functions.iter().zip(functions) {
            assert_eq!(s.description, j["description"]);
            assert_eq!(s.source, j["source"]);
            assert_eq!(json!(s.inputs), j["inputs"]);
            assert_eq!(json!(s.outputs), j["outputs"]);
            assert_eq!(s.component, j["component"]);
            assert_eq!(s.digest, j["digest"]);
            // The sites the shared narration check counted (kept, not re-parsed; #12).
            let sites = narration::counted_sites(&s.source, &f.config);
            assert_eq!(s.narration_sites, sites.unwrap().unwrap());
            assert_ne!(s.narration_sites, Vec::<usize>::new());
        }
        let names: Vec<String> = shown
            .functions
            .iter()
            .map(|s| s.description.clone())
            .collect();
        assert_eq!(names, listed(&loaded.library));
        let entries = m["entry_points"].as_array().unwrap();
        assert_eq!(shown.entry_points.len(), entries.len());
        assert_ne!(entries.len(), 0);
        for (s, j) in shown.entry_points.iter().zip(entries) {
            assert_eq!(s.template, j["template"]);
            assert_eq!(s.query, j["query"]);
            assert_eq!(s.root, j["root"]);
            assert_eq!(json!(s.parameters), j["parameters"]);
            assert_eq!(serde_json::to_value(&s.contracts).unwrap(), j["contracts"]);
            assert_eq!(json!(s.answer_output), j["answer_output"]);
            assert_eq!(json!(s.tested), j["tested"]);
        }
        assert_eq!(shown.provenance, loaded.provenance);
        assert_eq!(
            shown.provenance.embedder(),
            EmbedderIdentity::for_tests(256)
        );
    };
    check(&inspect(&f).unwrap());
    // A tampered component, then a missing one: shown (nothing read), refused by `load`.
    fs::write(f.component(ADD_RS), b"not wasm").unwrap();
    check(&inspect(&f).unwrap());
    assert!(matches!(f.load(), Err(StoreError::DigestMismatch(_))));
    fs::remove_file(f.component(ADD_RS)).unwrap();
    check(&inspect(&f).unwrap());
    assert!(matches!(f.load(), Err(StoreError::Io { .. })));
}

/// M5/10a A2: every refusal of the directory, the MAC, the header, the schema, the provenance
/// and the contents that `load` makes (before any component read) is `inspect`'s too, with the
/// same error text.
#[tokio::test]
async fn inspect_refuses_what_load_refuses_with_the_same_error() {
    let f = fixture().await;
    f.save();
    let saved = fs::read(f.manifest_path()).unwrap();
    let add = f.function_index(ADD_DESC);
    let again = f.function_index(ADD_AGAIN);
    let silent = "// SILENT-SOURCE\npub fn run() -> Result<(), String> {\n    Ok(())\n}\n";
    let gated = format!("{ADD_RS}\nconst K: &str = include_str!(\"/etc/passwd\");\n");
    type Change<'a> = Box<dyn Fn(&Fixture) + 'a>;
    let edit =
        |change: Box<dyn Fn(&mut Value)>| -> Change<'_> { Box::new(move |f| f.edit(&change)) };
    let cases: Vec<(&str, Change<'_>)> = vec![
        (
            "a duplicate description",
            edit(Box::new(move |m| {
                m["functions"][again]["description"] = m["functions"][add]["description"].clone();
            })),
        ),
        (
            "a bad component name",
            edit(Box::new(move |m| {
                m["functions"][add]["component"] = json!("x.wasm");
            })),
        ),
        (
            "a bad digest",
            edit(Box::new(move |m| {
                m["functions"][add]["digest"] = json!("ABC");
            })),
        ),
        (
            "a conflicting digest",
            edit(Box::new(move |m| {
                m["functions"][again]["digest"] = json!("0".repeat(64));
            })),
        ),
        ("a silent source", Box::new(|f| swap_source(f, silent))),
        ("a gated source", Box::new(|f| swap_source(f, &gated))),
        (
            "an unknown root",
            edit(Box::new(|m| m["entry_points"][0]["root"] = json!("nope"))),
        ),
        (
            "no tested tuples",
            edit(Box::new(|m| m["entry_points"][0]["tested"] = json!([]))),
        ),
        (
            "a template without slots",
            edit(Box::new(|m| {
                m["entry_points"][0]["template"] = json!("no slots");
            })),
        ),
        (
            "a duplicate entry key",
            edit(Box::new(|m| {
                m["entry_points"][0]["query"] = m["entry_points"][0]["template"].clone();
            })),
        ),
        (
            "a bad model id",
            edit(Box::new(|m| {
                m["provenance"]["models"]["builder"]["model"] = json!("bad id!");
            })),
        ),
        ("version 2", edit(Box::new(|m| m["version"] = json!(2)))),
        (
            "another format",
            edit(Box::new(|m| m["format"] = json!("x"))),
        ),
        (
            "an unknown field",
            edit(Box::new(|m| m["extra"] = json!(1))),
        ),
        (
            "a flipped byte",
            Box::new(|f| {
                let mut flipped = fs::read(f.manifest_path()).unwrap();
                let at = flipped.len() - 2;
                flipped[at] ^= 1;
                fs::write(f.manifest_path(), flipped).unwrap();
            }),
        ),
        (
            "no MAC line",
            Box::new(|f| {
                let file = fs::read(f.manifest_path()).unwrap();
                let body = f.key.verify(&file).unwrap().to_vec();
                fs::write(f.manifest_path(), body).unwrap();
            }),
        ),
        (
            "a group-writable store",
            Box::new(|f| {
                fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(0o770)).unwrap();
            }),
        ),
        (
            "a missing manifest",
            Box::new(|f| fs::remove_file(f.manifest_path()).unwrap()),
        ),
    ];
    for (name, change) in cases {
        fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(f.manifest_path(), &saved).unwrap();
        inspect(&f).unwrap();
        change(&f);
        let load = f.load().unwrap_err().to_string();
        let shown = inspect(&f).unwrap_err().to_string();
        assert_eq!(shown, load, "{name}");
    }
    // A malformed embedder profile: `load` refuses it as another embedder's (not echoed),
    // `inspect`, which prints the profile, as a provenance problem (Codex r1 1).
    fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(f.manifest_path(), &saved).unwrap();
    f.edit(|m| m["provenance"]["embedder"]["profile"] = json!("invalid\u{1b}"));
    let load = f.load().unwrap_err().to_string();
    assert!(load.contains("that is not 64 lower hex"), "{load}");
    let shown = inspect(&f).unwrap_err().to_string();
    assert_eq!(
        shown,
        "cache store: provenance: the embedder profile is not 64 lower hex"
    );
    // A symlinked store directory, and a manifest over the cap.
    let other = private_tempdir();
    let link = other.path().join("link");
    std::os::unix::fs::symlink(f.dir.path(), &link).unwrap();
    fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(f.manifest_path(), &saved).unwrap();
    let linked = CacheStore::new(&link, f.key.clone());
    let load = linked.load(&f.load_env()).unwrap_err().to_string();
    let shown = (linked.inspect(&SourceGate::default(), &f.config))
        .unwrap_err()
        .to_string();
    assert_eq!(shown, load);
    let size = u64::try_from(saved.len()).unwrap();
    let capped = f.store().with_max_manifest_bytes(size - 1);
    let load = capped.load(&f.load_env()).unwrap_err().to_string();
    let shown = (capped.inspect(&SourceGate::default(), &f.config))
        .unwrap_err()
        .to_string();
    assert_eq!(shown, load);
    assert!(shown.contains("over the cap"), "{shown}");
    f.store()
        .with_max_manifest_bytes(size)
        .inspect(&SourceGate::default(), &f.config)
        .unwrap();
}

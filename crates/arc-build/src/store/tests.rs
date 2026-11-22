//! Store tests (D45, M4/05): save, load and every refusal of the slice's criteria S1–S3, L1–L7.
//! The library holds the gsm8k fixture functions (real components, built once and shared with
//! the implement tests), copied into each test's own private store directory, and an alias
//! (D41 c, D13 many → one); the entry points come from a real `validate_root` with scripted
//! T and J.

// `BuilderConfig` and `HostConfig` are `#[non_exhaustive]`; tests set fields on defaults.
#![allow(
    clippy::field_reassign_with_default,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::items_after_statements
)]

use arc_core::Outputs;
use arc_embed::{EmbedError, Embedding, FakeEmbedder};
use arc_host::{Executor, FunctionBuildConfig, HostConfig};
use arc_llm::{FakeTransport, RoleConfigs};
use serde_json::{Value, json};

use super::*;
use crate::implement::tests::{
    ADD_AGAIN, ADD_DESC, ADD_RS, ENTRY_RS, FRACTION, MORNING, MULTIPLY_DESC, MULTIPLY_RS, PASS,
    ROOT_DESC, TRANSCRIPT, analysis, builder_with, built, judge_with,
};
use crate::implement::{HostEnv, run_function};
use crate::phases::tests::{private_tempdir, script};
use crate::root::{RootTexts, RootValidation};

const QUERY: &str = "STORE-QUERY Maya picks 24 apples in the morning and 0.5 times as many in \
                     the afternoon. How many apples does she pick?";
const GOLDEN: &str = "36";
const MAX: u64 = 16 << 20;

/// A built cache in its own private store directory.
struct Fixture {
    dir: tempfile::TempDir,
    exec: Arc<Executor>,
    embedder: Arc<dyn Embedder>,
    env: HostEnv,
    gate: SourceGate,
    config: BuilderConfig,
    library: FunctionLibrary,
    entries: EntryPoints,
}

impl Fixture {
    fn store(&self) -> CacheStore {
        CacheStore::new(self.dir.path())
    }

    fn load_env(&self) -> LoadEnv<'_> {
        LoadEnv {
            engine: self.exec.engine(),
            gate: &self.gate,
            config: &self.config,
            embedder: Arc::clone(&self.embedder),
            entry_min_score: 0.5,
        }
    }

    fn load(&self) -> Result<LoadedCache, StoreError> {
        self.store().load(&self.load_env())
    }

    fn save(&self) {
        self.store()
            .save(&self.library, &self.entries, MAX)
            .unwrap();
    }

    fn manifest_path(&self) -> PathBuf {
        self.dir.path().join(MANIFEST_FILE)
    }

    fn manifest(&self) -> Value {
        serde_json::from_slice(&fs::read(self.manifest_path()).unwrap()).unwrap()
    }

    /// Rewrites the saved manifest after `change`.
    fn edit(&self, change: impl FnOnce(&mut Value)) {
        let mut m = self.manifest();
        change(&mut m);
        fs::write(self.manifest_path(), serde_json::to_vec(&m).unwrap()).unwrap();
    }

    fn component(&self, source: &str) -> PathBuf {
        self.dir.path().join(component_name(source))
    }

    /// The manifest's function record for `description`.
    fn function_index(&self, description: &str) -> usize {
        let m = self.manifest();
        let functions = m["functions"].as_array().unwrap();
        functions
            .iter()
            .position(|f| f["description"] == description)
            .unwrap()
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
        let (shared, module) = built(exec, source);
        let module = Arc::clone(modules.entry(source).or_insert(module));
        let dest = dir.join(component_name(source));
        if !dest.exists() {
            fs::copy(&shared, &dest).unwrap();
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o600)).unwrap();
        }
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

async fn fixture() -> Fixture {
    let dir = private_tempdir();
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
    let values = json!({"parameters": {MORNING: 24, FRACTION: 0.5}}).to_string();
    script(&t, &[&values]);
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
    let a = analysis();
    let validated = b.validate_root(&a, texts, &env, &judge, &library);
    let Ok(RootValidation::Passed(root)) = validated.await else {
        panic!("the fixture root did not validate");
    };
    let mut entries = EntryPoints::new(Arc::clone(&embedder), 0.5).unwrap();
    entries.register(&root).await.unwrap();
    Fixture {
        dir,
        exec,
        embedder,
        env,
        gate: SourceGate::default(),
        config,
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
    let run = run_function(root, module, payload, &f.env, library.registry());
    run.await.unwrap().unwrap()
}

fn files_in(dir: &Path) -> BTreeSet<String> {
    (fs::read_dir(dir).unwrap())
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

fn set_umask(bits: rustix::fs::RawMode) {
    rustix::process::umask(Mode::from_raw_mode(bits));
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

#[track_caller]
fn assert_entry_err(r: Result<LoadedCache, StoreError>, problem: &str) {
    match r {
        Err(StoreError::Entry {
            template: t,
            problem: p,
        }) => {
            assert_eq!(p, problem);
            assert_eq!(t, template());
        }
        other => panic!("expected Entry({problem}), got {other:?}"),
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
        assert_eq!(rec["component"], component_name(source));
        assert_eq!(rec["digest"], entry.digest.to_string());
    }
    let e = &m["entry_points"][0];
    assert_eq!(m["entry_points"].as_array().unwrap().len(), 1);
    assert_eq!(
        (e["template"].as_str(), e["query"].as_str()),
        (Some(template().as_str()), Some(QUERY))
    );
    assert_eq!(e["root"], ROOT_DESC);
    assert_eq!(e["component"], component_name(ENTRY_RS));

    let loaded = f.load().unwrap();
    let (before, after) = (f.library.registry(), loaded.library.registry());
    assert_eq!(after.len(), before.len());
    for (desc, _) in FUNCTIONS {
        let digest = |r: &FunctionRegistry| r.get_exact(desc).unwrap().digest();
        assert_eq!(digest(after), digest(before), "{desc}");
        assert_eq!(loaded.library.entry(desc), f.library.entry(desc));
        assert!(
            loaded
                .library
                .entry(desc)
                .unwrap()
                .component
                .starts_with(f.dir.path())
        );
    }
    for query in [
        ADD_DESC,
        "add up two amounts",
        "multiply by a fraction",
        QUERY,
    ] {
        let found = |r: &FunctionRegistry| {
            r.resolve(query)
                .unwrap()
                .map(|h| (h.description.to_owned(), h.item.digest()))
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
            r.resolve(&key)
                .unwrap()
                .map(|h| (h.description.to_owned(), (**h.item).clone()))
        };
        assert_eq!(found(ea), found(eb), "{key}");
    }
    let record = ea.get_exact(QUERY).unwrap();
    assert_eq!(**record, **eb.get_exact(QUERY).unwrap());
    assert!(Arc::ptr_eq(record, ea.get_exact(&template()).unwrap()));
    assert_eq!(record.component, f.component(ENTRY_RS));

    let (run_before, run_after) = (
        run_root(&f, &f.library).await,
        run_root(&f, &loaded.library).await,
    );
    assert_eq!(run_after, run_before);
    assert_ne!(run_after.narration.len(), 0);
}

/// S1: saving twice, or saving the loaded cache, gives byte-identical manifests.
#[tokio::test]
async fn save_is_deterministic() {
    let f = fixture().await;
    f.save();
    let first = fs::read(f.manifest_path()).unwrap();
    f.save();
    assert_eq!(fs::read(f.manifest_path()).unwrap(), first);
    let loaded = f.load().unwrap();
    f.store()
        .save(&loaded.library, &loaded.entry_points, MAX)
        .unwrap();
    assert_eq!(fs::read(f.manifest_path()).unwrap(), first);
}

/// S2: a directory the store creates is `0700` and the manifest `0600` under umask 0; the
/// manifest is replaced by rename (a new inode, no temp file left). H1/H2 modes of the build
/// itself: `arc-host` `tests::function::{cache_dir_owner_mode_checked,
/// component_mode_is_private_under_umask_zero}`.
#[tokio::test]
async fn files_are_private_under_permissive_umask() {
    set_umask(0);
    let f = fixture().await;
    let fresh = CacheStore::new(f.dir.path().join("fresh"));
    let empty = EntryPoints::new(Arc::clone(&f.embedder), 0.5).unwrap();
    let none = FunctionLibrary::new(Arc::clone(&f.embedder), f.exec.config()).unwrap();
    fresh.save(&none, &empty, MAX).unwrap();
    assert_eq!(mode_of(fresh.dir()), 0o700);
    assert_eq!(mode_of(&fresh.dir().join(MANIFEST_FILE)), 0o600);

    set_umask(0o002);
    f.save();
    assert_eq!(mode_of(&f.manifest_path()), 0o600);
    let inode = fs::metadata(f.manifest_path()).unwrap().ino();
    let before = files_in(f.dir.path());
    f.save();
    assert_ne!(fs::metadata(f.manifest_path()).unwrap().ino(), inode);
    assert_eq!(files_in(f.dir.path()), before);
    assert_eq!(mode_of(&f.manifest_path()), 0o600);
}

/// S3: a component outside the store, under another name, or whose bytes differ from the
/// module's digest is refused and no manifest is written.
#[tokio::test]
async fn save_refuses_foreign_or_mismatched_component() {
    let f = fixture().await;
    let other = private_tempdir();
    fs::copy(
        f.component(ADD_RS),
        other.path().join(component_name(ADD_RS)),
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
            e.component = e.component.with_file_name(component_name(MULTIPLY_RS));
        }
    };
    let nested = f.dir.path().join("sub");
    fs::create_dir(&nested).unwrap();
    for (case, library) in [
        (
            "outside",
            library_in(
                &f.exec,
                &f.embedder,
                f.dir.path(),
                relocate(other.path().into()),
            ),
        ),
        (
            "nested",
            library_in(&f.exec, &f.embedder, f.dir.path(), relocate(nested.clone())),
        ),
        (
            "renamed",
            library_in(&f.exec, &f.embedder, f.dir.path(), renamed),
        ),
    ] {
        match f.store().save(&library, &f.entries, MAX) {
            Err(StoreError::BadComponentName { description }) => assert_eq!(description, ADD_DESC),
            other => panic!("{case}: expected BadComponentName, got {other:?}"),
        }
        assert!(!f.manifest_path().exists(), "{case}");
    }
    // An entry digest that is not the module's, then bytes on disk that are not either.
    let wrong = library_in(&f.exec, &f.embedder, f.dir.path(), |d, e| {
        if d == MULTIPLY_DESC {
            e.digest = ComponentDigest([7; 32]);
        }
    });
    let err = f.store().save(&wrong, &f.entries, MAX).unwrap_err();
    assert!(
        matches!(err, StoreError::DigestMismatch(ref n) if *n == component_name(MULTIPLY_RS)),
        "{err:?}"
    );
    fs::write(f.component(MULTIPLY_RS), b"TAMPERED").unwrap();
    let err = f.store().save(&f.library, &f.entries, MAX).unwrap_err();
    assert!(
        matches!(err, StoreError::DigestMismatch(ref n) if *n == component_name(MULTIPLY_RS)),
        "{err:?}"
    );
    assert!(!f.manifest_path().exists());
    // Over `max_component_bytes` at save.
    fs::copy(f.component(ADD_RS), f.component(MULTIPLY_RS)).unwrap();
    let err = f.store().save(&f.library, &f.entries, 10).unwrap_err();
    assert!(
        matches!(err, StoreError::ComponentTooLarge { max: 10, .. }),
        "{err:?}"
    );
    assert!(!f.manifest_path().exists());
}

/// Entry points over a hand-made record (the loader's crate-private path), with `keys`.
fn forged(f: &Fixture, record: EntryRecord, keys: &[&str]) -> EntryPoints {
    let mut registry = DescriptionRegistry::new(Arc::clone(&f.embedder), 0.5).unwrap();
    let record = Arc::new(record);
    for key in keys {
        registry.register(*key, Arc::clone(&record)).unwrap();
    }
    EntryPoints::from_registry(registry)
}

/// S3: an entry record whose root, component or digest differs from the library's entry for
/// its root, or whose keys are not its template and one query, is refused.
#[tokio::test]
async fn save_refuses_entry_record_mismatch() {
    let f = fixture().await;
    let good = (**f.entries.registry().get_exact(QUERY).unwrap()).clone();
    let t = template();
    let mut cases: Vec<(&str, EntryRecord, Vec<&str>, &str)> = Vec::new();
    let mut r = good.clone();
    r.digest = ComponentDigest([1; 32]);
    cases.push(("digest", r, vec![&t, QUERY], ROOT_MISMATCH));
    let mut r = good.clone();
    r.component = f.component(ADD_RS);
    cases.push(("component", r, vec![&t, QUERY], ROOT_MISMATCH));
    let mut r = good.clone();
    r.root = ADD_DESC.to_owned();
    cases.push(("root", r, vec![&t, QUERY], ROOT_MISMATCH));
    let mut r = good.clone();
    r.root = "not a function".to_owned();
    cases.push(("unknown root", r, vec![&t, QUERY], ROOT_MISMATCH));
    cases.push(("template only", good.clone(), vec![&t], ENTRY_KEYS));
    cases.push((
        "two queries",
        good.clone(),
        vec![&t, QUERY, "another query"],
        ENTRY_KEYS,
    ));
    cases.push(("no template key", good.clone(), vec![QUERY], ENTRY_KEYS));
    for (case, record, keys, problem) in cases {
        let entries = forged(&f, record, &keys);
        match f.store().save(&f.library, &entries, MAX) {
            Err(StoreError::Entry { problem: p, .. }) => assert_eq!(p, problem, "{case}"),
            other => panic!("{case}: expected Entry, got {other:?}"),
        }
        assert!(!f.manifest_path().exists(), "{case}");
    }
    // The genuine record through the same path saves.
    f.store()
        .save(&f.library, &forged(&f, good, &[&t, QUERY]), MAX)
        .unwrap();
}

/// L2: a symlinked, group-writable, world-writable or non-directory store is refused.
#[tokio::test]
async fn load_refuses_unsafe_dir() {
    let f = fixture().await;
    f.save();
    let other = private_tempdir();
    let link = other.path().join("link");
    std::os::unix::fs::symlink(f.dir.path(), &link).unwrap();
    let file = other.path().join("file");
    fs::write(&file, "").unwrap();
    let refused = |dir: &Path, needle: &str| match CacheStore::new(dir).load(&f.load_env()) {
        Err(StoreError::UnsafeDir { path, problem }) => {
            assert_eq!(path, dir);
            assert!(problem.contains(needle), "{problem}");
        }
        other => panic!("{}: expected UnsafeDir, got {other:?}", dir.display()),
    };
    refused(&link, "symlink");
    refused(&file, "not a directory");
    for mode in [0o770, 0o702, 0o777] {
        fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(mode)).unwrap();
        refused(f.dir.path(), "writable");
    }
    if rustix::process::geteuid().as_raw() != 0 {
        refused(Path::new("/usr"), "not owned");
    }
    fs::set_permissions(f.dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    f.load().unwrap();
}

/// L3: component names other than exactly `sha256(source).wasm` are refused.
#[tokio::test]
async fn load_refuses_bad_component_names() {
    let f = fixture().await;
    f.save();
    let name = component_name(ADD_RS);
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
        component_name(MULTIPLY_RS),
    ] {
        f.edit(|m| m["functions"][i]["component"] = json!(bad));
        match f.load() {
            Err(StoreError::BadComponentName { description }) => assert_eq!(description, ADD_DESC),
            other => panic!("{bad}: expected BadComponentName, got {other:?}"),
        }
    }
}

/// L3: a component that is a symlink (to a valid component inside the store or outside) or
/// not a regular file is refused.
#[tokio::test]
async fn load_refuses_symlinked_component() {
    let f = fixture().await;
    f.save();
    let target = f.component(ADD_RS);
    let inside = f.dir.path().join("inside-copy.wasm");
    fs::copy(&target, &inside).unwrap();
    let outside_dir = private_tempdir();
    let outside = outside_dir.path().join(component_name(ADD_RS));
    fs::copy(&target, &outside).unwrap();
    for to in [&inside, &outside] {
        fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(to, &target).unwrap();
        match f.load() {
            Err(StoreError::UnsafeFile { name, problem }) => {
                assert_eq!(name, component_name(ADD_RS));
                assert!(problem.contains("symlink"), "{problem}");
            }
            other => panic!("{}: expected UnsafeFile, got {other:?}", to.display()),
        }
    }
    fs::remove_file(&target).unwrap();
    fs::create_dir(&target).unwrap();
    match f.load() {
        Err(StoreError::UnsafeFile { problem, .. }) => assert!(problem.contains("regular")),
        other => panic!("expected UnsafeFile, got {other:?}"),
    }
    fs::remove_dir(&target).unwrap();
    fs::copy(&inside, &target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o620)).unwrap();
    match f.load() {
        Err(StoreError::UnsafeFile { problem, .. }) => assert!(problem.contains("writable")),
        other => panic!("expected UnsafeFile, got {other:?}"),
    }
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    f.load().unwrap();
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
    assert!(
        matches!(err, StoreError::DigestMismatch(ref n) if *n == component_name(ADD_RS)),
        "{err:?}"
    );
    fs::write(&target, b"NOT WASM AT ALL").unwrap();
    let err = f.load().unwrap_err();
    assert!(matches!(err, StoreError::DigestMismatch(_)), "{err:?}");
    // With the digest pinned to the garbage, the same file reaches compile and fails there.
    let garbage = hex::encode(Sha256::digest(b"NOT WASM AT ALL"));
    f.edit(|m| {
        for i in 0..m["functions"].as_array().unwrap().len() {
            if m["functions"][i]["component"] == component_name(ADD_RS) {
                m["functions"][i]["digest"] = json!(garbage);
            }
        }
    });
    let err = f.load().unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::Compile {
                source: HostError::InvalidComponent,
                ..
            }
        ),
        "{err:?}"
    );
}

/// L3: a component over `max_component_bytes` is refused (on the open handle); at the cap it
/// loads.
#[tokio::test]
async fn oversized_component_is_refused() {
    let f = fixture().await;
    f.save();
    let largest = FUNCTIONS
        .iter()
        .map(|(_, s)| fs::metadata(f.component(s)).unwrap().len())
        .max()
        .unwrap();
    let engine_with = |max: u64| {
        let mut host = HostConfig::default();
        host.max_component_bytes = usize::try_from(max).unwrap();
        HostEngine::new(&host).unwrap()
    };
    let load_with = |engine: &HostEngine| {
        let mut env = f.load_env();
        env.engine = engine;
        f.store().load(&env)
    };
    let small = engine_with(largest - 1);
    match load_with(&small) {
        Err(StoreError::ComponentTooLarge { size, max, .. }) => {
            assert_eq!((size, max), (largest, largest - 1));
        }
        other => panic!("expected ComponentTooLarge, got {other:?}"),
    }
    load_with(&engine_with(largest)).unwrap();
}

/// L4: only listed files are read: unreadable, symlinked and valid-looking stray files and a
/// stray directory are never opened or registered.
#[tokio::test]
async fn stray_files_are_not_loaded() {
    let f = fixture().await;
    f.save();
    let stray = f.dir.path().join(component_name("// a stray source"));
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
/// is `ADD_RS`'s bytes under the new name).
fn swap_source(f: &Fixture, source: &str) {
    let bytes = fs::read(f.component(ADD_RS)).unwrap();
    let dest = f.component(source);
    fs::write(&dest, &bytes).unwrap();
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o600)).unwrap();
    let i = f.function_index(ADD_DESC);
    f.edit(|m| {
        m["functions"][i]["source"] = json!(source);
        m["functions"][i]["component"] = json!(component_name(source));
        m["functions"][i]["digest"] = json!(hex::encode(Sha256::digest(&bytes)));
    });
}

/// L5: a stored source without narration, or one the gate rejects, is refused by name even
/// with a matching component name and digest.
#[tokio::test]
async fn load_rechecks_gate_and_narration() {
    let f = fixture().await;
    f.save();
    let silent = "// SILENT-SOURCE\npub fn run() -> Result<(), String> {\n    Ok(())\n}\n";
    f.gate.check(silent).unwrap();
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
            assert!(
                errors.iter().any(|e| e.construct == "include_str!"),
                "{errors:?}"
            );
        }
        other => panic!("expected SourceRejected, got {other:?}"),
    }
}

/// L6: the cap (at and one byte over) and every schema refusal.
#[tokio::test]
async fn manifest_cap_and_schema_refusals() {
    let f = fixture().await;
    f.save();
    let len = fs::metadata(f.manifest_path()).unwrap().len();
    f.store()
        .with_max_manifest_bytes(len)
        .load(&f.load_env())
        .unwrap();
    match f
        .store()
        .with_max_manifest_bytes(len - 1)
        .load(&f.load_env())
    {
        Err(StoreError::ManifestTooLarge { size, max }) => assert_eq!((size, max), (len, len - 1)),
        other => panic!("expected ManifestTooLarge, got {other:?}"),
    }
    let saved = fs::read(f.manifest_path()).unwrap();
    let reset = || fs::write(f.manifest_path(), &saved).unwrap();

    let add = f.function_index(ADD_DESC);
    let alias = f.function_index(ADD_AGAIN);
    fs::write(f.manifest_path(), b"{\"format\": ").unwrap();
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
    assert!(
        matches!(f.load(), Err(StoreError::WrongFormat { ref found }) if found == "something-else")
    );
    reset();
    f.edit(|m| {
        m["version"] = json!(2);
        m["new_in_v2"] = json!(true);
    });
    assert!(matches!(
        f.load(),
        Err(StoreError::UnsupportedVersion {
            found: 2,
            supported: 1
        })
    ));

    reset();
    f.edit(|m| {
        let dup = m["functions"][add].clone();
        m["functions"].as_array_mut().unwrap().push(dup);
    });
    assert!(
        matches!(f.load(), Err(StoreError::Duplicate { what: "description", ref value }) if value == ADD_DESC)
    );
    reset();
    f.edit(|m| m["entry_points"][0]["query"] = m["entry_points"][0]["template"].clone());
    assert!(matches!(
        f.load(),
        Err(StoreError::Duplicate {
            what: "entry key",
            ..
        })
    ));
    reset();
    f.edit(|m| {
        let mut second = m["entry_points"][0].clone();
        second["template"] = json!("another template {{x}}");
        m["entry_points"].as_array_mut().unwrap().push(second);
    });
    assert!(
        matches!(f.load(), Err(StoreError::Duplicate { what: "entry key", ref value }) if value == QUERY)
    );
    reset();
    f.edit(|m| m["entry_points"][0]["root"] = json!("not a listed function"));
    assert_entry_err(f.load(), UNKNOWN_ROOT);
    reset();
    f.edit(|m| m["entry_points"][0]["digest"] = json!("ab".repeat(32)));
    assert_entry_err(f.load(), ROOT_MISMATCH);
    reset();
    f.edit(|m| m["entry_points"][0]["component"] = json!(component_name(ADD_RS)));
    assert_entry_err(f.load(), ROOT_MISMATCH);
    reset();
    f.edit(move |m| m["functions"][alias]["digest"] = json!("cd".repeat(32)));
    assert!(
        matches!(f.load(), Err(StoreError::ConflictingDigest(ref n)) if *n == component_name(ADD_RS))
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
    reset();
    f.load().unwrap();
}

/// An embedder that fails on one text.
#[derive(Debug)]
struct FailOn(&'static str);

impl Embedder for FailOn {
    fn dim(&self) -> usize {
        256
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        if texts.contains(&self.0) {
            return Err(EmbedError::ZeroNorm);
        }
        FakeEmbedder::new(256)?.embed(texts)
    }
}

/// L7: a refusal at the last step (the last key's embedding) or in the last component returns
/// only an error, and the store still loads in full afterwards.
#[tokio::test]
async fn load_is_all_or_nothing() {
    let f = fixture().await;
    f.save();
    let mut env = f.load_env();
    env.embedder = Arc::new(FailOn(QUERY));
    assert!(matches!(f.store().load(&env), Err(StoreError::Registry(_))));
    let last = FUNCTIONS
        .iter()
        .map(|(_, s)| component_name(s))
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
    assert!(Arc::ptr_eq(
        original.get_exact(ADD_DESC).unwrap(),
        original.get_exact(ADD_AGAIN).unwrap()
    ));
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

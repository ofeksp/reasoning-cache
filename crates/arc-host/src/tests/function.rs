//! `build_function` (D30, D35): rejected sources never reach cargo, accepted ones build offline
//! and compile, the template stays byte-identical, and the host-owned `CARGO_HOME` checks
//! every `.crate`. The cargo-isolation evidence is in `tests::isolation`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use super::{engine, workspace_root};
use crate::function_build::{
    CRATES_IO_DIR, GENERATED_RS, TEMPLATE_FILES, TEMPLATE_MANIFEST, ambient_cargo_config,
    index_entry, locked_crates,
};
use crate::source_gate::tests::ACCEPTED_FIXTURES;
use crate::{
    BuildJob, Builder, CacheModule, CargoBuilder, FunctionBuildConfig, HostError, SourceGate,
    build_function_with,
};

/// The cargo home the tests copy registry files from (the gate pre-fetches the template).
pub(super) fn real_cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .filter(|h| !h.is_empty())
        .map_or_else(
            || Path::new(&std::env::var_os("HOME").unwrap()).join(".cargo"),
            PathBuf::from,
        )
}

/// Target directory shared by the `build_function` tests (outputs only).
fn shared_target() -> PathBuf {
    workspace_root().join("target/guests-fn")
}

/// The default config for `cache`, with the shared target directory and a work directory of
/// its own (under `cache`).
fn private_config(cache: &Path) -> FunctionBuildConfig {
    let mut config = FunctionBuildConfig::new(cache);
    config.target_dir = shared_target();
    config.registry_source = real_cargo_home();
    config
}

/// [`private_config`] with a work directory shared by the tests: the host `CARGO_HOME` path
/// then stays the same, so cargo rebuilds only the generated crate. Builds sharing it are
/// serialised by its lock.
fn config(cache: &Path) -> FunctionBuildConfig {
    let mut config = private_config(cache);
    config.work_dir = workspace_root().join("target/guests-fn-work");
    config
}

/// Copies the template's `.crate` files and index entries from the real cargo home into
/// `home` (a fake "user" cargo home), plus the index `config.json`.
pub(super) fn copy_registry(home: &Path) {
    let real = real_cargo_home();
    let (src_cache, src_index) = (
        real.join("registry/cache").join(CRATES_IO_DIR),
        real.join("registry/index").join(CRATES_IO_DIR),
    );
    let (cache, index) = (
        home.join("registry/cache").join(CRATES_IO_DIR),
        home.join("registry/index").join(CRATES_IO_DIR),
    );
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::create_dir_all(&index).unwrap();
    std::fs::copy(src_index.join("config.json"), index.join("config.json")).unwrap();
    for krate in locked_crates().unwrap() {
        let file = format!("{}-{}.crate", krate.name, krate.version);
        std::fs::copy(src_cache.join(&file), cache.join(&file)).unwrap();
        let entry = index_entry(&krate.name);
        std::fs::create_dir_all(index.join(&entry).parent().unwrap()).unwrap();
        std::fs::copy(src_index.join(&entry), index.join(&entry)).unwrap();
    }
}

/// Wraps [`CargoBuilder`], counting calls.
#[derive(Default)]
struct Counting(Cell<usize>);

impl Builder for Counting {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        self.0.set(self.0.get() + 1);
        CargoBuilder.build(job)
    }
}

/// Every file below `dir`, relative, sorted.
fn files_below(dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path.strip_prefix(dir).unwrap();
                out.insert(rel.to_string_lossy().into_owned());
            }
        }
    }
    out
}

/// What the build directory looked like before and after cargo ran.
#[derive(Default)]
struct Snapshot {
    before: BTreeSet<String>,
    after: BTreeSet<String>,
    manifest_lock_before: Vec<Vec<u8>>,
    manifest_lock_after: Vec<Vec<u8>>,
    generated: String,
}

/// Wraps [`CargoBuilder`], recording the build directory around the cargo run.
#[derive(Default)]
struct Inspecting(RefCell<Snapshot>);

impl Builder for Inspecting {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        // manifest = <build>/guests/template/Cargo.toml
        let build_dir = job.manifest.ancestors().nth(3).unwrap().to_owned();
        let read_pair = || {
            ["guests/template/Cargo.toml", "guests/template/Cargo.lock"]
                .map(|f| std::fs::read(build_dir.join(f)).unwrap())
                .to_vec()
        };
        {
            let mut s = self.0.borrow_mut();
            s.before = files_below(&build_dir);
            s.manifest_lock_before = read_pair();
            s.generated = std::fs::read_to_string(build_dir.join(GENERATED_RS)).unwrap();
        }
        let result = CargoBuilder.build(job);
        let mut s = self.0.borrow_mut();
        s.after = files_below(&build_dir);
        s.manifest_lock_after = read_pair();
        result
    }
}

fn echo_source() -> &'static str {
    "pub fn run() -> Result<(), String> {\n    arc_guest::narrate(\"echo\").map_err(|e| e.to_string())\n}\n"
}

#[test]
fn build_function_builds_offline() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let config = config(&cache);
    let engine = engine();
    for (name, source) in ACCEPTED_FIXTURES {
        let wasm = build_function_with(
            source,
            &SourceGate::default(),
            &cache,
            &config,
            &CargoBuilder,
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        let expected = cache.join(format!("{}.wasm", hex::encode(Sha256::digest(source))));
        assert_eq!(wasm, expected, "{name}");
        let bytes = std::fs::read(&wasm).unwrap();
        CacheModule::compile(&engine, &bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn build_function_rejected_never_reaches_cargo() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let config = private_config(&cache);
    let builder = Counting::default();
    // A first, accepted build creates the work directory.
    build_function_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config,
        &builder,
    )
    .unwrap();
    assert_eq!(builder.0.get(), 1);
    // Its fresh build directory is gone; only the lock and the host home remain.
    let left: BTreeSet<String> = std::fs::read_dir(&config.work_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        left,
        BTreeSet::from([".lock".to_owned(), "cargo-home".to_owned()])
    );
    let before = files_below(&cache);

    let rejected = "pub fn run() -> Result<(), String> {\n    let _k = include_str!(\"../../.env\");\n    Ok(())\n}\n";
    match build_function_with(rejected, &SourceGate::default(), &cache, &config, &builder) {
        Err(HostError::SourceRejected(errors)) => {
            assert_eq!(errors.len(), 1, "{errors:#?}");
            assert_eq!(errors[0].construct, "include_str!");
        }
        other => panic!("expected SourceRejected, got {other:?}"),
    }
    assert_eq!(builder.0.get(), 1, "the rejected source reached cargo");
    // No temp dir left behind, nothing new written.
    assert_eq!(files_below(&cache), before);
    let digest = hex::encode(Sha256::digest(rejected));
    assert!(!cache.join(format!("{digest}.wasm")).exists());
}

#[test]
fn build_function_template_is_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let inspect = Inspecting::default();
    build_function_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config(&cache),
        &inspect,
    )
    .unwrap();
    let s = inspect.0.into_inner();

    // The embedded template equals the committed files.
    // The build directory mirrors the repository layout.
    let root = workspace_root();
    for (rel, contents) in TEMPLATE_FILES {
        let committed = std::fs::read(root.join(rel)).unwrap();
        assert_eq!(
            committed,
            contents.as_bytes(),
            "{rel} differs from the repo"
        );
    }
    // Cargo.toml and Cargo.lock: identical to the template before and after cargo ran.
    let template = [
        TEMPLATE_FILES[0].1.as_bytes(),
        TEMPLATE_FILES[1].1.as_bytes(),
    ];
    assert_eq!(s.manifest_lock_before, template);
    assert_eq!(s.manifest_lock_after, template);
    // Every file is a template file or `src/generated.rs`, and cargo added none.
    let expected: BTreeSet<String> = TEMPLATE_FILES
        .iter()
        .map(|(rel, _)| (*rel).to_owned())
        .chain([GENERATED_RS.to_owned()])
        .collect();
    assert_eq!(s.before, expected);
    assert_eq!(s.after, expected);
    assert_eq!(s.generated, echo_source());
    assert_eq!(TEMPLATE_MANIFEST, TEMPLATE_FILES[0].0);
}

/// The spec's "source carrying a `build.rs`": the API takes one string, so a `fn main` that
/// writes files is inert code in a cdylib; and a `build.rs` file planted next to the template
/// manifest is not run either (`build = false`).
#[test]
fn build_function_build_rs_is_inert() {
    /// Plants `build.rs` beside the template manifest before running cargo.
    struct PlantBuildRs(PathBuf);
    impl Builder for PlantBuildRs {
        fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
            let script = format!(
                "fn main() {{ let _ = std::fs::write({:?}, \"x\"); }}\n",
                self.0.display().to_string()
            );
            std::fs::write(job.manifest.with_file_name("build.rs"), script).unwrap();
            CargoBuilder.build(job)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("BUILD_RS_RAN");
    let source = format!(
        "fn main() {{\n    let _ = std::fs::write({:?}, \"x\");\n}}\n\npub fn run() -> Result<(), String> {{\n    Ok(())\n}}\n",
        marker.display().to_string()
    );
    let cache = dir.path().join("cache");
    let wasm = build_function_with(
        &source,
        &SourceGate::default(),
        &cache,
        &config(&cache),
        &PlantBuildRs(marker.clone()),
    )
    .unwrap();
    CacheModule::compile(&engine(), &std::fs::read(wasm).unwrap()).unwrap();
    assert!(
        !marker.exists(),
        "a build script or `fn main` ran on the host"
    );
}

#[test]
fn build_function_is_deterministic_per_source() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let config = config(&cache);
    let gate = SourceGate::default();
    let a = build_function_with(echo_source(), &gate, &cache, &config, &CargoBuilder).unwrap();
    let b = build_function_with(echo_source(), &gate, &cache, &config, &CargoBuilder).unwrap();
    assert_eq!(a, b);
    let other = echo_source().replace("echo", "other");
    let c = build_function_with(&other, &gate, &cache, &config, &CargoBuilder).unwrap();
    assert_ne!(a, c);
}

/// The host checks every `.crate` against `Cargo.lock` (cargo does not: `tests::isolation::
/// control_cargo_trusts_cached_crates`).
#[test]
fn build_function_rejects_tampered_crate() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user-home");
    copy_registry(&user);
    let krate = locked_crates()
        .unwrap()
        .into_iter()
        .find(|k| k.name == "zmij")
        .unwrap();
    let file = user
        .join("registry/cache")
        .join(CRATES_IO_DIR)
        .join(format!("zmij-{}.crate", krate.version));
    let mut bytes = std::fs::read(&file).unwrap();
    bytes.push(0);
    std::fs::write(&file, bytes).unwrap();

    let cache = dir.path().join("cache");
    let mut config = config(&cache);
    config.registry_source = user.clone();
    let builder = Counting::default();
    match build_function_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config,
        &builder,
    ) {
        Err(HostError::Registry { package, problem }) => {
            assert_eq!(package, format!("zmij-{}", krate.version));
            assert!(problem.contains("checksum"), "{problem}");
        }
        other => panic!("expected Registry, got {other:?}"),
    }
    assert_eq!(builder.0.get(), 0);

    // A missing `.crate` fails the same way, before cargo.
    std::fs::remove_file(&file).unwrap();
    match build_function_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config,
        &builder,
    ) {
        Err(HostError::Registry { problem, .. }) => assert!(problem.contains("cargo fetch")),
        other => panic!("expected Registry, got {other:?}"),
    }
    assert_eq!(builder.0.get(), 0);
}

/// Index entries are copied without a host check, but cargo compares the checksum in the entry
/// with `Cargo.lock`, so an entry that points at different contents fails the build.
#[test]
fn build_function_index_checksum_must_match_lock() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user-home");
    copy_registry(&user);
    let krate = locked_crates()
        .unwrap()
        .into_iter()
        .find(|k| k.name == "zmij")
        .unwrap();
    let entry = user
        .join("registry/index")
        .join(CRATES_IO_DIR)
        .join(index_entry("zmij"));
    // The entry is a binary header plus JSON lines; overwrite the checksum in place.
    let mut bytes = std::fs::read(&entry).unwrap();
    let needle = krate.checksum.as_bytes();
    let at = bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("the entry holds the locked checksum");
    bytes[at..at + needle.len()].fill(b'0');
    std::fs::write(&entry, bytes).unwrap();

    let cache = dir.path().join("cache");
    let mut config = config(&cache);
    config.registry_source = user;
    match build_function_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config,
        &CargoBuilder,
    ) {
        Err(HostError::GuestBuild(log)) => {
            assert!(log.contains("unable to verify that `zmij"), "{log}");
        }
        other => panic!("expected GuestBuild, got {other:?}"),
    }
}

/// The host-owned `CARGO_HOME` holds exactly the verified `.crate` files, their index entries
/// and `config.json`: no config, credentials, `git/`, `bin/` or extracted sources from the
/// user's home, even when the user's home has them.
#[test]
fn host_cargo_home_holds_only_verified_registry_files() {
    /// Records the host home's files when cargo would start, then builds.
    struct HomeFiles(RefCell<BTreeSet<String>>);
    impl Builder for HomeFiles {
        fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
            *self.0.borrow_mut() = files_below(job.cargo_home);
            CargoBuilder.build(job)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user-home");
    copy_registry(&user);
    for extra in [
        "config.toml",
        "config",
        "credentials.toml",
        "bin/cargo-evil",
        "git/db/x",
        "registry/src/index.crates.io-1949cf8c6b5b557f/zmij-1.0.23/src/lib.rs",
    ] {
        let path = user.join(extra);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "planted").unwrap();
    }
    let cache = dir.path().join("cache");
    let mut config = config(&cache);
    config.registry_source = user;
    let home = HomeFiles(RefCell::new(BTreeSet::new()));
    build_function_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config,
        &home,
    )
    .unwrap();

    let mut expected = BTreeSet::from([format!("registry/index/{CRATES_IO_DIR}/config.json")]);
    for krate in locked_crates().unwrap() {
        expected.insert(format!(
            "registry/cache/{CRATES_IO_DIR}/{}-{}.crate",
            krate.name, krate.version
        ));
        let entry = index_entry(&krate.name);
        expected.insert(format!(
            "registry/index/{CRATES_IO_DIR}/{}",
            entry.display()
        ));
    }
    assert_eq!(home.0.into_inner(), expected);
}

#[test]
fn ambient_root_cargo_config_is_detected() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(ambient_cargo_config(root.path()), None);
    std::fs::create_dir(root.path().join(".cargo")).unwrap();
    assert_eq!(ambient_cargo_config(root.path()), None);
    for name in ["config", "config.toml"] {
        let path = root.path().join(".cargo").join(name);
        std::fs::write(&path, "").unwrap();
        assert_eq!(ambient_cargo_config(root.path()), Some(path.clone()));
        std::fs::remove_file(&path).unwrap();
    }
    // A dangling symlink counts too (cargo would follow it if it pointed somewhere).
    let link = root.path().join(".cargo/config.toml");
    std::os::unix::fs::symlink(root.path().join("nowhere"), &link).unwrap();
    assert_eq!(ambient_cargo_config(root.path()), Some(link));
    // The real `/` of this machine has none (otherwise every `build_function` test fails).
    assert_eq!(ambient_cargo_config(Path::new("/")), None);
}

#[test]
fn build_function_refuses_unsafe_work_dir() {
    use std::os::unix::fs::PermissionsExt as _;

    struct Fails;
    impl Builder for Fails {
        fn build(&self, _: &BuildJob<'_>) -> Result<PathBuf, HostError> {
            Err(HostError::MissingArtifact(PathBuf::new()))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let builder = Counting::default();
    let gate = SourceGate::default();

    let mut config = config(&cache);
    config.work_dir = dir.path().join("open");
    std::fs::create_dir(&config.work_dir).unwrap();
    std::fs::set_permissions(&config.work_dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    match build_function_with(echo_source(), &gate, &cache, &config, &builder) {
        Err(HostError::UnsafeWorkDir { problem, .. }) => assert!(problem.contains("writable")),
        other => panic!("expected UnsafeWorkDir, got {other:?}"),
    }

    let target = dir.path().join("elsewhere");
    std::fs::create_dir(&target).unwrap();
    config.work_dir = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &config.work_dir).unwrap();
    match build_function_with(echo_source(), &gate, &cache, &config, &builder) {
        Err(HostError::UnsafeWorkDir { problem, .. }) => assert!(problem.contains("symlink")),
        other => panic!("expected UnsafeWorkDir, got {other:?}"),
    }
    assert_eq!(builder.0.get(), 0);

    // A fresh work directory is created 0700 (the build itself is not needed here).
    config.work_dir = dir.path().join("fresh/work");
    let err = build_function_with(echo_source(), &gate, &cache, &config, &Fails).unwrap_err();
    assert!(matches!(err, HostError::MissingArtifact(_)), "{err:?}");
    let mode = std::fs::metadata(&config.work_dir)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn locked_crates_cover_the_template_lock() {
    let crates = locked_crates().unwrap();
    let names: BTreeSet<&str> = crates.iter().map(|k| k.name.as_str()).collect();
    for name in ["serde", "serde_derive", "serde_json", "wit-bindgen", "syn"] {
        assert!(names.contains(name), "{name} missing: {names:?}");
    }
    assert!(crates.iter().all(|k| k.checksum.len() == 64));
    assert_eq!(index_entry("a"), Path::new(".cache/1/a"));
    assert_eq!(index_entry("ab"), Path::new(".cache/2/ab"));
    assert_eq!(index_entry("syn"), Path::new(".cache/3/s/syn"));
    assert_eq!(
        index_entry("Serde_json"),
        Path::new(".cache/se/rd/serde_json")
    );
}

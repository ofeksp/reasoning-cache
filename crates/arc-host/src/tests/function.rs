//! `build_function` (D30, D35): rejected sources never reach cargo, accepted ones build offline
//! and compile, the template stays byte-identical, and the host-owned `CARGO_HOME` checks
//! every `.crate`. The cargo-isolation evidence is in `tests::isolation`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use super::{engine, private_tempdir, workspace_root};
use crate::function_build::{
    ARC_GUEST_WORKSPACE, BuildJob, Builder, CARGO_HOME_DIR, CARGO_HOME_MARKER, CRATES_IO_DIR,
    CargoBuilder, GENERATED_RS, TEMPLATE_FILES, TEMPLATE_MANIFEST, ambient_cargo_config,
    build_component_with, build_function_with, component_file_name, foreign_home_problem,
    index_entry, is_component_file_name, locked_crates,
};
use crate::source_gate::tests::ACCEPTED_FIXTURES;
use crate::{CacheModule, FunctionBuildConfig, HostError, RegistryProblem, SourceGate};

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
/// its own (under `cache`). The target-size cap is lifted: the shared target persists across
/// runs in a checkout and grows (e.g. when the managed cargo home path changes, cargo rebuilds
/// deps next to the old ones), so the default 2 GiB cap could fire first and flip a test that
/// asserts success or another refusal. Tests of the cap set their own target and cap.
fn private_config(cache: &Path) -> FunctionBuildConfig {
    let mut config = FunctionBuildConfig::new(cache);
    config.target_dir = shared_target();
    config.max_target_bytes = u64::MAX;
    config.registry_source = real_cargo_home();
    config
}

/// [`private_config`] with a work directory shared by the tests and the shared target
/// directory itself as cargo's target (`target_per_source` off, D40): the host `CARGO_HOME`
/// path then stays the same, so cargo rebuilds only the generated crate. Builds sharing it are
/// serialised by its lock.
pub(super) fn config(cache: &Path) -> FunctionBuildConfig {
    let mut config = private_config(cache);
    config.work_dir = workspace_root().join("target/guests-fn-work");
    config.target_per_source = false;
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
    let dir = private_tempdir();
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
    let dir = private_tempdir();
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
        BTreeSet::from([".lock".to_owned(), CARGO_HOME_DIR.to_owned()])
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
    let dir = private_tempdir();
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
        .chain([GENERATED_RS.to_owned(), ARC_GUEST_WORKSPACE.0.to_owned()])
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

    let dir = private_tempdir();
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
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let config = config(&cache);
    let gate = SourceGate::default();
    // The path is per source. M5/02b: a rebuild is not always byte-identical, and publishing
    // never replaces, so the second build is only built (its path compared), not published.
    let a = build_function_with(echo_source(), &gate, &cache, &config, &CargoBuilder).unwrap();
    let b = build_component_with(echo_source(), &gate, &cache, &config, &CargoBuilder).unwrap();
    assert_eq!(a, b.path);
    let other = echo_source().replace("echo", "other");
    let c = build_function_with(&other, &gate, &cache, &config, &CargoBuilder).unwrap();
    assert_ne!(a, c);
}

/// The host checks every `.crate` against `Cargo.lock` (cargo does not: `tests::isolation::
/// control_cargo_trusts_cached_crates`).
#[test]
fn build_function_rejects_tampered_crate() {
    let dir = private_tempdir();
    let user = dir.path().join("user-home");
    copy_registry(&user);
    let cache = dir.path().join("cache");
    let mut config = config(&cache);
    config.registry_source = user.clone();
    let builder = Counting::default();
    let build = || {
        build_function_with(
            echo_source(),
            &SourceGate::default(),
            &cache,
            &config,
            &builder,
        )
    };
    // Every locked crate is checked, not just some: tamper each in turn.
    for krate in locked_crates().unwrap() {
        let package = format!("{}-{}", krate.name, krate.version);
        let file = user
            .join("registry/cache")
            .join(CRATES_IO_DIR)
            .join(format!("{package}.crate"));
        let original = std::fs::read(&file).unwrap();
        let mut bytes = original.clone();
        bytes.push(0);
        std::fs::write(&file, bytes).unwrap();
        match build() {
            Err(HostError::Registry {
                package: p,
                problem: RegistryProblem::ChecksumMismatch,
            }) => assert_eq!(p, package),
            other => panic!("{package}: expected ChecksumMismatch, got {other:?}"),
        }
        // A missing `.crate` is a different error, keeping the I/O cause.
        std::fs::remove_file(&file).unwrap();
        match build() {
            Err(HostError::Registry {
                package: p,
                problem: RegistryProblem::Missing { what, source },
            }) => {
                assert_eq!((p.as_str(), what), (package.as_str(), ".crate"));
                assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("{package}: expected Missing, got {other:?}"),
        }
        std::fs::write(&file, original).unwrap();
    }
    assert_eq!(builder.0.get(), 0);
}

/// Index entries are copied without a host check, but cargo compares the checksum in the entry
/// with `Cargo.lock`, so an entry that points at different contents fails the build.
#[test]
fn build_function_index_checksum_must_match_lock() {
    let dir = private_tempdir();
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

    let dir = private_tempdir();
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

    let mut expected = BTreeSet::from([
        CARGO_HOME_MARKER.to_owned(),
        format!("registry/index/{CRATES_IO_DIR}/config.json"),
    ]);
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
    let root = private_tempdir();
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

    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let builder = Counting::default();
    let gate = SourceGate::default();

    let mut config = config(&cache);
    // Group- or world-writable work or target directories are refused.
    for mode in [0o777, 0o775, 0o770, 0o702] {
        for which in ["work", "target"] {
            let open = dir.path().join(format!("open-{which}-{mode:o}"));
            std::fs::create_dir(&open).unwrap();
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(mode)).unwrap();
            let mut config = config.clone();
            config.work_dir = dir.path().join(format!("work-{mode:o}"));
            if which == "work" {
                config.work_dir.clone_from(&open);
            } else {
                config.target_dir.clone_from(&open);
            }
            match build_function_with(echo_source(), &gate, &cache, &config, &builder) {
                Err(HostError::UnsafeWorkDir { path, problem }) => {
                    assert_eq!(path, open);
                    assert!(problem.contains("writable"), "{problem}");
                }
                other => panic!("{which} {mode:o}: expected UnsafeWorkDir, got {other:?}"),
            }
        }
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

/// `/` (the cargo config root) is injectable: a `.cargo/config.toml` there stops the build
/// before anything is written or cargo runs.
#[test]
fn build_function_refuses_ambient_root_config() {
    let dir = private_tempdir();
    let root = dir.path().join("root");
    std::fs::create_dir_all(root.join(".cargo")).unwrap();
    let planted = root.join(".cargo/config.toml");
    std::fs::write(&planted, "[build]\nrustc-wrapper = \"/nonexistent\"\n").unwrap();
    let cache = dir.path().join("cache");
    let mut config = private_config(&cache);
    config.cargo_config_root = root;
    let builder = Counting::default();
    match build_function_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config,
        &builder,
    ) {
        Err(HostError::AmbientCargoConfig(found)) => assert_eq!(found, planted),
        other => panic!("expected AmbientCargoConfig, got {other:?}"),
    }
    assert_eq!(builder.0.get(), 0);
    assert!(!cache.exists());
    // The default root is `/`.
    assert_eq!(
        FunctionBuildConfig::new(&cache).cargo_config_root,
        Path::new("/")
    );
}

/// Two builds in one work directory never overlap (its lock).
#[test]
fn build_function_serialises_builds_sharing_a_work_dir() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    struct Overlap<'a>(&'a AtomicUsize, &'a AtomicUsize);
    impl Builder for Overlap<'_> {
        fn build(&self, _: &BuildJob<'_>) -> Result<PathBuf, HostError> {
            let now = self.0.fetch_add(1, SeqCst) + 1;
            self.1.fetch_max(now, SeqCst);
            // Only forces overlap if there were no lock; the assertion is on the peak.
            std::thread::sleep(std::time::Duration::from_millis(300));
            self.0.fetch_sub(1, SeqCst);
            Err(HostError::MissingArtifact(PathBuf::new()))
        }
    }
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    // One work directory, two target directories: only the work-directory lock can serialise.
    let base = config(&cache);
    let configs: Vec<FunctionBuildConfig> = (0..2)
        .map(|i| {
            let mut c = base.clone();
            c.target_dir = dir.path().join(format!("target-{i}"));
            c
        })
        .collect();
    let (inflight, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for config in &configs {
            let (cache, inflight, peak) = (&cache, &inflight, &peak);
            s.spawn(move || {
                let _ = build_function_with(
                    echo_source(),
                    &SourceGate::default(),
                    cache,
                    config,
                    &Overlap(inflight, peak),
                );
            });
        }
    });
    assert_eq!(
        peak.load(SeqCst),
        1,
        "two builds ran concurrently in one work dir"
    );
}

/// A source that narrates `marker`.
fn marker_source(marker: &str) -> String {
    format!(
        "pub fn run() -> Result<(), String> {{\n    arc_guest::narrate(\"{marker}\").map_err(|e| e.to_string())\n}}\n"
    )
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// [`CargoBuilder`], then, before the host reads the `.wasm`, a wait for the other build to
/// finish its cargo run too, standing in for a descheduled thread (the security review's race
/// reproduction). If the other build has not even started 3 s after this one finished (the
/// target-directory lock holds it back), the wait ends.
struct WaitForOther<'a> {
    started: &'a std::sync::atomic::AtomicUsize,
    finished: &'a std::sync::atomic::AtomicUsize,
}

impl Builder for WaitForOther<'_> {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        use std::sync::atomic::Ordering::SeqCst;
        use std::time::{Duration, Instant};
        self.started.fetch_add(1, SeqCst);
        let wasm = CargoBuilder.build(job)?;
        self.finished.fetch_add(1, SeqCst);
        let done = Instant::now();
        while self.finished.load(SeqCst) < 2
            && (self.started.load(SeqCst) == 2 || done.elapsed() < Duration::from_secs(3))
            && done.elapsed() < Duration::from_secs(170)
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(wasm)
    }
}

/// Concurrent builds of different sources, in one config and in two work directories sharing
/// a target directory: each `<sha>.wasm` holds its own code (the target-directory lock).
#[test]
fn build_function_concurrent_builds_keep_their_own_code() {
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let same = config(&cache);
    let mut other = same.clone();
    other.work_dir = dir.path().join("other-work");
    for (label, configs) in [
        ("one config", [&same, &same]),
        ("two work dirs", [&same, &other]),
    ] {
        let markers = [format!("AAAA-{label}"), format!("BBBB-{label}")];
        let (started, finished) = Default::default();
        let builder = WaitForOther {
            started: &started,
            finished: &finished,
        };
        let builder = &builder;
        let built: Vec<PathBuf> = std::thread::scope(|s| {
            let handles: Vec<_> = markers
                .iter()
                .zip(configs)
                .map(|(marker, config)| {
                    let cache = &cache;
                    s.spawn(move || {
                        build_function_with(
                            &marker_source(marker),
                            &SourceGate::default(),
                            cache,
                            config,
                            builder,
                        )
                        .unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (i, wasm) in built.iter().enumerate() {
            let source = marker_source(&markers[i]);
            let digest = hex::encode(Sha256::digest(&source));
            assert_eq!(*wasm, cache.join(format!("{digest}.wasm")));
            let bytes = std::fs::read(wasm).unwrap();
            assert!(
                contains(&bytes, markers[i].as_bytes()),
                "{label}: own code missing"
            );
            assert!(
                !contains(&bytes, markers[1 - i].as_bytes()),
                "{label}: holds the other build's code"
            );
        }
    }
}

/// A source whose module embeds `1 << 26` bytes (a 67 MB component).
const BIG_SOURCE: &str = "static BIG: [u8; 1 << 26] = [7u8; 1 << 26];\n\n\
    pub fn run() -> Result<(), String> {\n    \
    let n = arc_guest::load(\"index\").map_err(|e| e.to_string())?.map_or(0, |e| e.description.len());\n    \
    arc_guest::narrate(&format!(\"{}\", BIG[n % BIG.len()])).map_err(|e| e.to_string())\n}\n";

/// An oversized `.wasm` is refused before it is read; nothing reaches the cache directory.
#[test]
fn build_function_refuses_oversized_component() {
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let config = config(&cache);
    match build_function_with(
        BIG_SOURCE,
        &SourceGate::default(),
        &cache,
        &config,
        &CargoBuilder,
    ) {
        Err(HostError::BuildOutputTooLarge { what, size, max }) => {
            assert_eq!(what, "component");
            assert_eq!(max, 4 << 20, "E4: generated components are capped at 4 MiB");
            assert!(size > 1 << 26, "{size}");
        }
        other => panic!("expected BuildOutputTooLarge, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_dir(&cache).unwrap().count(),
        0,
        "cache dir not empty"
    );
}

/// A target directory over its cap fails the build and is emptied (except its lock).
#[test]
fn build_function_caps_the_target_dir() {
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let mut config = config(&cache);
    config.target_dir = dir.path().join("target");
    config.max_target_bytes = 1 << 20;
    match build_function_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config,
        &CargoBuilder,
    ) {
        Err(HostError::BuildOutputTooLarge { what, size, max }) => {
            assert_eq!((what, max), ("target directory", 1 << 20));
            assert!(size > 1 << 20);
        }
        other => panic!("expected BuildOutputTooLarge, got {other:?}"),
    }
    let left: Vec<_> = std::fs::read_dir(&config.target_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, [crate::function_build::TARGET_LOCK]);
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
}

/// `RLIMIT_CPU` kills a compiler spinning in const evaluation well before the wall-clock
/// timeout. Linux and macOS both enforce it. The default gate refuses
/// `#[allow(long_running_const_eval)]` (M4/16 A, D58 a), so the source gets past a gate widened
/// through the test-only seam; no production API can do that (A4).
#[test]
fn build_function_cpu_limit_kills_a_spinning_compiler() {
    let _heavy = super::heavy_lock();
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let mut config = config(&cache);
    config.build.cpu_seconds = Some(10);
    config.build.timeout = std::time::Duration::from_secs(170);
    let source = "#[allow(long_running_const_eval)]\nconst SPIN: u64 = {\n    let mut i = 0_u64;\n    \
                  loop {\n        i = i.wrapping_add(1);\n        if i == 0 {\n            break i;\n        }\n    }\n};\n\n\
                  pub fn run() -> Result<(), String> {\n    arc_guest::narrate(&format!(\"{SPIN}\")).map_err(|e| e.to_string())\n}\n";
    assert!(SourceGate::default().check(source).is_err());
    let gate = SourceGate::default().with_lint_allowed_for_tests("long_running_const_eval");
    gate.check(source).unwrap();
    let start = std::time::Instant::now();
    match build_function_with(source, &gate, &cache, &config, &CargoBuilder) {
        // The compiler ended by SIGXCPU (signal 24 on Linux and macOS), not SIGKILL or a timeout.
        Err(HostError::GuestBuild(log)) => {
            assert!(log.contains("(signal: 24"), "{log}");
        }
        other => panic!("expected GuestBuild (SIGXCPU), got {other:?}"),
    }
    assert!(
        start.elapsed() < std::time::Duration::from_secs(120),
        "{:?}",
        start.elapsed()
    );
}

/// `RLIMIT_AS` stops a compiler that needs more memory than allowed. Linux only: macOS does
/// not enforce an address-space limit (D35), so the wrapper does not set one there.
#[cfg(target_os = "linux")]
#[test]
fn build_function_memory_limit_stops_a_huge_build() {
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let mut config = config(&cache);
    config.build.memory_bytes = Some(1 << 30);
    // Control: an ordinary source builds under the same limit, so the failure below is the
    // big static's, not the limit breaking every build.
    build_function_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config,
        &CargoBuilder,
    )
    .unwrap();
    // 256 MiB static: rustc needs about 1.3 GB to compile it; without the limit it builds
    // (and then fails the `.wasm` cap instead, a different error).
    let source = BIG_SOURCE.replace("1 << 26", "1 << 28");
    match build_function_with(
        &source,
        &SourceGate::default(),
        &cache,
        &config,
        &CargoBuilder,
    ) {
        // Only rustc's own out-of-memory reports; a build failing or killed for another reason
        // fails this test instead of passing it.
        Err(HostError::GuestBuild(log)) => assert!(rustc_out_of_memory(&log), "{log}"),
        other => panic!("expected GuestBuild, got {other:?}"),
    }
}

/// Whether a build log is one of rustc's two known reports of running out of memory under
/// `RLIMIT_AS`: its const evaluator turning the failed allocation into E0080 (`x86_64` CI), or
/// LLVM aborting with "out of memory" and `SIGABRT` (aarch64, rustc 1.100.0). Any other error
/// or signal is not.
fn rustc_out_of_memory(log: &str) -> bool {
    let const_eval = log.contains("tried to allocate more memory than available to compiler");
    let llvm_abort = log.contains("LLVM ERROR: out of memory")
        && log.contains("(signal: 6, SIGABRT: process abort signal)");
    const_eval || llvm_abort
}

/// [`rustc_out_of_memory`] accepts exactly the two known reports and rejects other crashes and
/// errors, so the memory-limit test cannot pass on an unrelated failure.
#[test]
fn rustc_out_of_memory_accepts_only_the_known_reports() {
    let died = |signal: &str| {
        format!(
            "error: could not compile `cache-fn` (lib)\n\nCaused by:\n  process didn't exit \
             successfully: `<toolchain>/bin/rustc --crate-name cache_fn` ({signal})\n"
        )
    };
    let abort = died("signal: 6, SIGABRT: process abort signal");
    let segv = died("signal: 11, SIGSEGV: invalid memory reference");
    let kill = died("signal: 9, SIGKILL: kill");
    let llvm = "rustc-LLVM ERROR: out of memory\nAllocation failed\n";
    let e0080 = "error[E0080]: tried to allocate more memory than available to compiler\n";
    // Accepted: the two reports as rustc 1.100.0 prints them.
    assert!(rustc_out_of_memory(&format!("{llvm}{abort}")));
    assert!(rustc_out_of_memory(&format!(
        "{e0080}error: could not compile `cache-fn` (lib) due to 1 previous error\n"
    )));
    // Rejected: the LLVM report with another signal or none, an abort without it, other
    // crashes and errors, an empty log.
    for log in [
        format!("{llvm}{segv}"),
        format!("{llvm}{kill}"),
        format!("{llvm}error: could not compile `cache-fn` (lib)\n"),
        abort.clone(),
        segv,
        format!("rustc-LLVM ERROR: Cannot select: intrinsic\n{abort}"),
        "error[E0080]: evaluation panicked: explicit panic\n".to_owned(),
        "error[E0308]: mismatched types\n".to_owned(),
        String::new(),
    ] {
        assert!(!rustc_out_of_memory(&log), "accepted:\n{log}");
    }
}

/// The limits wrapper passes the limits and the command as positional parameters, never in
/// the script text; `RLIMIT_AS` is set only where the OS enforces it.
#[test]
fn rlimit_wrapper_uses_positional_parameters() {
    let mut cmd = std::process::Command::new("cargo");
    cmd.args(["build", "$(touch /tmp/x)"])
        .env_clear()
        .env("PATH", "/bin")
        .current_dir("/");
    let options = crate::BuildOptions {
        cpu_seconds: Some(7),
        memory_bytes: Some(3 << 30),
        ..crate::BuildOptions::default()
    };
    let sh = crate::guest_build::with_rlimits(cmd, &options);
    assert_eq!(sh.get_program(), "/bin/sh");
    let args: Vec<_> = sh
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(args[0], "-c");
    assert!(!args[1].contains("cargo") && !args[1].contains("touch"));
    assert_eq!(args[1].contains("ulimit -v"), cfg!(target_os = "linux"));
    assert_eq!(
        &args[2..],
        [
            "sh",
            "7",
            "12",
            "3145728",
            "cargo",
            "build",
            "$(touch /tmp/x)"
        ]
    );
    assert_eq!(sh.get_current_dir(), Some(Path::new("/")));
    let envs: Vec<_> = sh.get_envs().collect();
    assert_eq!(envs.len(), 1);
    // No limits: the command is unchanged.
    let plain = crate::guest_build::with_rlimits(
        std::process::Command::new("cargo"),
        &crate::BuildOptions::default(),
    );
    assert_eq!(plain.get_program(), "cargo");
}

/// Host paths do not reach the module (`--remap-path-prefix`), and failed-build logs hide
/// the work and cache directories even outside `$HOME`. Also: an unparsable `Cargo.toml`
/// above the work directory is never read (the `arc-guest` workspace stub).
#[test]
fn build_function_hides_host_paths_and_ignores_ancestor_manifests() {
    let dir = private_tempdir();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("Cargo.toml"), "this is not toml [[[\n").unwrap();
    let cache = root.join("cache");
    let config = private_config(&cache);
    // A source whose dependencies embed panic locations (serde_json's `IndexMut`).
    let source = "pub fn run() -> Result<(), String> {\n    let mut v = serde_json::json!(1);\n    \
                  v[\"a\"] = serde_json::json!(2);\n    arc_guest::narrate(&v.to_string()).map_err(|e| e.to_string())\n}\n";
    let wasm = build_function_with(
        source,
        &SourceGate::default(),
        &cache,
        &config,
        &CargoBuilder,
    )
    .unwrap();
    let bytes = std::fs::read(wasm).unwrap();
    let work = config.work_dir.canonicalize().unwrap();
    assert!(
        !contains(&bytes, work.to_string_lossy().as_bytes()),
        "work dir in module"
    );
    assert!(
        contains(&bytes, b"/build/cargo-home-v2/registry/src/"),
        "control: no remapped path"
    );

    let broken = "pub fn run() -> Result<(), String> {\n    let x: u32 = \"no\";\n    Ok(())\n}\n";
    match build_function_with(
        broken,
        &SourceGate::default(),
        &cache,
        &config,
        &CargoBuilder,
    ) {
        Err(HostError::GuestBuild(log)) => {
            assert!(log.contains("error[E0308]"), "{log}");
            assert!(!log.contains(&*root.to_string_lossy()), "{log}");
            // `arc-guest` is compiled from the build dir inside the work dir.
            assert!(
                log.contains("Compiling arc-guest v0.1.0 (<work>/src-"),
                "{log}"
            );
        }
        other => panic!("expected GuestBuild, got {other:?}"),
    }
}

/// A work or target directory owned by another user (here root's `/`) is refused before
/// cargo runs.
#[test]
fn build_function_refuses_foreign_owned_dirs() {
    if rustix::process::geteuid().is_root() {
        return; // root owns `/`; the check cannot be shown this way
    }
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let builder = Counting::default();
    for which in ["work", "target"] {
        let mut config = private_config(&cache);
        if which == "work" {
            config.work_dir = PathBuf::from("/");
        } else {
            config.target_dir = PathBuf::from("/");
        }
        match build_function_with(
            echo_source(),
            &SourceGate::default(),
            &cache,
            &config,
            &builder,
        ) {
            Err(HostError::UnsafeWorkDir { path, problem }) => {
                assert_eq!(path, Path::new("/"), "{which}");
                assert_eq!(problem, "not owned by this user", "{which}");
            }
            other => panic!("{which}: expected UnsafeWorkDir, got {other:?}"),
        }
    }
    assert_eq!(builder.0.get(), 0);
}

/// Function-build logs hide the work and the cache directory as `<work>` and `<cache>`
/// (the cache directory need not contain the work directory).
#[test]
fn function_build_logs_redact_work_and_cache_dirs() {
    let work = Path::new("/srv/arc/work");
    let cache = Path::new("/data/arc-cache");
    let dirs = crate::function_build::function_redactions(work, cache, Path::new("/opt/tc"));
    let log = b"Compiling arc-guest v0.1.0 (/srv/arc/work/src-ab12/guests/arc-guest)\n\
                wrote /data/arc-cache/f00.wasm\n";
    let text = crate::guest_build::redacted_tail(log, dirs, 4096);
    assert_eq!(
        text,
        "Compiling arc-guest v0.1.0 (<work>/src-ab12/guests/arc-guest)\nwrote <cache>/f00.wasm\n"
    );
}

/// Writes fixed bytes as cargo's `.wasm` (no cargo run).
struct FakeWasm(&'static [u8]);

impl Builder for FakeWasm {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        let wasm = job.target_dir.join("fake.wasm");
        std::fs::write(&wasm, self.0).unwrap();
        Ok(wasm)
    }
}

/// Sets the process umask until dropped, then restores the previous one. nextest runs each
/// test in its own process; under plain `cargo test` threads the umask is process-wide.
struct Umask(rustix::fs::Mode);

impl Umask {
    fn set(bits: rustix::fs::RawMode) -> Self {
        Self(rustix::process::umask(rustix::fs::Mode::from_raw_mode(
            bits,
        )))
    }
}

impl Drop for Umask {
    fn drop(&mut self) {
        rustix::process::umask(self.0);
    }
}

pub(super) fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

/// H1 (D45 e): `cache_dir` is checked like the work directory before anything is written to
/// it, and a missing one is created `0700` whatever the umask.
#[test]
fn cache_dir_owner_mode_checked() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = private_tempdir();
    let gate = SourceGate::default();
    let builder = Counting::default();
    let work = dir.path().join("work-owner");
    let refused = |cache: &Path, needle: &str| {
        let config = config(&work);
        match build_function_with(echo_source(), &gate, cache, &config, &builder) {
            Err(HostError::UnsafeWorkDir { path, problem }) => {
                assert_eq!(path, cache);
                assert!(problem.contains(needle), "{problem}");
            }
            other => panic!("{}: expected UnsafeWorkDir, got {other:?}", cache.display()),
        }
    };
    for mode in [0o777, 0o775, 0o770, 0o702] {
        let open = dir.path().join(format!("open-{mode:o}"));
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(mode)).unwrap();
        refused(&open, "writable");
        assert_eq!(std::fs::read_dir(&open).unwrap().count(), 0, "{mode:o}");
    }
    let target = dir.path().join("real");
    std::fs::create_dir(&target).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    refused(&link, "symlink");
    // A trailing separator must not resolve the symlink (review round 1, M1).
    let mut slash = link.clone().into_os_string();
    slash.push("/");
    let slash = PathBuf::from(slash);
    let slash_config = config(&work);
    match build_function_with(echo_source(), &gate, &slash, &slash_config, &builder) {
        Err(HostError::UnsafeWorkDir { problem, .. }) => assert!(problem.contains("symlink")),
        other => panic!("link/: expected UnsafeWorkDir, got {other:?}"),
    }
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    refused(&file, "not a directory");
    if rustix::process::geteuid().as_raw() != 0 {
        refused(Path::new("/usr"), "not owned");
    }
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    assert_eq!(builder.0.get(), 0, "a refused cache_dir reached the build");

    let umask = Umask::set(0);
    let cache = dir.path().join("fresh/cache");
    build_component_with(
        echo_source(),
        &gate,
        &cache,
        &config(&cache),
        &FakeWasm(b"component"),
    )
    .unwrap();
    assert_eq!(mode_of(&cache), 0o700);
    // Missing ancestors are created 0700 too (security LOW-3).
    assert_eq!(mode_of(cache.parent().unwrap()), 0o700);
    drop(umask);
}

/// H2 (D45 e): the component is written `0600` whatever the umask, and the build returns the
/// SHA-256 of exactly the bytes it wrote, and those bytes; replacing the file afterwards
/// changes neither.
#[test]
fn returned_digest_is_of_written_bytes() {
    let _umask = Umask::set(0o002);
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let built = build_component_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config(&cache),
        &FakeWasm(b"BUILT-BYTES"),
    )
    .unwrap();
    let digest = hex::encode(Sha256::digest(echo_source()));
    assert_eq!(built.path, cache.join(format!("{digest}.wasm")));
    assert_eq!(built.bytes, b"BUILT-BYTES");
    assert_eq!(
        built.digest,
        crate::ComponentDigest(Sha256::digest(b"BUILT-BYTES").into())
    );
    // M5/02b A2: building writes nothing; publishing writes exactly those bytes (D60 d).
    assert!(!built.path.exists());
    crate::function_build::publish_component(&cache, echo_source(), &built.bytes).unwrap();
    assert_eq!(std::fs::read(&built.path).unwrap(), b"BUILT-BYTES");
    assert_eq!(mode_of(&built.path), 0o600);

    std::fs::write(&built.path, b"REPLACED").unwrap();
    assert_eq!(built.bytes, b"BUILT-BYTES");
    assert_eq!(
        built.digest.to_string(),
        hex::encode(Sha256::digest(b"BUILT-BYTES"))
    );
}

/// quality/07 item 1: the on-disk name of a source's component (D35), a known answer computed
/// outside the code under test: `printf 'pub fn run() {}' | shasum -a 256`, and the same with
/// `'pub fn run() {}\n'` (the source's bytes exactly, whitespace included).
#[test]
fn component_file_name_known_answer() {
    assert_eq!(
        component_file_name("pub fn run() {}"),
        "f20dc6b094dbfa11312e0c95b1a94853cc62ed4e480b79df16f173ee125fd6a0.wasm"
    );
    assert_eq!(
        component_file_name("pub fn run() {}\n"),
        "e768a5a9fc60f28420c16e273f146bab45c8dbd1abe6523b878250e20e71e5fc.wasm"
    );
}

/// quality/07 item 1: the recogniser accepts exactly 64 lower-case hex digits and `.wasm`.
#[test]
fn component_file_name_recogniser_is_exact() {
    let known = "f20dc6b094dbfa11312e0c95b1a94853cc62ed4e480b79df16f173ee125fd6a0.wasm";
    assert!(is_component_file_name(known));
    assert!(is_component_file_name(&component_file_name("anything")));
    assert!(is_component_file_name(&format!(
        "{}.wasm",
        "0123456789abcdef".repeat(4)
    )));
    for bad in [
        known.to_ascii_uppercase(),
        known.replacen('f', "F", 1),
        format!("{}.wasm", "a".repeat(63)),
        format!("{}.wasm", "a".repeat(65)),
        "a".repeat(64),
        format!("{}.wasn", "a".repeat(64)),
        format!("{}.wasm.tmp", "a".repeat(64)),
        format!("{}.WASM", "a".repeat(64)),
        format!("{}g.wasm", "a".repeat(63)),
        format!("{}-.wasm", "a".repeat(63)),
        format!(".{}.wasm", "a".repeat(64)),
        ".wasm".to_owned(),
    ] {
        assert!(!is_component_file_name(&bad), "{bad}");
    }
}

/// quality/07 item 1: the component is named by its source's hash, a different value from its
/// [`crate::ComponentDigest`], the hash of the compiled bytes.
#[test]
fn component_name_is_source_hash_not_byte_digest() {
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let built = build_component_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config(&cache),
        &FakeWasm(b"BUILT-BYTES"),
    )
    .unwrap();
    let name = built.path.file_name().unwrap().to_str().unwrap();
    assert_eq!(name, component_file_name(echo_source()));
    assert_ne!(name, format!("{}.wasm", built.digest));
    assert_eq!(built.path, cache.join(name));
}

/// H2: the component file is `0600` even under a umask that allows group and world access.
#[test]
fn component_mode_is_private_under_umask_zero() {
    let _umask = Umask::set(0);
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let built = build_component_with(
        echo_source(),
        &SourceGate::default(),
        &cache,
        &config(&cache),
        &FakeWasm(b"x"),
    )
    .unwrap();
    crate::function_build::publish_component(&cache, echo_source(), &built.bytes).unwrap();
    assert_eq!(mode_of(&built.path), 0o600);
}

/// Returns cargo's output as a symlink to a real file, or as a FIFO (names unique to these
/// tests: the shared target directory may hold other fakes).
enum OddWasm {
    Link,
    Fifo,
}

impl Builder for OddWasm {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        let out = job.target_dir.join(match self {
            Self::Link => "odd-wasm-link.wasm",
            Self::Fifo => "odd-wasm-fifo.wasm",
        });
        let _ = std::fs::remove_file(&out);
        match self {
            Self::Link => {
                let real = job.target_dir.join("odd-wasm-real.wasm");
                std::fs::write(&real, b"BYTES").unwrap();
                std::os::unix::fs::symlink(&real, &out).unwrap();
            }
            Self::Fifo => {
                let made = std::process::Command::new("mkfifo")
                    .arg(&out)
                    .status()
                    .unwrap();
                assert!(made.success());
            }
        }
        Ok(out)
    }
}

/// D45 f (security LOW-2): cargo's output is opened without following a symlink and must be a
/// regular file; nothing is written to the cache.
#[test]
fn read_wasm_refuses_symlinked_or_fifo_output() {
    for builder in [OddWasm::Link, OddWasm::Fifo] {
        let dir = private_tempdir();
        let cache = dir.path().join("cache");
        let r = build_component_with(
            echo_source(),
            &SourceGate::default(),
            &cache,
            &config(&cache),
            &builder,
        );
        match (&builder, r) {
            (OddWasm::Link, Err(HostError::Io { .. }))
            | (OddWasm::Fifo, Err(HostError::MissingArtifact(_))) => {}
            (_, other) => panic!("expected a refusal, got {other:?}"),
        }
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
    }
}

/// Fails without running cargo: `prepare_cargo_home` has already run when it is called.
struct NoCargo;

impl Builder for NoCargo {
    fn build(&self, _: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        Err(HostError::MissingArtifact(PathBuf::new()))
    }
}

/// A config whose work and target directories are under `dir` (created `0700` whatever the
/// umask), and its host `CARGO_HOME` path.
fn home_config(dir: &Path) -> (FunctionBuildConfig, PathBuf) {
    let mut config = private_config(&dir.join("cache"));
    config.work_dir = dir.join("work");
    config.target_dir = dir.join("target");
    super::private_dir_all(&config.work_dir);
    let home = config.work_dir.join(CARGO_HOME_DIR);
    (config, home)
}

/// Runs a build that stops at the builder; returns its error.
fn build_until_cargo(dir: &Path, config: &FunctionBuildConfig) -> HostError {
    let gate = SourceGate::default();
    build_function_with(echo_source(), &gate, &dir.join("cache"), config, &NoCargo).unwrap_err()
}

fn reached_cargo(e: &HostError) -> bool {
    matches!(e, HostError::MissingArtifact(_))
}

/// The `problem` of a `ForeignCargoHome`, after checking it names `home`.
fn foreign_problem(e: HostError, home: &Path) -> &'static str {
    match e {
        HostError::ForeignCargoHome { path, problem } => {
            assert_eq!(path, home.canonicalize().unwrap());
            problem
        }
        other => panic!("expected ForeignCargoHome, got {other:?}"),
    }
}

/// J1: a host `CARGO_HOME` without the marker is never deleted or modified; the build fails
/// with a typed error naming it and saying what to do.
#[test]
fn unmarked_cargo_home_survives_and_is_refused() {
    let dir = private_tempdir();
    let (config, home) = home_config(dir.path());
    super::private_dir_all(&home);
    std::fs::write(home.join("credentials.toml"), "mine").unwrap();
    let err = build_until_cargo(dir.path(), &config);
    let text = err.to_string();
    assert!(foreign_problem(err, &home).contains(CARGO_HOME_MARKER));
    assert!(text.contains("remove it"), "{text}");
    assert_eq!(
        files_below(&home),
        BTreeSet::from(["credentials.toml".to_owned()])
    );
    assert_eq!(
        std::fs::read(home.join("credentials.toml")).unwrap(),
        b"mine"
    );
}

/// J3: the host `CARGO_HOME` is `cargo-home-v2`, so a work directory holding an old
/// marker-less `cargo-home` (an arc-host from before the marker) builds without a manual step,
/// and the old directory is left exactly as it was.
#[test]
fn old_unmarked_cargo_home_is_left_alone() {
    assert_eq!(CARGO_HOME_DIR, "cargo-home-v2");
    let dir = private_tempdir();
    let (config, home) = home_config(dir.path());
    let old = config.work_dir.join("cargo-home");
    super::private_dir_all(&old.join("registry/cache"));
    std::fs::write(old.join("registry/cache/x.crate"), "old").unwrap();
    assert!(reached_cargo(&build_until_cargo(dir.path(), &config)));
    assert!(home.join(CARGO_HOME_MARKER).is_file());
    assert_eq!(
        files_below(&old),
        BTreeSet::from(["registry/cache/x.crate".to_owned()])
    );
    assert_eq!(
        std::fs::read(old.join("registry/cache/x.crate")).unwrap(),
        b"old"
    );
}

/// J1: a host-created home carries the marker and is recreated from scratch on every build
/// (D35 (2)), subtrees included.
#[test]
fn marked_cargo_home_is_recreated() {
    let dir = private_tempdir();
    let (config, home) = home_config(dir.path());
    let marker = home.join(CARGO_HOME_MARKER);
    assert!(reached_cargo(&build_until_cargo(dir.path(), &config)));
    assert!(marker.symlink_metadata().unwrap().is_file());
    std::fs::write(home.join("stale"), "x").unwrap();
    super::private_dir_all(&home.join("deep/er"));
    std::fs::write(home.join("deep/er/stale"), "x").unwrap();
    assert!(reached_cargo(&build_until_cargo(dir.path(), &config)));
    assert!(!home.join("stale").exists());
    assert!(!home.join("deep").exists());
    assert!(marker.symlink_metadata().unwrap().is_file());
}

/// Triage 1 (rust review major): removing a marked home deletes the marker last, so a removal
/// that stops part-way (here: an entry it cannot delete; in production a crash) leaves a
/// marked home that the next build removes. The undeletable entry is chosen so that `readdir`
/// returns it after the marker (a removal deleting entries in `readdir` order would have
/// deleted the marker before failing).
#[test]
fn interrupted_cargo_home_removal_keeps_the_marker() {
    use std::os::unix::fs::PermissionsExt as _;
    if rustix::process::geteuid().as_raw() == 0 {
        return; // root deletes the entry anyway
    }
    let dir = private_tempdir();
    let (config, home) = home_config(dir.path());
    assert!(reached_cargo(&build_until_cargo(dir.path(), &config)));
    let candidates: Vec<String> = (0..256).map(|n| format!("blocker-{n}")).collect();
    for name in &candidates {
        super::private_dir_all(&home.join(name));
        std::fs::write(home.join(name).join("f"), "x").unwrap();
    }
    let order: Vec<String> = std::fs::read_dir(&home)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let marker_at = order.iter().position(|n| n == CARGO_HOME_MARKER).unwrap();
    let blocker = order[marker_at..]
        .iter()
        .find(|n| candidates.contains(n))
        .expect("no candidate after the marker in readdir order")
        .clone();
    for name in candidates.iter().filter(|n| **n != blocker) {
        std::fs::remove_dir_all(home.join(name)).unwrap();
    }
    let locked = home.join(&blocker);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    let err = build_until_cargo(dir.path(), &config);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(err, HostError::Io { .. }), "{err:?}");
    assert!(
        home.join(CARGO_HOME_MARKER).is_file(),
        "the marker went before the rest"
    );
    assert!(reached_cargo(&build_until_cargo(dir.path(), &config)));
    assert!(!locked.exists());
}

/// Triage 1: an empty unmarked home (what a crash between its `mkdir` and the marker leaves)
/// is reclaimed, not refused.
#[test]
fn empty_unmarked_cargo_home_is_reclaimed() {
    let dir = private_tempdir();
    let (config, home) = home_config(dir.path());
    super::private_dir_all(&home);
    assert!(reached_cargo(&build_until_cargo(dir.path(), &config)));
    assert!(home.join(CARGO_HOME_MARKER).is_file());
}

/// Triage 2 (Codex M2): a marked home that is group or world writable (another user could have
/// planted the marker) is refused untouched, like one not owned by this user.
#[test]
fn shared_cargo_home_is_refused_even_when_marked() {
    use std::os::unix::fs::PermissionsExt as _;
    for mode in [0o770, 0o702] {
        let dir = private_tempdir();
        let (config, home) = home_config(dir.path());
        super::private_dir_all(&home);
        std::fs::write(home.join(CARGO_HOME_MARKER), "").unwrap();
        std::fs::write(home.join("theirs"), "t").unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(mode)).unwrap();
        let problem = foreign_problem(build_until_cargo(dir.path(), &config), &home);
        assert_eq!(problem, "is group or world writable", "{mode:o}");
        assert_eq!(
            files_below(&home),
            BTreeSet::from([CARGO_HOME_MARKER.to_owned(), "theirs".to_owned()])
        );
    }
    let euid = rustix::process::geteuid().as_raw();
    assert_eq!(foreign_home_problem(euid, 0o40700, euid), None);
    assert_eq!(
        foreign_home_problem(euid + 1, 0o40700, euid),
        Some("is not owned by this user")
    );
}

/// J1: neither a marker that is a symlink nor a home that is a symlink (to a directory holding
/// a real marker) counts as host-created; nothing behind either is touched.
#[test]
fn planted_marker_symlinks_do_not_count() {
    let dir = private_tempdir();
    let (config, home) = home_config(dir.path());
    let elsewhere = dir.path().join("elsewhere");
    super::private_dir_all(&elsewhere);
    std::fs::write(elsewhere.join(CARGO_HOME_MARKER), "").unwrap();
    std::fs::write(elsewhere.join("keep"), "k").unwrap();
    let foreign = |e| matches!(e, HostError::ForeignCargoHome { .. });

    // The marker is a symlink to a real marker file.
    super::private_dir_all(&home);
    let marker = home.join(CARGO_HOME_MARKER);
    std::os::unix::fs::symlink(elsewhere.join(CARGO_HOME_MARKER), &marker).unwrap();
    std::fs::write(home.join("keep"), "k").unwrap();
    assert!(foreign(build_until_cargo(dir.path(), &config)));
    assert!(home.join("keep").exists());
    assert!(marker.symlink_metadata().unwrap().is_symlink());

    // The home itself is a symlink to a directory with a real marker.
    std::fs::remove_dir_all(&home).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &home).unwrap();
    assert!(foreign(build_until_cargo(dir.path(), &config)));
    assert!(home.symlink_metadata().unwrap().is_symlink());
    assert_eq!(
        files_below(&elsewhere),
        BTreeSet::from([CARGO_HOME_MARKER.to_owned(), "keep".to_owned()])
    );
}

/// reviewer-tests L6: the marker is written before any registry file, so a build failing in
/// the registry copy leaves a home the next build recreates.
#[test]
fn failed_registry_copy_leaves_a_recreatable_cargo_home() {
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let user = base.join("user-home");
    copy_registry(&user);
    let krate = &locked_crates().unwrap()[0];
    let file = (user.join("registry/cache").join(CRATES_IO_DIR))
        .join(format!("{}-{}.crate", krate.name, krate.version));
    let original = std::fs::read(&file).unwrap();
    std::fs::write(&file, b"tampered").unwrap();
    let (mut config, _) = home_config(&base);
    config.registry_source = user.clone();
    match build_until_cargo(&base, &config) {
        HostError::Registry { .. } => {}
        other => panic!("expected Registry, got {other:?}"),
    }
    std::fs::write(&file, original).unwrap();
    assert!(reached_cargo(&build_until_cargo(&base, &config)));
}

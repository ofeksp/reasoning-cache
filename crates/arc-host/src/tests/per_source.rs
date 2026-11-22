//! A target directory per source digest (D40, `FunctionBuildConfig::target_per_source`): each
//! build gets `<target_dir>/fn-<sha256>`, sees no other build's outputs, and leaves nothing
//! behind on success or failure; leftovers of an interrupted build go with the next build.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use super::{private_dir_all, private_tempdir};
use crate::function_build::{BuildJob, Builder, TARGET_LOCK, build_function_with};
use crate::{FunctionBuildConfig, HostError, SourceGate};

/// What a fake build does after recording its job.
#[derive(Clone, Copy)]
enum Outcome {
    /// Writes a tiny `.wasm` (and a build-script-like output) and returns it.
    Ok,
    /// Writes outputs, then fails like cargo.
    Fail,
    /// Writes a `.wasm` over `max_wasm_bytes`.
    TooBig,
}

/// A builder that records each job's target directory and what it held at the start.
struct Recording {
    outcome: Outcome,
    seen: RefCell<Vec<(PathBuf, BTreeSet<String>)>>,
}

impl Recording {
    fn new(outcome: Outcome) -> Self {
        Self {
            outcome,
            seen: RefCell::default(),
        }
    }
}

fn entries(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

impl Builder for Recording {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        let root = job.target_dir.parent().unwrap();
        self.seen
            .borrow_mut()
            .push((job.target_dir.to_owned(), entries(root)));
        let name = job.target_dir.file_name().unwrap().to_string_lossy();
        if name.starts_with("fn-") {
            use std::os::unix::fs::MetadataExt as _;
            assert!(
                entries(job.target_dir).is_empty(),
                "the per-source target is not fresh"
            );
            // The same owner/mode check as the shared target: a private, real directory.
            let meta = std::fs::symlink_metadata(job.target_dir).unwrap();
            assert!(meta.is_dir());
            assert_eq!(meta.mode() & 0o777, 0o700);
            assert_eq!(meta.uid(), rustix::process::geteuid().as_raw());
        }
        let out = job.target_dir.join("release/build/x/out");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("build-script-build"), "bin").unwrap();
        let wasm = job.target_dir.join("wasm32-wasip2/release/cache_fn.wasm");
        std::fs::create_dir_all(wasm.parent().unwrap()).unwrap();
        match self.outcome {
            Outcome::Ok => std::fs::write(&wasm, b"\0asm").unwrap(),
            Outcome::Fail => return Err(HostError::GuestBuild("planted failure".into())),
            Outcome::TooBig => std::fs::write(&wasm, vec![0u8; 2048]).unwrap(),
        }
        Ok(wasm)
    }
}

fn source(n: u32) -> String {
    format!(
        "pub fn run() -> Result<(), String> {{\n    arc_guest::narrate(\"{n}\").map_err(|e| e.to_string())\n}}\n"
    )
}

fn digest_dir(root: &Path, source: &str) -> PathBuf {
    root.join(format!("fn-{}", hex::encode(Sha256::digest(source))))
}

struct Setup {
    _dir: tempfile::TempDir,
    cache: PathBuf,
    root: PathBuf,
    config: FunctionBuildConfig,
}

fn setup() -> Setup {
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let cache = base.join("cache");
    let mut config = FunctionBuildConfig::new(&cache);
    config.registry_source = super::function::real_cargo_home();
    config.max_wasm_bytes = 1024;
    let root = base.join("cache/.build/target");
    assert_eq!(config.target_dir, root);
    Setup {
        _dir: dir,
        cache,
        root,
        config,
    }
}

fn build(s: &Setup, src: &str, builder: &dyn Builder) -> Result<PathBuf, HostError> {
    build_function_with(src, &SourceGate::default(), &s.cache, &s.config, builder)
}

/// Two sources get two different directories, named by their digests, each fresh and alone
/// under the root (only the lock beside it); both are gone afterwards.
#[test]
fn per_source_targets_are_separate_and_removed() {
    let s = setup();
    let b = Recording::new(Outcome::Ok);
    for n in [1, 2] {
        build(&s, &source(n), &b).unwrap();
    }
    let seen = b.seen.into_inner();
    assert_eq!(seen[0].0, digest_dir(&s.root, &source(1)));
    assert_eq!(seen[1].0, digest_dir(&s.root, &source(2)));
    for (dir, siblings) in &seen {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(*siblings, BTreeSet::from([TARGET_LOCK.to_owned(), name]));
    }
    assert_eq!(entries(&s.root), BTreeSet::from([TARGET_LOCK.to_owned()]));
}

/// The directory is removed after a failing build too: a builder error, an oversized `.wasm`
/// and an oversized target directory.
#[test]
fn per_source_target_is_removed_on_failure() {
    let mut s = setup();
    match build(&s, &source(1), &Recording::new(Outcome::Fail)) {
        Err(HostError::GuestBuild(m)) => assert_eq!(m, "planted failure"),
        other => panic!("expected GuestBuild, got {other:?}"),
    }
    assert_eq!(entries(&s.root), BTreeSet::from([TARGET_LOCK.to_owned()]));
    match build(&s, &source(1), &Recording::new(Outcome::TooBig)) {
        Err(HostError::BuildOutputTooLarge { what, .. }) => assert_eq!(what, "component"),
        other => panic!("expected BuildOutputTooLarge, got {other:?}"),
    }
    assert_eq!(entries(&s.root), BTreeSet::from([TARGET_LOCK.to_owned()]));
    s.config.max_target_bytes = 4;
    match build(&s, &source(1), &Recording::new(Outcome::Ok)) {
        Err(HostError::BuildOutputTooLarge { what, .. }) => assert_eq!(what, "target directory"),
        other => panic!("expected BuildOutputTooLarge, got {other:?}"),
    }
    assert_eq!(entries(&s.root), BTreeSet::from([TARGET_LOCK.to_owned()]));
}

/// Leftovers of an interrupted build (here: planted) are removed by the next build before its
/// builder runs; entries not named `fn-*` are left alone.
#[test]
fn leftover_per_source_targets_are_removed_by_the_next_build() {
    let s = setup();
    let leftover = digest_dir(&s.root, &source(9));
    private_dir_all(&leftover.join("release/deps"));
    std::fs::write(leftover.join("release/deps/libplanted.rlib"), "x").unwrap();
    std::fs::write(s.root.join("fn-stray-file"), "x").unwrap();
    // A `fn-*` symlink is unlinked, never followed.
    let outside = s.cache.parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep"), "x").unwrap();
    std::os::unix::fs::symlink(&outside, s.root.join("fn-link")).unwrap();
    private_dir_all(&s.root.join("other"));
    let b = Recording::new(Outcome::Ok);
    build(&s, &source(1), &b).unwrap();
    let seen = b.seen.into_inner();
    let name = format!("fn-{}", hex::encode(Sha256::digest(source(1))));
    assert_eq!(
        seen[0].1,
        BTreeSet::from([TARGET_LOCK.to_owned(), "other".to_owned(), name])
    );
    assert_eq!(
        entries(&s.root),
        BTreeSet::from([TARGET_LOCK.to_owned(), "other".to_owned()])
    );
    assert!(
        outside.join("keep").is_file(),
        "a fn-* symlink was followed"
    );
}

/// With the switch off, the shared target directory itself is the build's target and its
/// outputs stay.
#[test]
fn switch_off_uses_the_shared_target() {
    let mut s = setup();
    s.config.target_per_source = false;
    let b = Recording::new(Outcome::Ok);
    build(&s, &source(1), &b).unwrap();
    assert_eq!(b.seen.into_inner()[0].0, s.root);
    assert!(s.root.join("wasm32-wasip2/release/cache_fn.wasm").is_file());
}

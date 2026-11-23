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
    /// Writes outputs and an unreadable directory (the size check cannot walk it), then fails.
    FailUnreadable,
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
            Outcome::FailUnreadable => {
                use std::os::unix::fs::PermissionsExt as _;
                let locked = job.target_dir.join("locked");
                std::fs::create_dir_all(&locked).unwrap();
                std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
                return Err(HostError::GuestBuild("planted failure".into()));
            }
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
/// builder runs. C1/C2 (D55, M3-triage M10): only a real directory named exactly `fn-` plus 64
/// lowercase hex digits is a leftover; every other `fn-*` entry (a file, a symlink named like
/// a per-source directory, near-miss names) is left alone, and a symlink is never followed.
#[test]
fn leftover_per_source_targets_are_removed_by_the_next_build() {
    let s = setup();
    let leftover = digest_dir(&s.root, &source(9));
    private_dir_all(&leftover.join("release/deps"));
    std::fs::write(leftover.join("release/deps/libplanted.rlib"), "x").unwrap();
    std::fs::write(s.root.join("fn-stray-file"), "x").unwrap();
    let kept_dirs = [
        format!("fn-{}", "b".repeat(63)),
        format!("fn-{}x", "a".repeat(64)),
        format!("fn-{}", "A".repeat(64)),
        format!("fn-{}", "g".repeat(64)),
        "fn-stray".to_owned(),
    ];
    for name in &kept_dirs {
        private_dir_all(&s.root.join(name).join("inner"));
    }
    // Symlinks, one named like a per-source directory: neither followed nor removed.
    let outside = s.cache.parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("keep"), "x").unwrap();
    let link = format!("fn-{}", "c".repeat(64));
    std::os::unix::fs::symlink(&outside, s.root.join(&link)).unwrap();
    std::os::unix::fs::symlink(&outside, s.root.join("fn-link")).unwrap();
    // A file named like a per-source directory is not removed either.
    let file = format!("fn-{}", "d".repeat(64));
    std::fs::write(s.root.join(&file), "x").unwrap();
    private_dir_all(&s.root.join("other"));
    let b = Recording::new(Outcome::Ok);
    build(&s, &source(1), &b).unwrap();
    let seen = b.seen.into_inner();
    let name = format!("fn-{}", hex::encode(Sha256::digest(source(1))));
    let mut expected: BTreeSet<String> = kept_dirs.iter().cloned().collect();
    expected.extend([
        TARGET_LOCK.to_owned(),
        "other".to_owned(),
        "fn-stray-file".to_owned(),
        "fn-link".to_owned(),
        link,
        file,
    ]);
    let mut during = expected.clone();
    during.insert(name);
    assert_eq!(seen[0].1, during);
    assert_eq!(entries(&s.root), expected);
    for name in &kept_dirs {
        assert!(
            s.root.join(name).join("inner").is_dir(),
            "{name} was touched"
        );
    }
    assert_eq!(entries(&outside), BTreeSet::from(["keep".to_owned()]));
}

/// C3: if this source's own `fn-<digest>` name is taken by a file or a symlink, the build
/// fails with a typed error naming that path and saying to remove it; nothing is removed and
/// the builder never runs.
#[test]
fn occupied_own_per_source_name_is_refused_not_removed() {
    for kind in ["file", "symlink"] {
        let s = setup();
        let own = digest_dir(&s.root, &source(1));
        private_dir_all(&s.root);
        let outside = s.cache.parent().unwrap().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        if kind == "file" {
            std::fs::write(&own, "x").unwrap();
        } else {
            std::os::unix::fs::symlink(&outside, &own).unwrap();
        }
        let b = Recording::new(Outcome::Ok);
        let err = build(&s, &source(1), &b).unwrap_err();
        let text = err.to_string();
        match err {
            HostError::UnsafeWorkDir { path, problem } => {
                assert_eq!(path, own, "{kind}");
                assert!(problem.contains("remove it"), "{kind}: {problem}");
                assert!(text.contains(&own.display().to_string()), "{text}");
            }
            other => panic!("{kind}: expected UnsafeWorkDir, got {other:?}"),
        }
        assert!(b.seen.into_inner().is_empty(), "{kind}: the builder ran");
        assert!(
            std::fs::symlink_metadata(&own).is_ok(),
            "{kind} was removed"
        );
        assert!(outside.is_dir());
    }
}

/// B1 (D55, M3-triage M9): with the shared target, a build that fails after writing more than
/// `max_target_bytes` leaves the target emptied except its lock, and the caller gets the
/// builder's own error. A failing build under the cap leaves the target warm.
#[test]
fn shared_target_failed_build_over_the_cap_is_emptied() {
    let mut s = setup();
    s.config.target_per_source = false;
    s.config.max_target_bytes = 1 << 20;
    match build(&s, &source(1), &Recording::new(Outcome::Fail)) {
        Err(HostError::GuestBuild(m)) => assert_eq!(m, "planted failure"),
        other => panic!("expected GuestBuild, got {other:?}"),
    }
    let warm = entries(&s.root);
    assert!(warm.contains("release"), "under the cap: {warm:?}");
    // The planted outputs are 3 bytes.
    s.config.max_target_bytes = 2;
    match build(&s, &source(1), &Recording::new(Outcome::Fail)) {
        Err(HostError::GuestBuild(m)) => assert_eq!(m, "planted failure"),
        other => panic!("expected the builder's error, got {other:?}"),
    }
    assert_eq!(entries(&s.root), BTreeSet::from([TARGET_LOCK.to_owned()]));
    // An error inside the size check does not mask the builder's error either.
    if rustix::process::geteuid().as_raw() != 0 {
        use std::os::unix::fs::PermissionsExt as _;
        let r = build(&s, &source(1), &Recording::new(Outcome::FailUnreadable));
        std::fs::set_permissions(
            s.root.join("locked"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        match r {
            Err(HostError::GuestBuild(m)) => assert_eq!(m, "planted failure"),
            other => panic!("expected the builder's error, got {other:?}"),
        }
    }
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

/// Triage 7 (Codex M1, C1/C3): this source's per-source directory is created exclusively after
/// the leftover sweep. A pre-existing lowercase one (an interrupted build of this source) is a
/// leftover: swept, and the build gets a fresh directory. The uppercase spelling of the real
/// digest is not a per-source name, so the sweep keeps it; on a case-insensitive file system
/// (macOS by default) it is the same directory as the lowercase name, and the build refuses
/// with the typed error instead of handing cargo its contents (or removing them afterwards).
#[test]
fn own_per_source_name_is_created_exclusively() {
    let s = setup();
    let own = digest_dir(&s.root, &source(1));
    private_dir_all(&own.join("release"));
    std::fs::write(own.join("release/stale"), "x").unwrap();
    build(&s, &source(1), &Recording::new(Outcome::Ok)).unwrap();
    assert!(!own.exists());

    let upper = s.root.join(format!(
        "fn-{}",
        hex::encode_upper(Sha256::digest(source(1)))
    ));
    private_dir_all(&upper);
    std::fs::write(upper.join("sentinel"), "x").unwrap();
    let case_insensitive = own.exists();
    let b = Recording::new(Outcome::Ok);
    let r = build(&s, &source(1), &b);
    if case_insensitive {
        match r {
            Err(HostError::UnsafeWorkDir { path, problem }) => {
                assert_eq!(path, own);
                assert!(problem.contains("remove it"), "{problem}");
            }
            other => panic!("expected UnsafeWorkDir, got {other:?}"),
        }
        assert!(b.seen.into_inner().is_empty(), "the builder ran");
    } else {
        r.unwrap();
    }
    assert_eq!(std::fs::read(upper.join("sentinel")).unwrap(), b"x");
}

/// reviewer-tests L-R2-3: only an existing entry is the typed "already exists" error; any other
/// failure to create the per-source directory (here EACCES) stays an Io error naming it.
#[test]
fn per_source_create_failure_other_than_exists_is_io() {
    use std::os::unix::fs::PermissionsExt as _;
    if rustix::process::geteuid().as_raw() == 0 {
        return;
    }
    let s = setup();
    build(&s, &source(1), &Recording::new(Outcome::Ok)).unwrap();
    std::fs::set_permissions(&s.root, std::fs::Permissions::from_mode(0o500)).unwrap();
    let b = Recording::new(Outcome::Ok);
    let r = build(&s, &source(1), &b);
    std::fs::set_permissions(&s.root, std::fs::Permissions::from_mode(0o700)).unwrap();
    match r {
        Err(HostError::Io { path, source: e }) => {
            assert_eq!(path, digest_dir(&s.root, &source(1)));
            assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
        }
        other => panic!("expected Io, got {other:?}"),
    }
    assert_eq!(b.seen.into_inner(), []);
}

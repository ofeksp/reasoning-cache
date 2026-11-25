//! Build staging and cancellation (M5/02b, D60 d): `build_component` writes nothing into the
//! cache directory (A2), `publish_component` never replaces an entry (A1),
//! `existing_component` reads a published one without following a symlink (A3), and a
//! cancelled build stops waiting for the work and target locks (B3) and kills its cargo
//! process group (B2). **Security evidence**: `reviewer-security` checks these tests.
#![allow(
    clippy::assert_is_empty,
    clippy::case_sensitive_file_extension_comparisons
)]

use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use sha2::Digest as _;

use super::function::real_cargo_home;
use super::toolchain::{fake_sysroot, script};
use super::{private_dir_all, private_tempdir};
use crate::function_build::{
    BuildCancel, BuildJob, Builder, Published, build_component_with, component_file_name,
    existing_component, publish_component,
};
use crate::guest_build::PINNED_TOOLCHAIN;
use crate::{FunctionBuildConfig, HostError, SourceGate, Toolchain, build_component};

const SOURCE: &str = "pub fn run() -> Result<(), String> {\n    arc_guest::narrate(\"staged\").map_err(|e| e.to_string())\n}\n";

/// Writes `COMPONENT` as cargo's output.
struct Fake;

impl Builder for Fake {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        let wasm = job.target_dir.join("fake.wasm");
        std::fs::write(&wasm, b"COMPONENT").unwrap();
        Ok(wasm)
    }
}

/// A private base directory (canonical) and its cache directory (created).
fn base() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let cache = base.join("cache");
    private_dir_all(&cache);
    (dir, base, cache)
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn conflict_at(e: HostError, path: &Path) -> &'static str {
    match e {
        HostError::ComponentConflict { path: p, problem } => {
            assert_eq!(p, path);
            problem
        }
        other => panic!("expected ComponentConflict, got {other:?}"),
    }
}

fn mkfifo(path: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}

// ---- A2: building writes nothing into the cache directory -----------------------------------

/// A2: the host build returns the bytes, their digest and the future path, and leaves the
/// cache directory exactly as it was (no component, no temp file).
#[test]
fn a2_a_host_build_writes_nothing_into_the_cache_dir() {
    let (_dir, base, cache) = base();
    let mut config = FunctionBuildConfig::new(&base.join("cfg"));
    config.registry_source = real_cargo_home();
    let built =
        build_component_with(SOURCE, &SourceGate::default(), &cache, &config, &Fake).unwrap();
    assert_eq!(built.bytes, b"COMPONENT");
    assert_eq!(built.path, cache.join(component_file_name(SOURCE)));
    assert!(entries(&cache).is_empty(), "{:?}", entries(&cache));
}

/// A2: so does a container build (the fake engine replies `\0asm` + the source).
#[test]
fn a2_a_container_build_writes_nothing_into_the_cache_dir() {
    let (_dir, _, cache) = base();
    let config = FunctionBuildConfig::for_container(&cache);
    let engine = crate::container::testing::FakeEngine::working();
    let config = config
        .clone()
        .with_container(engine.check(&config).unwrap());
    let built = build_component(SOURCE, &SourceGate::default(), &cache, &config).unwrap();
    assert!(built.bytes.starts_with(b"\0asm"));
    assert!(entries(&cache).is_empty(), "{:?}", entries(&cache));
}

// ---- A1: publishing never replaces ----------------------------------------------------------

/// A1: the first publication creates the file (`0600`); the same bytes again are `Existing`
/// and leave the file untouched (same inode, same modification time).
#[test]
fn a1_identical_bytes_succeed_and_leave_the_file() {
    let (_dir, _, cache) = base();
    let path = cache.join(component_file_name(SOURCE));
    assert_eq!(
        publish_component(&cache, SOURCE, b"BYTES").unwrap(),
        Published::Created
    );
    assert_eq!(super::function::mode_of(&path), 0o600);
    let before = std::fs::metadata(&path).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(
        publish_component(&cache, SOURCE, b"BYTES").unwrap(),
        Published::Existing
    );
    let after = std::fs::metadata(&path).unwrap();
    assert_eq!(
        (after.ino(), after.mtime(), after.mtime_nsec()),
        (before.ino(), before.mtime(), before.mtime_nsec())
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"BYTES");
    assert_eq!(entries(&cache), [component_file_name(SOURCE)], "temp left");
}

/// A1: different bytes (shorter, longer, same length) fail with the conflict and leave the
/// first file byte-identical; no temp file stays.
#[test]
fn a1_different_bytes_fail_and_leave_the_first_file() {
    let (_dir, _, cache) = base();
    let path = cache.join(component_file_name(SOURCE));
    publish_component(&cache, SOURCE, b"FIRST").unwrap();
    for other in [&b"FIRSt"[..], b"FIRS", b"FIRST!", b""] {
        let e = publish_component(&cache, SOURCE, other).unwrap_err();
        assert_eq!(conflict_at(e, &path), "holds a different component");
        assert_eq!(std::fs::read(&path).unwrap(), b"FIRST");
    }
    assert_eq!(entries(&cache), [component_file_name(SOURCE)], "temp left");
}

/// A1: a symlink (to a file with the same bytes, or dangling), a directory or a FIFO under the
/// name is refused and left exactly as it was; the symlink's target is not written.
#[test]
fn a1_a_symlink_directory_or_fifo_is_refused_and_left_alone() {
    for kind in ["symlink", "dangling", "directory", "fifo"] {
        let (_dir, base, cache) = base();
        let path = cache.join(component_file_name(SOURCE));
        let target = base.join("target");
        match kind {
            "symlink" => {
                std::fs::write(&target, b"BYTES").unwrap();
                std::os::unix::fs::symlink(&target, &path).unwrap();
            }
            "dangling" => std::os::unix::fs::symlink(&target, &path).unwrap(),
            "directory" => private_dir_all(&path),
            _ => mkfifo(&path),
        }
        let e = publish_component(&cache, SOURCE, b"BYTES").unwrap_err();
        assert!(
            conflict_at(e, &path).contains("not a regular file"),
            "{kind}"
        );
        let meta = std::fs::symlink_metadata(&path).unwrap();
        let still = match kind {
            "symlink" | "dangling" => meta.file_type().is_symlink(),
            "directory" => meta.is_dir(),
            _ => meta.file_type().is_fifo(),
        };
        assert!(still, "{kind}: the entry was changed");
        if kind == "symlink" {
            assert_eq!(std::fs::read(&target).unwrap(), b"BYTES");
        } else {
            assert!(!target.exists() || kind == "directory", "{kind}");
        }
        assert_eq!(
            entries(&cache),
            [component_file_name(SOURCE)],
            "{kind}: temp left"
        );
    }
}

// ---- A3: reading a published component ------------------------------------------------------

/// A3: `existing_component` returns nothing when the name is free, the bytes and their digest
/// for a regular file, and the conflict for a symlink, a directory, a FIFO or a file over the
/// cap (which is never read past it).
#[test]
fn a3_existing_component_reads_only_a_regular_file_under_the_cap() {
    let (_dir, base, cache) = base();
    let path = cache.join(component_file_name(SOURCE));
    assert!(existing_component(&cache, SOURCE, 16).unwrap().is_none());
    publish_component(&cache, SOURCE, b"BYTES").unwrap();
    let found = existing_component(&cache, SOURCE, 5).unwrap().unwrap();
    assert_eq!(
        (found.bytes.as_slice(), &found.path),
        (&b"BYTES"[..], &path)
    );
    assert_eq!(
        found.digest.0,
        <[u8; 32]>::from(sha2::Sha256::digest(b"BYTES"))
    );
    let e = existing_component(&cache, SOURCE, 4).unwrap_err();
    assert!(conflict_at(e, &path).contains("size cap"));
    std::fs::remove_file(&path).unwrap();
    let target = base.join("target");
    std::fs::write(&target, b"BYTES").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let e = existing_component(&cache, SOURCE, 16).unwrap_err();
    assert!(conflict_at(e, &path).contains("not a regular file"));
    std::fs::remove_file(&path).unwrap();
    mkfifo(&path);
    let e = existing_component(&cache, SOURCE, 16).unwrap_err();
    assert!(conflict_at(e, &path).contains("not a regular file"));
}

// ---- B2, B3: cancellation -------------------------------------------------------------------

/// Runs `f` on another thread; its result, or a panic if it takes longer than `limit`.
fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(limit).expect("did not return in time")
}

/// A config over a fake sysroot whose `cargo` runs `body` when it builds, private work and
/// target directories, the real registry.
fn fake_cargo_config(base: &Path, body: &str) -> FunctionBuildConfig {
    let s = fake_sysroot(&base.join("sys"), PINNED_TOOLCHAIN, PINNED_TOOLCHAIN, true);
    script(
        &s.join("bin/cargo"),
        &format!(
            "if [ \"$1\" = -V ]; then echo 'cargo {PINNED_TOOLCHAIN} (0000000 2026-01-01)'; exit 0; fi\n{body}"
        ),
    );
    let cc = base.join("cc-bin");
    script(&cc.join("cc"), "exit 1\n");
    let toolchain = Toolchain::from_parts(&s, &cc).unwrap();
    let mut config = FunctionBuildConfig::with_toolchain(&base.join("cfg"), toolchain);
    config.registry_source = real_cargo_home();
    config
}

/// Takes the lock file `path` (created) and holds it until the returned file is dropped.
fn hold(path: &Path) -> std::fs::File {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .unwrap();
    file.lock().unwrap();
    file
}

/// B3 (triage C6): a build waiting for a held work or target lock keeps waiting while it is
/// not cancelled, and returns `BuildCancelled` within a second once it is; the lock holder is
/// undisturbed. The marker shows cargo never ran.
#[test]
fn b3_a_lock_wait_ends_when_the_build_is_cancelled() {
    for which in ["work", "target"] {
        let (_dir, base, cache) = base();
        let marker = base.join("cargo-ran");
        let config = fake_cargo_config(&base, &format!(": > '{}'\nexit 1\n", marker.display()));
        let lock = match which {
            "work" => config.work_dir.join(".lock"),
            _ => config.target_dir.join(crate::function_build::TARGET_LOCK),
        };
        private_dir_all(lock.parent().unwrap());
        let _held = hold(&lock);
        let cancel = BuildCancel::default();
        let config = config.with_cancel(cancel.clone());
        let (tx, rx) = mpsc::channel();
        let c = cache.clone();
        std::thread::spawn(move || {
            let _ = tx.send(build_component(SOURCE, &SourceGate::default(), &c, &config));
        });
        assert!(
            rx.recv_timeout(Duration::from_millis(400)).is_err(),
            "{which}: returned while the lock was held"
        );
        let start = Instant::now();
        cancel.cancel();
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("still waiting");
        assert!(start.elapsed() < Duration::from_secs(1), "{which}");
        assert!(
            matches!(result, Err(HostError::BuildCancelled)),
            "{which}: {result:?}"
        );
        assert!(!marker.exists(), "{which}: cargo ran");
        assert!(entries(&cache).is_empty(), "{which}");
    }
}

/// B2: a cancelled build kills cargo's whole process group: the fake cargo starts a `sleep`
/// in its group and waits; after the cancel the build returns `BuildCancelled` within 10 s
/// and both processes are gone.
#[test]
fn b2_a_cancelled_host_build_kills_its_process_group() {
    let (_dir, base, cache) = base();
    let pids = base.join("pids");
    let config = fake_cargo_config(
        &base,
        &format!(
            "/bin/sleep 300 &\necho \"$$ $!\" > '{0}.tmp'\n/bin/mv '{0}.tmp' '{0}'\nwait\n",
            pids.display()
        ),
    );
    let cancel = BuildCancel::default();
    let config = config.with_cancel(cancel.clone());
    let (tx, rx) = mpsc::channel();
    let c = cache.clone();
    std::thread::spawn(move || {
        let _ = tx.send(build_component(SOURCE, &SourceGate::default(), &c, &config));
    });
    let start = Instant::now();
    while !pids.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "cargo did not start"
        );
        if let Ok(early) = rx.try_recv() {
            panic!("the build ended before cargo started: {early:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let listed = std::fs::read_to_string(&pids).unwrap();
    let alive = |pid: &str| {
        let pid = rustix::process::Pid::from_raw(pid.parse().unwrap()).unwrap();
        rustix::process::test_kill_process(pid).is_ok()
    };
    let started: Vec<&str> = listed.split_whitespace().collect();
    assert!(started.iter().all(|p| alive(p)), "{listed}");
    let start = Instant::now();
    cancel.cancel();
    let result = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("not stopped");
    assert!(
        matches!(result, Err(HostError::BuildCancelled)),
        "{result:?}"
    );
    assert!(start.elapsed() < Duration::from_secs(10));
    // The `sleep` was reparented when the group died: poll briefly for its reaping.
    let gone = Instant::now();
    while started.iter().any(|p| alive(p)) && gone.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(started.iter().all(|p| !alive(p)), "survived: {listed}");
    assert!(entries(&cache).is_empty());
}

/// B2: a build whose flag is already cancelled starts nothing (no lock, no cargo).
#[test]
fn b2_a_build_cancelled_before_it_starts_runs_nothing() {
    let (_dir, base, cache) = base();
    let marker = base.join("cargo-ran");
    let config = fake_cargo_config(&base, &format!(": > '{}'\nexit 1\n", marker.display()));
    let cancel = BuildCancel::default();
    cancel.cancel();
    let config = config.with_cancel(cancel);
    let result = within(Duration::from_secs(30), move || {
        build_component(SOURCE, &SourceGate::default(), &cache, &config)
    });
    assert!(
        matches!(result, Err(HostError::BuildCancelled)),
        "{result:?}"
    );
    assert!(!marker.exists());
    assert!(
        !base.join("cfg/.build").exists(),
        "the work directory was made"
    );
}

// ---- round 1 (M5/02b) -----------------------------------------------------------------------

/// Codex M8: a Unix socket under the component name is the A1 conflict (`ENXIO` or
/// `EOPNOTSUPP` on open), never a plain I/O error, and is left alone; so for
/// `existing_component`.
#[test]
fn a1_a_unix_socket_under_the_name_is_the_conflict() {
    // A short cache path: a socket path must fit `sun_path` (104 bytes on macOS).
    let dir = tempfile::Builder::new()
        .prefix("s")
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in("/tmp")
        .unwrap();
    let cache = dir.path().canonicalize().unwrap();
    let path = cache.join(component_file_name(SOURCE));
    let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let e = publish_component(&cache, SOURCE, b"BYTES").unwrap_err();
    assert!(conflict_at(e, &path).contains("not a regular file"));
    let e = existing_component(&cache, SOURCE, 16).unwrap_err();
    assert!(conflict_at(e, &path).contains("not a regular file"));
    assert!(
        std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_socket()
    );
    assert_eq!(entries(&cache), [component_file_name(SOURCE)], "temp left");
}

/// Codex M3: a FIFO at the work or target lock path is refused at once (opened without
/// blocking, then not a regular file), never waited on; the FIFO is left alone.
#[test]
fn b3_a_fifo_at_a_lock_path_is_refused_without_blocking() {
    for which in ["work", "target"] {
        let (_dir, base, cache) = base();
        let config = fake_cargo_config(&base, "exit 1\n");
        let lock = match which {
            "work" => config.work_dir.join(".lock"),
            _ => config.target_dir.join(crate::function_build::TARGET_LOCK),
        };
        private_dir_all(lock.parent().unwrap());
        mkfifo(&lock);
        let result = within(Duration::from_secs(10), move || {
            build_component(SOURCE, &SourceGate::default(), &cache, &config)
        });
        match result {
            Err(HostError::UnsafeWorkDir { path, problem }) => {
                assert_eq!(path, lock, "{which}");
                assert!(problem.contains("not a regular file"), "{which}: {problem}");
            }
            other => panic!("{which}: expected UnsafeWorkDir, got {other:?}"),
        }
        assert!(
            std::fs::symlink_metadata(&lock)
                .unwrap()
                .file_type()
                .is_fifo()
        );
    }
}

/// Codex M5: a child flag is cancelled with its parent (also when created after the parent's
/// cancel), never the other way; cancelling one child leaves its siblings.
#[test]
fn b2_a_child_cancel_follows_its_parent() {
    let parent = BuildCancel::default();
    let (a, b) = (parent.child(), parent.child());
    a.cancel();
    assert!(a.is_cancelled() && !b.is_cancelled() && !parent.is_cancelled());
    let grandchild = b.child();
    parent.cancel();
    assert!(b.is_cancelled() && grandchild.is_cancelled());
    assert!(
        parent.child().is_cancelled(),
        "a child of a cancelled flag starts cancelled"
    );
    // The config's own flag is never handed out: one build's flag is a child of it.
    let config = FunctionBuildConfig::new(Path::new("/c")).with_cancel(BuildCancel::default());
    let (one, flag) = config.for_one_build();
    flag.cancel();
    assert!(one.is_cancelled() && !config.is_cancelled());
}

/// Codex M4: the macOS RSS measurement the host build's poll loop makes is bounded: the
/// program behind it is killed and the call fails after its timeout (the build is then killed,
/// fail closed), and a listing longer than a pipe buffer does not stall it.
#[test]
fn b2_the_timed_measurement_is_bounded_and_reads_long_output() {
    let start = Instant::now();
    let e = crate::rss::stdout_of("/bin/sleep", &["10"], Duration::from_millis(300)).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    let script = "i=0; while [ $i -lt 20000 ]; do echo 12345678; i=$((i+1)); done";
    let long = crate::rss::stdout_of("/bin/sh", &["-c", script], Duration::from_secs(20)).unwrap();
    assert_eq!(long.len(), 20_000 * 9);
    assert_eq!(
        crate::guest_build::RSS_MEASURE_TIMEOUT,
        Duration::from_secs(2)
    );
    // A measurement that only took too long is skipped, never a kill (a slow `ps` on a loaded
    // Mac must not end a healthy build); any other failure still ends it (fail closed).
    assert!(crate::guest_build::skip_measurement(
        &std::io::ErrorKind::TimedOut.into()
    ));
    assert!(!crate::guest_build::skip_measurement(
        &std::io::Error::other("ps failed")
    ));
}

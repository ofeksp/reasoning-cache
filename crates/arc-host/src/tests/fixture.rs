//! Shared fixture guests, safe across the processes of one nextest run (slice M4/00).
//!
//! nextest runs every test in its own process, so an in-process `OnceLock` cannot share a
//! build. Instead every access to a shared guest target directory (here `target/guests`) holds
//! an exclusive `flock` on `<target>/.arc-fixture/lock`:
//! - a fixture request ([`fixture_in`]) takes the lock, runs `build_guest` unless this run
//!   already did for that package (a per-package marker holding the run id and the `.wasm`
//!   path, written by an atomic rename after the build succeeded), and reads the `.wasm`
//!   **before** releasing the lock;
//! - a test that builds into the shared target itself holds the same lock for its build
//!   ([`lock_target`]): `tests::build` (it can only get the shared path together with the lock,
//!   `build::locked_shared_target`) and the `outputs_alloc` integration binary (it includes
//!   `tests/fixture_lock.rs` by `#[path]`, so the lock path has one definition).
//!
//! So no reader can open a `.wasm` that another process's cargo is writing. Staleness: the
//! marker is only trusted within one run (`NEXTEST_RUN_ID`, or this process when nextest is not
//! the runner). Every run calls `build_guest` once per package, and cargo decides what is
//! fresh, exactly as before; a change to `guests/**`, `wit/**` or the toolchain is picked up by
//! the next run. Within one run the sources are assumed not to change.

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::HostError;

/// nextest sets this to one UUID per run, in every test process (and their children).
pub(super) const RUN_ID_VAR: &str = "NEXTEST_RUN_ID";

/// The current run: nextest's run id, or (plain `cargo test`, one process) a process-unique id,
/// so a marker from an earlier `cargo test` process is never trusted.
pub(super) fn run_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        std::env::var(RUN_ID_VAR)
            .ok()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                format!("process-{}-{nanos}", std::process::id())
            })
    })
}

pub(super) use super::fixture_lock::{TargetLock, lock_path, lock_target, meta_dir};

fn marker_path(target: &Path, package: &str) -> PathBuf {
    meta_dir(target).join(format!("{package}.built"))
}

/// The `.wasm` path the marker records, if it was written by `run`.
fn marked_wasm(target: &Path, package: &str, run: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(marker_path(target, package)).ok()?;
    let (id, path) = text.split_once('\n')?;
    (id == run)
        .then(|| PathBuf::from(path))
        .filter(|p| p.is_file())
}

/// The component bytes of `package` in `target`, built with `build` (`build_guest`'s shape:
/// package, target → `.wasm` path) at most once per `run`, under the target's lock.
pub(super) fn fixture_in(
    target: &Path,
    package: &str,
    run: &str,
    build: impl FnOnce(&str, &Path) -> Result<PathBuf, HostError>,
) -> Vec<u8> {
    // Held until the bytes are read: a no-op cargo run by another writer replaces the `.wasm`
    // (new inode), so reading after the unlock can see it missing.
    let _lock = lock_target(target);
    if let Some(wasm) = marked_wasm(target, package, run) {
        return std::fs::read(wasm).unwrap();
    }
    let wasm = build(package, target).unwrap_or_else(|e| panic!("building guest {package}: {e}"));
    // Marker after the build, published by rename: a crash leaves no marker, so a retry builds.
    let marker = marker_path(target, package);
    let tmp = marker.with_extension(format!("tmp-{}", std::process::id()));
    let mut file = File::create(&tmp).unwrap();
    write!(file, "{run}\n{}", wasm.display()).unwrap();
    drop(file);
    std::fs::rename(&tmp, &marker).unwrap();
    std::fs::read(wasm).unwrap()
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::Duration;

    use sha2::{Digest as _, Sha256};

    use super::*;
    use crate::CacheModule;
    use crate::tests::{engine, guest};

    /// The real echo component, as the reference bytes the slow writer copies.
    fn echo_bytes() -> Vec<u8> {
        guest("echo")
    }

    /// Stands in for cargo: writes `bytes` to `<target>/out/<package>.wasm` in small chunks
    /// with pauses (a reader without the lock would see a truncated file), after checking that
    /// the target's lock is held (a fresh handle cannot take it). Appends a line to `log` per
    /// call, so the caller can count builds across processes.
    fn slow_write(target: &Path, package: &str, bytes: &[u8], log: &Path) -> PathBuf {
        let probe = File::open(lock_path(target)).unwrap();
        assert!(
            matches!(probe.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
            "the builder ran without the target lock held"
        );
        drop(probe);
        let mut entry = File::options().append(true).create(true).open(log).unwrap();
        writeln!(entry, "build {}", std::process::id()).unwrap();
        let out = target.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let wasm = out.join(format!("{package}.wasm"));
        let mut file = File::create(&wasm).unwrap();
        for chunk in bytes.chunks(bytes.len().div_ceil(8)) {
            file.write_all(chunk).unwrap();
            file.flush().unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        wasm
    }

    fn builds(log: &Path) -> usize {
        std::fs::read_to_string(log).map_or(0, |t| t.lines().count())
    }

    /// Runs only as a child of `concurrent_fixture_users_in_processes_share_one_build`: requests
    /// the fixture from `ARC_FIXTURE_DIR` with this process's [`run_id`] and writes the SHA-256
    /// of the bytes it got to `<dir>/got-<pid>`.
    #[test]
    fn fixture_child() {
        let Some(dir) = std::env::var_os("ARC_FIXTURE_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let reference = std::fs::read(dir.join("reference.wasm")).unwrap();
        let log = dir.join("builds.log");
        let bytes = fixture_in(&dir.join("target"), "echo", run_id(), |p, t| {
            Ok(slow_write(t, p, &reference, &log))
        });
        std::fs::write(
            dir.join(format!("got-{}", std::process::id())),
            hex::encode(Sha256::digest(&bytes)),
        )
        .unwrap();
    }

    /// Several test processes of one run request the same fixture at once: one build, and every
    /// process gets the complete bytes, which compile.
    #[test]
    fn concurrent_fixture_users_in_processes_share_one_build() {
        let dir = tempfile::tempdir().unwrap();
        let reference = echo_bytes();
        std::fs::write(dir.path().join("reference.wasm"), &reference).unwrap();
        let children: Vec<_> = (0..4)
            .map(|_| {
                Command::new(std::env::current_exe().unwrap())
                    .args(["tests::fixture::tests::fixture_child", "--exact"])
                    .args(["--nocapture", "--test-threads=1"])
                    .env("ARC_FIXTURE_DIR", dir.path())
                    .env(RUN_ID_VAR, "fixture-test-run")
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in children {
            let out = child.wait_with_output().unwrap();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.status.success(), "{text}");
            assert!(text.contains("1 passed"), "child did not run: {text}");
        }
        let got: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| e.file_name().to_string_lossy().starts_with("got-"))
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect();
        assert_eq!(got.len(), 4, "every child reports");
        let expected = hex::encode(Sha256::digest(&reference));
        assert!(got.iter().all(|g| *g == expected), "{got:?} vs {expected}");
        assert_eq!(builds(&dir.path().join("builds.log")), 1, "built once");
        // What the children read is the component itself, and it compiles.
        let wasm = dir.path().join("target/out/echo.wasm");
        CacheModule::compile(&engine(), &std::fs::read(wasm).unwrap()).unwrap();
    }

    /// The same within one process (plain `cargo test` runs tests as threads).
    #[test]
    fn concurrent_fixture_users_in_threads_share_one_build() {
        let dir = tempfile::tempdir().unwrap();
        let (target, log) = (dir.path().join("target"), dir.path().join("builds.log"));
        let reference = echo_bytes();
        let got: Vec<Vec<u8>> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    s.spawn(|| {
                        fixture_in(&target, "echo", "thread-run", |p, t| {
                            Ok(slow_write(t, p, &reference, &log))
                        })
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(got.iter().all(|g| *g == reference));
        assert_eq!(builds(&log), 1);
        CacheModule::compile(&engine(), &got[0]).unwrap();
    }

    /// A marker from another run, or one whose `.wasm` is gone, never serves the old bytes: the
    /// build runs again and its new output is returned. Within the same run, it is reused.
    #[test]
    fn fixture_rebuilds_for_another_run_or_a_missing_wasm() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let calls = AtomicUsize::new(0);
        // Each build writes different bytes, so a served stale fixture would show.
        let get = |run: &str| {
            fixture_in(&target, "echo", run, |p, t| {
                let n = calls.fetch_add(1, SeqCst);
                let out = t.join(format!("{p}.wasm"));
                std::fs::write(&out, format!("build {n}")).unwrap();
                Ok(out)
            })
        };
        assert_eq!(get("run-a"), b"build 0");
        assert_eq!(get("run-a"), b"build 0");
        assert_eq!(calls.load(SeqCst), 1, "same run: reused");
        assert_eq!(get("run-b"), b"build 1", "another run: rebuilt");
        assert_eq!(get("run-a"), b"build 2", "the marker now names run-b");
        std::fs::remove_file(target.join("echo.wasm")).unwrap();
        assert_eq!(get("run-a"), b"build 3", "missing .wasm: rebuilt");
        assert_eq!(calls.load(SeqCst), 4);
        // A different package has its own marker.
        let other = fixture_in(&target, "other", "run-a", |p, t| {
            let out = t.join(format!("{p}.wasm"));
            std::fs::write(&out, "other").unwrap();
            Ok(out)
        });
        assert_eq!(other, b"other");
    }

    /// A failed build writes no marker, so the next request builds again.
    #[test]
    fn fixture_failed_build_is_retried() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let failed = std::panic::catch_unwind(|| {
            fixture_in(&target, "echo", "run", |_, _| {
                Err(HostError::MissingArtifact(PathBuf::from("x")))
            })
        });
        assert!(failed.is_err());
        let bytes = fixture_in(&target, "echo", "run", |p, t| {
            let out = t.join(format!("{p}.wasm"));
            std::fs::write(&out, "ok").unwrap();
            Ok(out)
        });
        assert_eq!(bytes, b"ok");
    }

    /// Under nextest (`NEXTEST=1`) the run id is nextest's `NEXTEST_RUN_ID`, and it must be
    /// set: without it every test process would rebuild every fixture (still correct, but the
    /// parallel speed-up would silently vanish). Otherwise it is a per-process id.
    #[test]
    fn run_id_follows_nextest() {
        if std::env::var_os("NEXTEST").is_some() {
            let id = std::env::var(RUN_ID_VAR)
                .unwrap_or_else(|_| panic!("nextest no longer exports {RUN_ID_VAR}"));
            assert!(!id.is_empty(), "{RUN_ID_VAR} is empty");
            assert_eq!(run_id(), id);
        } else {
            assert!(run_id().starts_with("process-"), "{}", run_id());
        }
    }

    /// Runs only as a child of `run_id_without_nextest_is_unique_per_process`.
    #[test]
    fn run_id_child() {
        if std::env::var_os("ARC_RUN_ID_CHILD").is_none() {
            return;
        }
        println!("RUN_ID={}", run_id());
    }

    /// Without nextest (plain `cargo test`), two processes never share a run id, so a later
    /// `cargo test` never trusts an earlier one's markers.
    #[test]
    fn run_id_without_nextest_is_unique_per_process() {
        let ids: Vec<String> = (0..2)
            .map(|_| {
                let out = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "tests::fixture::tests::run_id_child",
                        "--exact",
                        "--nocapture",
                    ])
                    .env("ARC_RUN_ID_CHILD", "1")
                    .env_remove(RUN_ID_VAR)
                    .env_remove("NEXTEST")
                    .output()
                    .unwrap();
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                text.lines()
                    .find_map(|l| l.strip_prefix("RUN_ID="))
                    .unwrap_or_else(|| panic!("{text}"))
                    .to_owned()
            })
            .collect();
        assert!(ids[0].starts_with("process-"), "{ids:?}");
        assert_ne!(ids[0], ids[1]);
    }

    /// A failed build in a new run never serves the previous run's `.wasm` (the marker is only
    /// rewritten after a successful build).
    #[test]
    fn fixture_failed_rebuild_never_serves_the_previous_run() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let ok = |run: &str, body: &'static str| {
            fixture_in(&target, "echo", run, |p, t| {
                let out = t.join(format!("{p}.wasm"));
                std::fs::write(&out, body).unwrap();
                Ok(out)
            })
        };
        assert_eq!(ok("run-a", "old"), b"old");
        let failed = std::panic::catch_unwind(|| {
            fixture_in(&target, "echo", "run-b", |_, _| {
                Err(HostError::MissingArtifact(PathBuf::from("x")))
            })
        });
        assert!(failed.is_err());
        assert_eq!(
            ok("run-b", "new"),
            b"new",
            "stale bytes from run-a served in run-b"
        );
    }

    const RIVAL_LEN: usize = 2 << 20;

    /// Rewrites `wasm` under the target lock the way another process's cargo would: truncate,
    /// then write [`RIVAL_LEN`] bytes in chunks with pauses. Under the lock a reader sees the
    /// whole file before or after; a read outside the lock can see a truncated one.
    fn spawn_rival(target: &Path, wasm: &Path) -> std::thread::JoinHandle<()> {
        let (t, o) = (target.to_path_buf(), wasm.to_path_buf());
        std::thread::spawn(move || {
            let _l = lock_target(&t);
            let mut file = File::create(&o).unwrap();
            for chunk in vec![7u8; RIVAL_LEN].chunks(RIVAL_LEN / 4) {
                file.write_all(chunk).unwrap();
                std::thread::sleep(Duration::from_millis(2));
            }
        })
    }

    /// The bytes are read while the lock is still held, on the build path: a rival queued on
    /// the lock rewrites the `.wasm` as soon as it gets it, so a read after the unlock sees a
    /// short file.
    #[test]
    fn fixture_bytes_are_read_before_the_lock_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        for i in 0..50 {
            let mut rival = None;
            let got = fixture_in(&target, "echo", &format!("run-{i}"), |p, t| {
                let out = t.join(format!("{p}.wasm"));
                std::fs::write(&out, vec![7u8; RIVAL_LEN]).unwrap();
                rival = Some(spawn_rival(t, &out));
                std::thread::sleep(Duration::from_millis(5)); // the rival is now queued
                Ok(out)
            });
            rival.unwrap().join().unwrap();
            assert_eq!(got.len(), RIVAL_LEN, "iteration {i}: read after the unlock");
        }
    }

    /// The same on the marker-hit path (this run already built the package): a rival rewrites
    /// the `.wasm` under the lock in a loop (truncate, then chunks), so a read outside the lock
    /// keeps landing mid-rewrite; reads under the lock always see the whole file.
    #[test]
    fn fixture_bytes_are_read_under_the_lock_on_a_marker_hit() {
        use std::sync::atomic::AtomicBool;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let wasm = target.join("echo.wasm");
        let build = |p: &str, t: &Path| {
            let out = t.join(format!("{p}.wasm"));
            std::fs::write(&out, vec![7u8; RIVAL_LEN]).unwrap();
            Ok(out)
        };
        assert_eq!(fixture_in(&target, "echo", "run", build).len(), RIVAL_LEN);
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(SeqCst) {
                    let _l = lock_target(&target);
                    let mut file = File::create(&wasm).unwrap();
                    for chunk in vec![7u8; RIVAL_LEN].chunks(RIVAL_LEN / 4) {
                        file.write_all(chunk).unwrap();
                        std::thread::yield_now();
                    }
                }
            });
            let mut short = 0;
            for _ in 0..200 {
                let got = fixture_in(&target, "echo", "run", |_, _| {
                    panic!("the marker of this run must be used")
                });
                if got.len() != RIVAL_LEN {
                    short += 1;
                }
            }
            stop.store(true, SeqCst);
            assert_eq!(short, 0, "{short}/200 reads saw a partial file");
        });
    }
}

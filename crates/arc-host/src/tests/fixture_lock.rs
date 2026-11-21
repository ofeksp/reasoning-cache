//! The lock on a shared guest target directory (slice M4/00): the one definition used by the
//! unit tests (`tests::fixture`, `tests::build`) and, through `#[path]`, by the `outputs_alloc`
//! integration binary, which cannot see `#[cfg(test)]` modules of the library. std only.

use std::fs::File;
use std::path::{Path, PathBuf};

/// Fixture metadata (lock and markers) inside a guest target directory.
pub(crate) fn meta_dir(target: &Path) -> PathBuf {
    target.join(".arc-fixture")
}

/// The lock file guarding `target`.
pub(crate) fn lock_path(target: &Path) -> PathBuf {
    meta_dir(target).join("lock")
}

/// Exclusive access to a shared guest target directory; released on drop (or process exit).
pub(crate) struct TargetLock(#[allow(dead_code)] File);

/// Blocks until this process holds the exclusive `flock` on `target` (created if missing).
///
/// **Not re-entrant:** each call opens a new file description, and `flock` excludes those
/// even within one process. Taking it again (directly, or via `fixture_in`/`guest()`) while
/// holding the returned lock blocks forever, until the nextest watchdog kills the test.
pub(crate) fn lock_target(target: &Path) -> TargetLock {
    std::fs::create_dir_all(meta_dir(target)).unwrap();
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path(target))
        .unwrap();
    file.lock().unwrap();
    TargetLock(file)
}

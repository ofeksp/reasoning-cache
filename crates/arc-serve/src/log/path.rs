//! F4's store-path check: the serve log stays outside every store (D67 e; the calls are
//! M5/08g's, G5).

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Component, Path, PathBuf};

/// Why a store path is refused next to the serve log.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StorePathError {
    /// The path has a `..` component (as D53 d).
    #[error("{path:?} has a `..` component")]
    ParentTraversal {
        /// The path given.
        path: PathBuf,
    },
    /// The store would be the serve-log directory, inside it, or contain it.
    #[error("store {store:?} would overlap the serve log directory {log_dir:?}")]
    Overlaps {
        /// The store path given.
        store: PathBuf,
        /// The log directory given.
        log_dir: PathBuf,
    },
    /// An existing part of the path could not be resolved (a dangling symlink, a file where a
    /// directory is needed, no permission); refused rather than compared as text.
    #[error("cannot resolve {path:?}: {source}")]
    Unresolved {
        /// The part that could not be resolved.
        path: PathBuf,
        /// The error.
        #[source]
        source: std::io::Error,
    },
}

/// Refuses `store` as a store directory when it is the serve-log directory `log_dir`, inside
/// it, or contains it (F4), so serving never writes a cache and a build never writes into the
/// log. A path with a `..` component is refused (as D53 d); otherwise the existing part of each
/// path is resolved (symlinks included, as D53 d) and its missing tail joined, relative paths
/// from the current directory. On macOS the comparison ignores ASCII case (APFS is
/// case-insensitive by default), so it can be stricter there, never looser.
///
/// # Errors
/// As [`StorePathError`].
pub fn check_store_path(store: &Path, log_dir: &Path) -> Result<(), StorePathError> {
    let resolved_store = resolve(store)?;
    let resolved_log = resolve(log_dir)?;
    let (s, l) = (components(&resolved_store), components(&resolved_log));
    if starts_with(&s, &l) || starts_with(&l, &s) {
        return Err(StorePathError::Overlaps {
            store: store.to_owned(),
            log_dir: log_dir.to_owned(),
        });
    }
    Ok(())
}

/// `path` made absolute, its longest existing prefix canonicalized and the rest joined.
fn resolve(path: &Path) -> Result<PathBuf, StorePathError> {
    if path.components().any(|c| c == Component::ParentDir) {
        let path = path.to_owned();
        return Err(StorePathError::ParentTraversal { path });
    }
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        let cwd = std::env::current_dir().map_err(|source| StorePathError::Unresolved {
            path: path.to_owned(),
            source,
        })?;
        cwd.join(path)
    };
    let mut existing = absolute.as_path();
    let mut tail: Vec<&OsStr> = Vec::new();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(mut found) => {
                found.extend(tail.iter().rev());
                return Ok(found);
            }
            // Missing: go up, unless something is there (a dangling link) that we cannot see
            // through.
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && existing.symlink_metadata().is_err() =>
            {
                let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
                    let path = existing.to_owned();
                    return Err(StorePathError::Unresolved { path, source: e });
                };
                tail.push(name);
                existing = parent;
            }
            Err(source) => {
                let path = existing.to_owned();
                return Err(StorePathError::Unresolved { path, source });
            }
        }
    }
}

fn components(path: &Path) -> Vec<&OsStr> {
    path.components().map(Component::as_os_str).collect()
}

/// Whether `path`'s components start with all of `prefix`'s.
fn starts_with(path: &[&OsStr], prefix: &[&OsStr]) -> bool {
    prefix.len() <= path.len() && prefix.iter().zip(path).all(|(a, b)| same(a, b))
}

/// One component equal to another: byte for byte, ignoring ASCII case on macOS.
fn same(a: &OsStr, b: &OsStr) -> bool {
    if cfg!(target_os = "macos") {
        a.as_bytes().eq_ignore_ascii_case(b.as_bytes())
    } else {
        a == b
    }
}

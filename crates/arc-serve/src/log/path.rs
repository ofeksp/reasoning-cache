//! F4's store-path check: the serve log stays outside every store (D67 e; the calls are
//! M5/08g's, G5).

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

/// Why a store path is refused next to the serve log.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StorePathError {
    /// The path is empty: it names no directory (resolved, it would be the working
    /// directory; 08f2 r4, C2).
    #[error("the {which} path is empty")]
    Empty {
        /// `store` or `log directory`.
        which: &'static str,
    },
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
/// from the current directory. Compared textually with Unicode case folded on every platform
/// (APFS is case-insensitive by default and folds more than ASCII, `ſ` as `s`; Linux has
/// case-folded directories), so it can be stricter, never looser; and by device/inode along
/// the existing parts. M5/08g calls it twice (G5): before anything is written, and again
/// once the log directory exists, so the log side is then compared by identity too, never
/// only as text.
///
/// # Errors
/// As [`StorePathError`].
pub fn check_store_path(store: &Path, log_dir: &Path) -> Result<(), StorePathError> {
    let resolved_store = resolve(store)?;
    let resolved_log = resolve(log_dir)?;
    let (s, l) = (resolved_store.joined(), resolved_log.joined());
    let (s, l) = (components(&s), components(&l));
    let overlaps = starts_with(&s, &l)
        || starts_with(&l, &s)
        || within(&resolved_store, &resolved_log)?
        || within(&resolved_log, &resolved_store)?;
    if overlaps {
        return Err(StorePathError::Overlaps {
            store: store.to_owned(),
            log_dir: log_dir.to_owned(),
        });
    }
    Ok(())
}

/// A path as its longest existing prefix (canonical) and the missing components after it.
struct Resolved {
    existing: PathBuf,
    tail: Vec<std::ffi::OsString>,
}

impl Resolved {
    fn joined(&self) -> PathBuf {
        let mut path = self.existing.clone();
        path.extend(&self.tail);
        path
    }
}

/// A directory's identity: device and inode.
fn identity(path: &Path) -> Result<(u64, u64), StorePathError> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::metadata(path).map_err(|source| StorePathError::Unresolved {
        path: path.to_owned(),
        source,
    })?;
    Ok((meta.dev(), meta.ino()))
}

/// Whether `inner` is `outer` or below it by identity (device and inode), so a second name
/// for the same directory (a bind mount, a hard-linked mount point) cannot get around the
/// textual comparison: some ancestor-or-self of `inner`'s existing part is `outer`'s existing
/// part, and, when `outer` has a missing tail, that ancestor is `inner`'s existing part itself
/// and `inner`'s tail starts with `outer`'s.
fn within(inner: &Resolved, outer: &Resolved) -> Result<bool, StorePathError> {
    let target = identity(&outer.existing)?;
    for (depth, ancestor) in inner.existing.ancestors().enumerate() {
        if identity(ancestor)? != target {
            continue;
        }
        if outer.tail.is_empty() {
            return Ok(true);
        }
        if depth == 0 {
            let t: Vec<&OsStr> = inner
                .tail
                .iter()
                .map(std::ffi::OsString::as_os_str)
                .collect();
            let o: Vec<&OsStr> = outer
                .tail
                .iter()
                .map(std::ffi::OsString::as_os_str)
                .collect();
            if starts_with(&t, &o) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `path` made absolute and normalized (no trailing separator or `.`), its longest existing
/// prefix canonicalized; the rest is the missing tail.
fn resolve(path: &Path) -> Result<Resolved, StorePathError> {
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
    // Components drop a trailing separator and `.`, so `alias/` is probed as `alias` (a
    // dangling link stays visible to `symlink_metadata`).
    let absolute: PathBuf = absolute.components().collect();
    let mut existing = absolute.as_path();
    let mut tail = Vec::new();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(found) => {
                tail.reverse();
                return Ok(Resolved {
                    existing: found,
                    tail,
                });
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
                tail.push(name.to_owned());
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

/// One component equal to another: byte for byte, or after folding case (upper-case, then
/// lower-case, so `ſ`, `S` and `s` meet); a name that is not UTF-8 folds its valid parts,
/// which can only make more names equal (stricter).
fn same(a: &OsStr, b: &OsStr) -> bool {
    a == b || fold(a) == fold(b)
}

fn fold(name: &OsStr) -> String {
    name.to_string_lossy().to_uppercase().to_lowercase()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Resolved, within};

    fn resolved(existing: PathBuf, tail: &[&str]) -> Resolved {
        let tail = tail.iter().map(Into::into).collect();
        Resolved { existing, tail }
    }

    /// The identity comparison catches a second name for the log directory that the textual
    /// comparison cannot (a bind mount; simulated with an unresolved symlink as the existing
    /// part), for the alias itself and a missing child under it.
    #[test]
    fn identity_catches_an_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("serve-log");
        std::fs::create_dir(&log).unwrap();
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&log, &alias).unwrap();
        let log_r = resolved(log.clone(), &[]);
        assert!(within(&resolved(alias.clone(), &[]), &log_r).unwrap());
        assert!(within(&resolved(alias.clone(), &["child", "x"]), &log_r).unwrap());
        assert!(within(&log_r, &resolved(alias, &[])).unwrap());
        // A missing log directory: compared by the parent's identity and the tails.
        let missing = resolved(tmp.path().to_owned(), &["nope"]);
        assert!(within(&resolved(tmp.path().to_owned(), &["nope", "c"]), &missing).unwrap());
        assert!(!within(&resolved(tmp.path().to_owned(), &["other"]), &missing).unwrap());
        assert!(!within(&resolved(log.clone(), &[]), &missing).unwrap());
        // An unrelated directory is not within.
        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        assert!(!within(&resolved(other, &[]), &log_r).unwrap());
    }
}

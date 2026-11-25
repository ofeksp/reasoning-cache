//! The records directory, held open (D63 e, f; review r1 blocker): every read, temporary file and
//! publish is relative to one directory handle opened without following a symlink, so swapping
//! the path for a symlink after it was checked moves nothing elsewhere.

use std::path::{Component, Path, PathBuf};

use crate::embedder::ModelFileProblem;
use crate::recorded::DirProblem;

/// Classifies why `path` could not be opened as a directory, from its own (non-followed)
/// metadata: missing, a symlink, not a directory, or anything else (`Io`, e.g. a parent that is
/// a regular file, or no permission).
fn classify(path: &Path, open_error: &std::io::Error) -> DirProblem {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => DirProblem::Symlink,
        Ok(m) if !m.is_dir() => DirProblem::NotADirectory,
        Ok(_) => DirProblem::Io(open_error.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => DirProblem::Missing,
        Err(e) => DirProblem::Io(e.to_string()),
    }
}

/// `path` without trailing separators and `.` components (Codex r1 B2): `link/` or `link/.`
/// would make the kernel resolve a final symlink `link` despite `O_NOFOLLOW`, so they are
/// opened (and refused) as `link`. A path ending in `..` is refused: it resolves through
/// whatever its parent component names.
fn normalized(path: &Path) -> Result<PathBuf, DirProblem> {
    if path.components().next_back() == Some(Component::ParentDir) {
        return Err(DirProblem::ParentComponent);
    }
    // An empty path stays empty (and is then missing), never `.` (rust r2 m2).
    Ok(path.components().collect())
}

/// The error of a publish where no rename that never replaces exists.
pub(super) fn unsupported() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "no rename that never replaces (renameat2 RENAME_NOREPLACE / renameatx_np RENAME_EXCL)",
    )
}

/// Whether `name` is a record file's name: 64 lowercase hex digits and `.json`.
pub(super) fn is_record_name(name: &str) -> bool {
    name.strip_suffix(".json")
        .is_some_and(crate::profile::is_sha256_hex)
}

#[cfg(unix)]
pub(super) use unix::RecordDir;
#[cfg(all(unix, test))]
pub(super) use unix::TEMP_FLAGS;

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    use rustix::fs::{AtFlags, Mode, OFlags};
    use rustix::io::Errno;

    use super::{DirProblem, ModelFileProblem, classify, unsupported};
    use crate::capped::{open_regular_at, read_open};

    /// An open records directory (`O_DIRECTORY | O_NOFOLLOW`).
    #[derive(Debug)]
    pub(in crate::recorded) struct RecordDir {
        fd: OwnedFd,
    }

    /// How a record's temporary file is opened: write-only, created new (`O_EXCL`, so an entry
    /// planted at the name, a symlink included, is never written through), no symlink followed,
    /// close-on-exec, no controlling terminal.
    pub(in crate::recorded) const TEMP_FLAGS: OFlags = OFlags::WRONLY
        .union(OFlags::CREATE)
        .union(OFlags::EXCL)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NOCTTY);

    /// Distinguishes this process's temporary files.
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    impl RecordDir {
        /// Opens `path` as a directory without following a final symlink.
        pub(in crate::recorded) fn open(path: &Path) -> Result<Self, DirProblem> {
            let path = super::normalized(path)?;
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            match rustix::fs::open(&path, flags, Mode::empty()) {
                Ok(fd) => Ok(Self { fd }),
                Err(e) => Err(classify(&path, &e.into())),
            }
        }

        /// A recorder's directory must be owned by this process's effective user and not be
        /// writable by group or others, checked on the open handle (`fstat`).
        pub(in crate::recorded) fn check_private(&self) -> Result<(), DirProblem> {
            let io = |e: std::io::Error| DirProblem::Io(e.to_string());
            let meta = File::from(self.fd.try_clone().map_err(io)?)
                .metadata()
                .map_err(io)?;
            let me = rustix::process::geteuid().as_raw();
            if meta.uid() != me {
                return Err(DirProblem::NotOwned { owner: meta.uid() });
            }
            let mode = meta.mode() & 0o7777;
            if mode & 0o022 != 0 {
                return Err(DirProblem::SharedWritable { mode });
            }
            Ok(())
        }

        /// Reads the entry `name` inside the directory: `None` if there is none; refused if it
        /// is a symlink, not a regular file (FIFOs open without blocking), has more than one
        /// hard link, or is over `cap` bytes.
        pub(in crate::recorded) fn read(
            &self,
            name: &str,
            cap: u64,
        ) -> Result<Option<Vec<u8>>, ModelFileProblem> {
            let (file, meta) = match open_regular_at(&self.fd, Path::new(name), false) {
                Ok(opened) => opened,
                Err(ModelFileProblem::Missing) => return Ok(None),
                Err(problem) => return Err(problem),
            };
            if meta.nlink() != 1 {
                return Err(ModelFileProblem::HardLinked {
                    links: meta.nlink(),
                });
            }
            read_open(file, &meta, cap).map(Some)
        }

        /// Publishes `bytes` under `name` unless an entry of that name exists: written whole to a
        /// new temporary file in the directory (`O_EXCL`, mode 0600), synced, then renamed into
        /// place without replacing anything. `Ok(false)` if `name` already existed.
        pub(in crate::recorded) fn publish(
            &self,
            name: &str,
            bytes: &[u8],
        ) -> std::io::Result<bool> {
            let (tmp, mut file) = self.create_temp()?;
            let written = file.write_all(bytes).and_then(|()| file.sync_all());
            drop(file);
            let result = written.and_then(|()| self.rename_no_replace(&tmp, name));
            // Gone after a successful rename; otherwise the temporary file is removed.
            match rustix::fs::unlinkat(&self.fd, tmp.as_str(), AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(e) if result.is_ok() => return Err(e.into()),
                Err(_) => {}
            }
            result
        }

        /// Whether the directory holds a record file (a `<64 hex>.json` name), or with `marker`
        /// also the profile marker, by name through the handle (nothing is read); stops at the
        /// first one. More than `max` entries (`.` and `..` not counted) is
        /// [`DirProblem::TooManyEntries`].
        pub(in crate::recorded) fn has_records(
            &self,
            max: usize,
            marker: bool,
        ) -> Result<bool, DirProblem> {
            let io = |e: Errno| DirProblem::Io(std::io::Error::from(e).to_string());
            let mut seen = 0usize;
            for entry in rustix::fs::Dir::read_from(&self.fd).map_err(io)? {
                let entry = entry.map_err(io)?;
                let name = entry.file_name().to_string_lossy();
                if name == "." || name == ".." {
                    continue;
                }
                seen += 1;
                if seen > max {
                    return Err(DirProblem::TooManyEntries { max });
                }
                if super::is_record_name(&name) || (marker && name == crate::PROFILE_MARKER) {
                    return Ok(true);
                }
            }
            Ok(false)
        }

        fn create_temp(&self) -> std::io::Result<(String, File)> {
            let flags = TEMP_FLAGS;
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            let mut last = std::io::Error::other("no temporary name tried");
            for _ in 0..16 {
                let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
                let tmp = format!(".record-{}-{n}-{nanos}.tmp", std::process::id());
                match rustix::fs::openat(&self.fd, tmp.as_str(), flags, Mode::from_raw_mode(0o600))
                {
                    Ok(fd) => return Ok((tmp, File::from(fd))),
                    Err(Errno::EXIST) => last = Errno::EXIST.into(),
                    Err(e) => return Err(e.into()),
                }
            }
            Err(last)
        }

        /// Renames `tmp` to `name` inside the directory, failing on an existing `name`, with
        /// `renameat2(RENAME_NOREPLACE)` (Linux) / `renameatx_np(RENAME_EXCL)` (macOS). Where the
        /// kernel or file system has no such rename, an `ErrorKind::Unsupported` error: there is
        /// no fallback (a hard link would leave a record with two links in a crash).
        fn rename_no_replace(&self, tmp: &str, name: &str) -> std::io::Result<bool> {
            #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
            {
                use rustix::fs::RenameFlags;
                match rustix::fs::renameat_with(
                    &self.fd,
                    tmp,
                    &self.fd,
                    name,
                    RenameFlags::NOREPLACE,
                ) {
                    Ok(()) => Ok(true),
                    Err(Errno::EXIST) => Ok(false),
                    Err(Errno::NOSYS | Errno::INVAL | Errno::NOTSUP) => Err(unsupported()),
                    Err(e) => Err(e.into()),
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
            {
                let _ = (tmp, name);
                Err(unsupported())
            }
        }

        /// The raw handle, for tests.
        #[cfg(test)]
        pub(in crate::recorded) fn fd(&self) -> &OwnedFd {
            &self.fd
        }
    }
}

#[cfg(not(unix))]
pub(super) use portable::RecordDir;

/// Non-Unix fallback: path-based, without the held handle (no supported target uses it).
#[cfg(not(unix))]
mod portable {
    use std::path::{Path, PathBuf};

    use super::{DirProblem, ModelFileProblem, classify};

    #[derive(Debug)]
    pub(in crate::recorded) struct RecordDir {
        path: PathBuf,
    }

    impl RecordDir {
        pub(in crate::recorded) fn open(path: &Path) -> Result<Self, DirProblem> {
            let path = super::normalized(path)?;
            match std::fs::symlink_metadata(&path) {
                Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(Self { path }),
                Ok(_) => Err(classify(&path, &std::io::Error::other("not a directory"))),
                Err(e) => Err(classify(&path, &e)),
            }
        }

        /// No ownership check without Unix permissions; recording is unsupported here anyway.
        pub(in crate::recorded) fn check_private(&self) -> Result<(), DirProblem> {
            Ok(())
        }

        pub(in crate::recorded) fn read(
            &self,
            name: &str,
            cap: u64,
        ) -> Result<Option<Vec<u8>>, ModelFileProblem> {
            match crate::capped::read_regular(&self.path.join(name), cap, false) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(ModelFileProblem::Missing) => Ok(None),
                Err(p) => Err(p),
            }
        }

        /// Recording is not supported here: no rename that never replaces.
        pub(in crate::recorded) fn publish(
            &self,
            _name: &str,
            _bytes: &[u8],
        ) -> std::io::Result<bool> {
            Err(super::unsupported())
        }

        pub(in crate::recorded) fn has_records(
            &self,
            max: usize,
            marker: bool,
        ) -> Result<bool, DirProblem> {
            let io = |e: std::io::Error| DirProblem::Io(e.to_string());
            for (seen, entry) in std::fs::read_dir(&self.path).map_err(io)?.enumerate() {
                if seen >= max {
                    return Err(DirProblem::TooManyEntries { max });
                }
                let name = entry
                    .map_err(io)?
                    .file_name()
                    .to_string_lossy()
                    .into_owned();
                if super::is_record_name(&name) || (marker && name == crate::PROFILE_MARKER) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }
}

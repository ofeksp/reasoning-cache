//! The log's files (F3): the checked directory and files, the writers' lock, the torn-line
//! repair and the rotation. Nothing here changes a mode: what is created is created with its
//! final mode and checked on its handle, never repaired.

use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::fs::{FileExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::{AtFlags, FileType, FlockOperation, Mode, OFlags};
use rustix::io::Errno;

use super::{LIVE_FILE, LOCK_WAIT, LogError, LogProblem, MAX_RECORD_BYTES, ROTATED_FILE};

#[cfg(test)]
thread_local! {
    /// A test's hook run right after this thread's append created its first directory (the
    /// parent, in the tests that set it), before it is opened (the swap races of
    /// `parent_replaced_after_mkdir_is_left_untouched` and
    /// `reviewer_security_ancestor_swap_redirects_chmod`).
    pub(super) static AFTER_PARENT_MKDIR: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// How long a writer sleeps between tries of a held lock.
const LOCK_POLL: Duration = Duration::from_millis(5);

fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> LogError + use<> {
    let path = path.to_owned();
    move |source| LogError::Io { path, source }
}

fn errno_at(path: &Path) -> impl FnOnce(Errno) -> LogError + use<> {
    let path = path.to_owned();
    move |e| LogError::Io {
        path,
        source: e.into(),
    }
}

fn refuse(path: &Path, problem: LogProblem) -> LogError {
    LogError::Unsafe {
        path: path.to_owned(),
        problem,
    }
}

/// Owner and mode as [`owner_mode_as`] for the effective user.
fn owner_mode(uid: u32, mode: u32, forbidden: u32) -> Option<LogProblem> {
    owner_mode_as(rustix::process::geteuid().as_raw(), uid, mode, forbidden)
}

/// Owner and mode for user `me`: not `me`'s is `Foreign`, a `forbidden` write bit `Writable`,
/// any other `forbidden` bit `Exposed`.
pub(super) fn owner_mode_as(me: u32, uid: u32, mode: u32, forbidden: u32) -> Option<LogProblem> {
    let bad = mode & forbidden;
    if uid != me {
        Some(LogProblem::Foreign)
    } else if bad & 0o022 != 0 {
        Some(LogProblem::Writable)
    } else {
        (bad != 0).then_some(LogProblem::Exposed)
    }
}

/// Why opening `name` in `at` as a directory without following it failed.
fn dir_open_problem(at: &File, name: &OsStr) -> LogProblem {
    match rustix::fs::statat(at, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::Symlink => LogProblem::Symlink,
        _ => LogProblem::NotDirectory,
    }
}

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// A directory or file this append created must have the owner bits it was created with
/// (`needed`: `0o700`, `0o600`): a umask that removed some is a log failure naming it and its
/// mode, never repaired (F3, no repair).
fn check_created(meta: &std::fs::Metadata, path: &Path, needed: u32) -> Result<(), LogError> {
    let mode = meta.mode() & 0o7777;
    if mode & needed == needed {
        Ok(())
    } else {
        Err(refuse(path, LogProblem::Restricted(mode)))
    }
}

/// Opens the directory `name` in the opened directory `at` (path `path`), creating it `0700`
/// there if missing, without following a link. Returns it and whether this call created it.
/// Nothing is reopened by name: a missing directory is made and opened relative to `at`.
fn open_dir_at(at: &File, name: &OsStr, path: &Path) -> Result<(File, bool), LogError> {
    let created = match rustix::fs::mkdirat(at, name, Mode::from_raw_mode(0o700)) {
        Ok(()) => true,
        Err(Errno::EXIST) => false,
        Err(e) => return Err(errno_at(path)(e)),
    };
    #[cfg(test)]
    if created && let Some(hook) = AFTER_PARENT_MKDIR.with(|h| h.borrow_mut().take()) {
        hook();
    }
    match rustix::fs::openat(at, name, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => Ok((File::from(fd), created)),
        // macOS reports a symlink under `O_DIRECTORY | O_NOFOLLOW` as `ENOTDIR`.
        Err(Errno::LOOP | Errno::NOTDIR) => Err(refuse(path, dir_open_problem(at, name))),
        // A umask without owner read: the directory just made cannot be opened. Its mode,
        // read without following, names the cause (Codex r3 #4).
        Err(Errno::ACCESS) if created => {
            match rustix::fs::statat(at, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(st)
                    if FileType::from_raw_mode(st.st_mode) == FileType::Directory
                        && raw_mode(st.st_mode) & 0o700 != 0o700 =>
                {
                    Err(refuse(
                        path,
                        LogProblem::Restricted(raw_mode(st.st_mode) & 0o7777),
                    ))
                }
                _ => Err(errno_at(path)(Errno::ACCESS)),
            }
        }
        Err(e) => Err(errno_at(path)(e)),
    }
}

/// Opens the directory `path` (symlinks in it followed, as the user's own path), creating
/// what is missing: each missing directory is made `0700` relative to the one above it,
/// already opened, and must keep its owner bits (`check_created`).
fn open_ancestor(path: &Path) -> Result<File, LogError> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => return Ok(File::from(fd)),
        Err(Errno::NOENT) => {}
        Err(Errno::NOTDIR) => return Err(refuse(path, LogProblem::NotDirectory)),
        Err(e) => return Err(errno_at(path)(e)),
    }
    let (Some(above), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(errno_at(path)(Errno::NOENT));
    };
    let above = if above.as_os_str().is_empty() {
        Path::new(".")
    } else {
        above
    };
    let at = open_ancestor(above)?;
    let (fd, created) = open_dir_at(&at, name, path)?;
    if created {
        check_created(&fd.metadata().map_err(io_at(path))?, path, 0o700)?;
    }
    Ok(fd)
}

/// Opens the log directory `dir` for writing records (F3). An existing parent is opened as
/// named without following its last component; a missing one is made `0700` in the opened
/// grandparent (opened, or created, as `open_ancestor` does) and opened relative to it
/// without following a link. The parent must be this user's and not group or world writable
/// (D45); `dir` is made and opened likewise in the opened parent, and must be this user's
/// with no group or world bits. A parent or `dir` this call created must have no group or
/// world bits (more is not what was made) and all its owner bits (less is a umask that
/// removed some: `LogProblem::Restricted`); special bits, such as a setgid Linux inherits
/// from the parent, are not checked, as for an existing directory. No mode is ever changed.
fn open_log_dir(dir: &Path) -> Result<File, LogError> {
    let dir: PathBuf = dir.components().collect();
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
        return Err(io_at(&dir)(std::io::ErrorKind::InvalidInput.into()));
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    // An existing parent is opened as named (its last component not followed), so ancestors
    // the user may only search (no read) still work (Codex r3 #5); a missing one is made and
    // opened relative to the opened grandparent.
    let existing = match rustix::fs::open(parent, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => Some(File::from(fd)),
        Err(Errno::NOENT) => None,
        Err(Errno::LOOP | Errno::NOTDIR) => {
            let symlink = parent.symlink_metadata().is_ok_and(|m| m.is_symlink());
            let problem = if symlink {
                LogProblem::Symlink
            } else {
                LogProblem::NotDirectory
            };
            return Err(refuse(parent, problem));
        }
        Err(e) => return Err(errno_at(parent)(e)),
    };
    let (parent_fd, parent_created) = match (existing, parent.parent(), parent.file_name()) {
        (Some(fd), _, _) => (fd, false),
        (None, Some(grandparent), Some(parent_name)) => {
            let grandparent = if grandparent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                grandparent
            };
            open_dir_at(&open_ancestor(grandparent)?, parent_name, parent)?
        }
        // `/`, `.` or a path ending in `..` that does not exist.
        (None, _, _) => return Err(errno_at(parent)(Errno::NOENT)),
    };
    let meta = parent_fd.metadata().map_err(io_at(parent))?;
    let forbidden = if parent_created { 0o077 } else { 0o022 };
    if let Some(problem) = owner_mode(meta.uid(), meta.mode(), forbidden) {
        return Err(refuse(parent, problem));
    }
    if parent_created {
        check_created(&meta, parent, 0o700)?;
    }
    let (fd, created) = open_dir_at(&parent_fd, name, &dir)?;
    let meta = fd.metadata().map_err(io_at(&dir))?;
    if let Some(problem) = owner_mode(meta.uid(), meta.mode(), 0o077) {
        return Err(refuse(&dir, problem));
    }
    if created {
        check_created(&meta, &dir, 0o700)?;
    }
    Ok(fd)
}

/// Takes the writers' exclusive lock on the opened log directory (which rotation never
/// renames, and which holds no data), trying for at most [`LOCK_WAIT`]. Released when `dir`
/// is closed.
fn lock(dir: &File, path: &Path) -> Result<(), LogError> {
    let start = Instant::now();
    loop {
        match rustix::fs::flock(dir, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(Errno::WOULDBLOCK | Errno::INTR) => {
                let waited = start.elapsed();
                if waited >= LOCK_WAIT {
                    let path = path.to_owned();
                    return Err(LogError::Busy { path, waited });
                }
                std::thread::sleep(LOCK_POLL.min(LOCK_WAIT.saturating_sub(waited)));
            }
            Err(e) => return Err(errno_at(path)(e)),
        }
    }
}

const FILE_FLAGS: OFlags = OFlags::RDWR
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// Opens `name` in the opened log directory for reading and writing, creating it `0600` if
/// missing, without following a link, and checks it on the handle: a regular file of this
/// user, no group or world bits, exactly one link; one this call created must have kept
/// `0600` (`LogProblem::Restricted` under a umask that removed owner bits; never repaired).
fn open_file(dir: &File, dir_path: &Path, name: &str) -> Result<File, LogError> {
    let path = dir_path.join(name);
    let mode = Mode::from_raw_mode(0o600);
    let (fd, created) =
        match rustix::fs::openat(dir, name, FILE_FLAGS | OFlags::CREATE | OFlags::EXCL, mode) {
            Ok(fd) => (fd, true),
            Err(Errno::EXIST) => match rustix::fs::openat(dir, name, FILE_FLAGS, Mode::empty()) {
                Ok(fd) => (fd, false),
                Err(Errno::LOOP) => return Err(refuse(&path, LogProblem::Symlink)),
                Err(e) => return Err(classify(dir, name, &path, e)),
            },
            Err(e) => return Err(errno_at(&path)(e)),
        };
    let file = File::from(fd);
    let meta = file.metadata().map_err(io_at(&path))?;
    if !meta.is_file() {
        return Err(refuse(&path, LogProblem::NotRegular));
    }
    if let Some(problem) = owner_mode(meta.uid(), meta.mode(), 0o077) {
        return Err(refuse(&path, problem));
    }
    if meta.nlink() != 1 {
        return Err(refuse(&path, LogProblem::HardLinked));
    }
    if created {
        check_created(&meta, &path, 0o600)?;
    }
    Ok(file)
}

/// An existing entry that would not open as a file (a directory, a socket) is `NotRegular`;
/// anything else keeps its I/O error.
fn classify(dir: &File, name: &str, path: &Path, e: Errno) -> LogError {
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile => {
            refuse(path, LogProblem::NotRegular)
        }
        _ => errno_at(path)(e),
    }
}

/// Checks the rotated file, if it exists, without opening it: a regular file over `cap` is
/// refused before every append (the log never makes one, and keeping it would pass the
/// two-cap bound); with `replacing` (before a rotation replaces it), the live file's checks
/// too.
fn check_rotated(dir: &File, dir_path: &Path, cap: u64, replacing: bool) -> Result<(), LogError> {
    let path = dir_path.join(ROTATED_FILE);
    let st = match rustix::fs::statat(dir, ROTATED_FILE, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(Errno::NOENT) => return Ok(()),
        Err(e) => return Err(errno_at(&path)(e)),
    };
    let regular = FileType::from_raw_mode(st.st_mode) == FileType::RegularFile;
    if regular && u64::try_from(st.st_size).map_or(true, |size| size > cap) {
        return Err(refuse(&path, LogProblem::Oversized));
    }
    if !replacing {
        return Ok(());
    }
    let problem = match FileType::from_raw_mode(st.st_mode) {
        FileType::Symlink => Some(LogProblem::Symlink),
        FileType::RegularFile => owner_mode(st.st_uid, raw_mode(st.st_mode), 0o077)
            .or_else(|| (st.st_nlink != 1).then_some(LogProblem::HardLinked)),
        _ => Some(LogProblem::NotRegular),
    };
    problem.map_or(Ok(()), |p| Err(refuse(&path, p)))
}

/// A `stat` mode as `u32` (`u16` on macOS, `u32` on Linux).
#[allow(
    clippy::useless_conversion,
    reason = "a no-op on Linux, a widening on macOS"
)]
fn raw_mode(mode: rustix::fs::RawMode) -> u32 {
    u32::from(mode)
}

/// Cuts a torn last line (no newline at the end) back to the last complete line, returning
/// the file's length after. A file over `cap` is refused (the log never makes one), and so is
/// a torn tail longer than one record (the log never writes one): the scan reads at most
/// [`MAX_RECORD_BYTES`] bytes.
fn drop_torn_tail(file: &File, path: &Path, cap: u64) -> Result<u64, LogError> {
    let len = file.metadata().map_err(io_at(path))?.len();
    if len > cap {
        return Err(refuse(path, LogProblem::Oversized));
    }
    let mut last = [0u8; 1];
    if len == 0 {
        return Ok(0);
    }
    file.read_exact_at(&mut last, len - 1)
        .map_err(io_at(path))?;
    if last[0] == b'\n' {
        return Ok(len);
    }
    let start = len.saturating_sub(MAX_RECORD_BYTES as u64);
    let mut buf = vec![0u8; usize::try_from(len - start).unwrap_or(0)];
    file.read_exact_at(&mut buf, start).map_err(io_at(path))?;
    let keep = match buf.iter().rposition(|&b| b == b'\n') {
        Some(i) => start + i as u64 + 1,
        None if start == 0 => 0,
        None => return Err(refuse(path, LogProblem::Oversized)),
    };
    file.set_len(keep).map_err(io_at(path))?;
    Ok(keep)
}

/// Appends `line` (one complete line, at most the cap) to the live file in `dir` under the
/// writers' lock, rotating first when it would pass `cap`. Returns whether it rotated.
pub(super) fn append_line(dir: &Path, cap: u64, line: &[u8]) -> Result<bool, LogError> {
    let dir_fd = open_log_dir(dir)?;
    let dir: PathBuf = dir.components().collect();
    lock(&dir_fd, &dir)?;
    let path = dir.join(LIVE_FILE);
    let mut file = open_file(&dir_fd, &dir, LIVE_FILE)?;
    check_rotated(&dir_fd, &dir, cap, false)?;
    let mut len = drop_torn_tail(&file, &path, cap)?;
    let line_len = line.len() as u64;
    let rotate = len > 0 && len.saturating_add(line_len) > cap;
    if rotate {
        check_rotated(&dir_fd, &dir, cap, true)?;
        rustix::fs::renameat(&dir_fd, LIVE_FILE, &dir_fd, ROTATED_FILE).map_err(errno_at(&path))?;
        file = open_file(&dir_fd, &dir, LIVE_FILE)?;
        len = 0;
    }
    file.write_all_at(line, len).map_err(io_at(&path))?;
    Ok(rotate)
}

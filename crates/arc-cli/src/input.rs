//! Bounded input files (D53 a): a regular file (symlinks followed), at most `cap` bytes, UTF-8.
//! The open never blocks (a FIFO without a writer is refused, not waited on), the type check is
//! on the opened handle, and no file is read beyond `cap + 1` bytes.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileTypeExt as _;
use std::path::Path;

use arc_build::display_safe;
use arc_embed::read_capped;
use rustix::fs::{Mode, OFlags};

/// Why an input file was refused. `Display` escapes the I/O error text.
#[derive(Debug, thiserror::Error)]
pub(crate) enum InputError {
    /// The file could not be opened.
    #[error("cannot open it: {}", display_safe(&.0.to_string()))]
    Open(io::Error),
    /// It is not a regular file (the kind it is).
    #[error("it is a {0}, not a regular file")]
    NotRegular(&'static str),
    /// It holds more than `cap` bytes.
    #[error("it is larger than its cap of {cap} bytes")]
    TooLarge {
        /// The cap in bytes.
        cap: usize,
    },
    /// Reading it failed.
    #[error("reading it failed: {}", display_safe(&.0.to_string()))]
    Read(io::Error),
    /// It is not UTF-8.
    #[error("it is not valid UTF-8")]
    NotUtf8,
    /// The path names no file: it ends in `/`, `.` or `..`, or is a root (a trailing `/` asks
    /// for a directory, so the trusted read must not drop it; 08g Codex r1a 7).
    #[error("the path names no file (it ends in `/`, `.` or `..`)")]
    NoFileName,
    /// Live calibration trust (M5/08g G1): its last component is a symlink.
    #[error("it is a symlink; a live serve opens it without following one (name the file itself)")]
    Symlink,
    /// Live calibration trust: its directory is owned by another user (not root).
    #[error(
        "its directory is owned by uid {uid}, neither you nor root, so another account could \
         replace it"
    )]
    ParentNotOwned {
        /// The directory's owner.
        uid: u32,
    },
    /// Live calibration trust: its directory is group or world writable and not sticky.
    #[error(
        "its directory is group or world writable (mode {mode:o}) without the sticky bit, so \
         another account could replace it"
    )]
    ParentWritable {
        /// The directory's permission bits.
        mode: u32,
    },
    /// Live calibration trust: the file is owned by another user.
    #[error("it is owned by uid {uid}, not by you")]
    NotOwned {
        /// The file's owner.
        uid: u32,
    },
    /// Live calibration trust: the file is group or world writable.
    #[error("it is group or world writable (mode {mode:o})")]
    Writable {
        /// The file's permission bits.
        mode: u32,
    },
}

impl InputError {
    /// Whether this is one of [`read_trusted_bytes`]'s trust refusals (not a size, type or
    /// I/O error).
    pub(crate) fn is_trust(&self) -> bool {
        matches!(
            self,
            Self::Symlink
                | Self::ParentNotOwned { .. }
                | Self::ParentWritable { .. }
                | Self::NotOwned { .. }
                | Self::Writable { .. }
        )
    }
}

fn kind(file_type: std::fs::FileType) -> &'static str {
    if file_type.is_dir() {
        "directory"
    } else if file_type.is_fifo() {
        "FIFO"
    } else if file_type.is_char_device() {
        "character device"
    } else if file_type.is_block_device() {
        "block device"
    } else if file_type.is_socket() {
        "socket"
    } else {
        "special file"
    }
}

/// The calibration's parent directory handle ([`read_trusted_bytes`]). Linux: `O_PATH`, so a
/// search-only parent (`0100`), through which the owner can open a known file, is accepted
/// (08g Codex r1a 6); `fstat` and `openat` work on it. Elsewhere (macOS has no `O_SEARCH` in
/// rustix) `O_RDONLY`, which needs the directory's read bit: a search-only parent is refused.
#[cfg(any(target_os = "linux", target_os = "android"))]
const DIR_FLAGS: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// `O_NONBLOCK`: opening a FIFO without a writer returns at once (and is then refused);
/// `O_NOCTTY`: a terminal never becomes the controlling one.
const READ_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// The text of the regular file at `path`, at most `cap` bytes, read as is (no trimming).
///
/// # Errors
/// [`InputError`]: not openable, not a regular file, over `cap`, a read error, not UTF-8.
pub(crate) fn read_bounded(path: &Path, cap: usize) -> Result<String, InputError> {
    let bytes = read_bounded_bytes(path, cap)?;
    String::from_utf8(bytes).map_err(|_| InputError::NotUtf8)
}

/// [`read_bounded`] without the UTF-8 check: the bytes of the regular file at `path` (symlinks
/// followed), at most `cap` (a replayed serve's calibration file, parsed by its own rules).
///
/// # Errors
/// [`InputError`]: not openable, not a regular file, over `cap`, a read error.
pub(crate) fn read_bounded_bytes(path: &Path, cap: usize) -> Result<Vec<u8>, InputError> {
    let fd = rustix::fs::open(path, READ_FLAGS, Mode::empty())
        .map_err(|e| InputError::Open(e.into()))?;
    read_open(File::from(fd), cap)
}

/// The bytes of `file`, a regular file (checked on the handle), at most `cap`.
fn read_open(file: File, cap: usize) -> Result<Vec<u8>, InputError> {
    let file_type = file.metadata().map_err(InputError::Read)?.file_type();
    if !file_type.is_file() {
        return Err(InputError::NotRegular(kind(file_type)));
    }
    // No declared length: the bounded read alone refuses an over-cap or growing file.
    let limit = u64::try_from(cap).unwrap_or(u64::MAX);
    (read_capped(file, limit, None).map_err(InputError::Read)?)
        .map_err(|_| InputError::TooLarge { cap })
}

/// A live serve's calibration file (M5/08g G1, Codex spec M6 and B5): as
/// [`read_bounded_bytes`], and trusted only when nobody else could have written what is read.
/// The parent directory is opened first (its path followed: the ancestors are trusted as D45
/// trusts the store key's) and must be owned by the effective user or root and not group or
/// world writable unless sticky; the file is opened in that directory handle without
/// following a symlink, and its owner (the effective user) and mode (no group or world write
/// bit) are read on the handle the bytes come from, so the bytes checked are the bytes used.
/// Extended ACLs (macOS) are not read (PLAN Follow-up "macOS extended ACLs").
///
/// # Errors
/// [`InputError`]: as [`read_bounded_bytes`], a symlink, an untrusted directory or file.
pub(crate) fn read_trusted_bytes(path: &Path, cap: usize) -> Result<Vec<u8>, InputError> {
    use std::os::unix::fs::MetadataExt as _;
    // `Path::file_name` drops a trailing `/` or `/.`, which would turn `file/` (refused by
    // the plain read: not a directory) into `file`.
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.ends_with(b"/") || raw.ends_with(b"/.") || raw == b"." {
        return Err(InputError::NoFileName);
    }
    let name = path.file_name().ok_or(InputError::NoFileName)?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let dir = rustix::fs::open(parent, DIR_FLAGS, Mode::empty())
        .map_err(|e| InputError::Open(e.into()))?;
    let euid = rustix::process::geteuid().as_raw();
    let dir_meta = File::from(dir.try_clone().map_err(InputError::Read)?)
        .metadata()
        .map_err(InputError::Read)?;
    if dir_meta.uid() != euid && dir_meta.uid() != 0 {
        return Err(InputError::ParentNotOwned {
            uid: dir_meta.uid(),
        });
    }
    let dir_mode = dir_meta.mode() & 0o7777;
    if dir_mode & 0o022 != 0 && dir_mode & 0o1000 == 0 {
        return Err(InputError::ParentWritable { mode: dir_mode });
    }
    let fd = rustix::fs::openat(&dir, name, READ_FLAGS | OFlags::NOFOLLOW, Mode::empty()).map_err(
        |e| match e {
            rustix::io::Errno::LOOP => InputError::Symlink,
            e => InputError::Open(e.into()),
        },
    )?;
    let file = File::from(fd);
    let meta = file.metadata().map_err(InputError::Read)?;
    if !meta.file_type().is_file() {
        return Err(InputError::NotRegular(kind(meta.file_type())));
    }
    if meta.uid() != euid {
        return Err(InputError::NotOwned { uid: meta.uid() });
    }
    let mode = meta.mode() & 0o7777;
    if mode & 0o022 != 0 {
        return Err(InputError::Writable { mode });
    }
    read_open(file, cap)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::os::unix::fs::PermissionsExt as _;
    use std::time::{Duration, Instant};

    use super::*;

    fn private_tempdir() -> tempfile::TempDir {
        let mut builder = tempfile::Builder::new();
        builder.permissions(std::fs::Permissions::from_mode(0o700));
        builder.tempdir().unwrap()
    }

    #[test]
    fn a_file_exactly_at_its_cap_is_read_as_is() {
        let dir = private_tempdir();
        let path = dir.path().join("q");
        std::fs::write(&path, " ab\n").unwrap();
        assert_eq!(read_bounded(&path, 4).unwrap(), " ab\n");
    }

    #[test]
    fn one_byte_over_the_cap_is_refused() {
        let dir = private_tempdir();
        let path = dir.path().join("q");
        std::fs::write(&path, "abcde").unwrap();
        assert!(matches!(
            read_bounded(&path, 4),
            Err(InputError::TooLarge { cap: 4 })
        ));
        assert_eq!(
            read_bounded(&path, 4).unwrap_err().to_string(),
            "it is larger than its cap of 4 bytes"
        );
    }

    /// No file is read beyond `cap + 1` bytes (D53 a): a huge sparse regular file is refused as
    /// too large. Without the `take(cap + 1)` bound `read_to_end` reserves the file's whole
    /// length first and fails with an allocation error (or reads it all).
    #[test]
    fn a_huge_sparse_file_is_refused_after_cap_plus_one_bytes() {
        let dir = private_tempdir();
        let path = dir.path().join("huge");
        let f = File::create(&path).unwrap();
        // The largest sparse length the file system allows (APFS refuses 2^62).
        let len = (40..63)
            .rev()
            .map(|b| 1u64 << b)
            .find(|&l| f.set_len(l).is_ok())
            .unwrap();
        drop(f);
        let r = read_bounded(&path, 4);
        assert!(
            matches!(r, Err(InputError::TooLarge { cap: 4 })),
            "{len}: {r:?}"
        );
    }

    #[test]
    fn a_symlink_to_a_regular_file_is_accepted() {
        let dir = private_tempdir();
        let path = dir.path().join("q");
        std::fs::write(&path, "x").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(read_bounded(&link, 4).unwrap(), "x");
    }

    #[test]
    fn non_utf8_is_refused() {
        let dir = private_tempdir();
        let path = dir.path().join("q");
        std::fs::write(&path, b"a\xff").unwrap();
        assert!(matches!(read_bounded(&path, 4), Err(InputError::NotUtf8)));
    }

    #[test]
    fn a_missing_file_is_refused() {
        let dir = private_tempdir();
        let e = read_bounded(&dir.path().join("none"), 4).unwrap_err();
        assert!(matches!(e, InputError::Open(_)), "{e:?}");
    }

    #[test]
    fn a_directory_and_a_device_are_refused_unread() {
        let dir = private_tempdir();
        let e = read_bounded(dir.path(), 4).unwrap_err();
        assert!(matches!(e, InputError::NotRegular("directory")), "{e:?}");
        // `/dev/zero` never ends: refused by type, not read.
        let e = read_bounded(Path::new("/dev/zero"), 4).unwrap_err();
        assert!(
            matches!(e, InputError::NotRegular("character device")),
            "{e:?}"
        );
    }

    #[test]
    fn a_fifo_without_a_writer_is_refused_without_blocking() {
        let dir = private_tempdir();
        let fifo = dir.path().join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        let (tx, rx) = std::sync::mpsc::channel();
        let start = Instant::now();
        std::thread::spawn(move || tx.send(read_bounded(&fifo, 4).map_err(|e| e.to_string())));
        let result = rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("the open blocked"));
        assert_eq!(result.unwrap_err(), "it is a FIFO, not a regular file");
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}

/// M5/08g G1: a live serve's calibration trust read (`read_trusted_bytes`).
#[cfg(test)]
mod trust_tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn private_dir() -> tempfile::TempDir {
        let mut builder = tempfile::Builder::new();
        builder.permissions(std::fs::Permissions::from_mode(0o700));
        builder.tempdir().unwrap()
    }

    fn file(dir: &Path, mode: u32) -> std::path::PathBuf {
        let path = dir.join("calibration.json");
        std::fs::write(&path, b"{}").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn an_owned_private_file_in_a_private_directory_is_read() {
        let dir = private_dir();
        assert_eq!(
            read_trusted_bytes(&file(dir.path(), 0o600), 64).unwrap(),
            b"{}"
        );
        assert_eq!(
            read_trusted_bytes(&file(dir.path(), 0o644), 64).unwrap(),
            b"{}"
        );
    }

    #[test]
    fn live_group_or_world_writable_calibration_is_refused() {
        let dir = private_dir();
        for mode in [0o620, 0o602, 0o666] {
            let e = read_trusted_bytes(&file(dir.path(), mode), 64).unwrap_err();
            assert!(matches!(e, InputError::Writable { .. }), "{mode:o}: {e:?}");
        }
    }

    /// A foreign owner where the platform allows it without root: `/etc/hosts` is root's.
    #[test]
    fn a_foreign_owned_calibration_is_refused() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        let e = read_trusted_bytes(Path::new("/etc/hosts"), 1 << 20).unwrap_err();
        assert!(matches!(e, InputError::NotOwned { uid: 0 }), "{e:?}");
    }

    #[test]
    fn a_symlinked_name_or_a_writable_parent_is_refused() {
        let dir = private_dir();
        let target = file(dir.path(), 0o600);
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let e = read_trusted_bytes(&link, 64).unwrap_err();
        assert!(matches!(e, InputError::Symlink), "{e:?}");
        // A group-writable parent without the sticky bit is refused; with it, accepted.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o770)).unwrap();
        let e = read_trusted_bytes(&target, 64).unwrap_err();
        assert!(matches!(e, InputError::ParentWritable { .. }), "{e:?}");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o1777)).unwrap();
        assert_eq!(read_trusted_bytes(&target, 64).unwrap(), b"{}");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        // The cap still applies on the trusted path.
        assert!(matches!(
            read_trusted_bytes(&target, 1),
            Err(InputError::TooLarge { cap: 1 })
        ));
    }

    /// 08g Codex r1a 7: `file/` names a directory; the trusted read must not drop the `/`
    /// and open the file, as the plain read does not.
    #[test]
    fn calibration_with_trailing_slash_is_refused_in_both_modes() {
        let dir = private_dir();
        let target = file(dir.path(), 0o600);
        for suffix in ["/", "/."] {
            let mut raw = target.clone().into_os_string();
            raw.push(suffix);
            let path = std::path::PathBuf::from(raw);
            let e = read_trusted_bytes(&path, 64).unwrap_err();
            assert!(matches!(e, InputError::NoFileName), "{suffix}: {e:?}");
            assert!(read_bounded_bytes(&path, 64).is_err(), "{suffix}");
        }
        assert!(matches!(
            read_trusted_bytes(Path::new("."), 64),
            Err(InputError::NoFileName)
        ));
    }

    /// 08g Codex r1a 6 (Linux, `O_PATH`): a known file in a search-only parent the user owns
    /// is read, its checks unchanged.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn trusted_calibration_in_search_only_parent() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        let dir = private_dir();
        let target = file(dir.path(), 0o600);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o100)).unwrap();
        let read = read_trusted_bytes(&target, 64);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(read.unwrap(), b"{}");
    }
}

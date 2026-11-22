//! Bounded input files (D53 a): a regular file (symlinks followed), at most `cap` bytes, UTF-8.
//! The open never blocks (a FIFO without a writer is refused, not waited on), the type check is
//! on the opened handle, and no file is read beyond `cap + 1` bytes.

use std::fmt;
use std::fs::File;
use std::io::{self, Read as _};
use std::os::unix::fs::FileTypeExt as _;
use std::path::Path;

use arc_build::display_safe;
use rustix::fs::{Mode, OFlags};

/// Why an input file was refused. `Display` escapes the I/O error text.
#[derive(Debug)]
#[non_exhaustive]
pub enum InputError {
    /// The file could not be opened.
    Open(io::Error),
    /// It is not a regular file (the kind it is).
    NotRegular(&'static str),
    /// It holds more than `cap` bytes.
    TooLarge {
        /// The cap in bytes.
        cap: usize,
    },
    /// Reading it failed.
    Read(io::Error),
    /// It is not UTF-8.
    NotUtf8,
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(e) => write!(f, "cannot open it: {}", display_safe(&e.to_string())),
            Self::NotRegular(kind) => write!(f, "it is a {kind}, not a regular file"),
            Self::TooLarge { cap } => write!(f, "it is larger than its cap of {cap} bytes"),
            Self::Read(e) => write!(f, "reading it failed: {}", display_safe(&e.to_string())),
            Self::NotUtf8 => f.write_str("it is not valid UTF-8"),
        }
    }
}

impl std::error::Error for InputError {}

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

/// The text of the regular file at `path`, at most `cap` bytes, read as is (no trimming).
///
/// # Errors
/// [`InputError`]: not openable, not a regular file, over `cap`, a read error, not UTF-8.
pub fn read_bounded(path: &Path, cap: usize) -> Result<String, InputError> {
    // O_NONBLOCK: opening a FIFO without a writer returns at once (and is then refused);
    // O_NOCTTY: a terminal never becomes the controlling one.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let fd =
        rustix::fs::open(path, flags, Mode::empty()).map_err(|e| InputError::Open(e.into()))?;
    let file = File::from(fd);
    let file_type = file.metadata().map_err(InputError::Read)?.file_type();
    if !file_type.is_file() {
        return Err(InputError::NotRegular(kind(file_type)));
    }
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(InputError::Read)?;
    if bytes.len() > cap {
        return Err(InputError::TooLarge { cap });
    }
    String::from_utf8(bytes).map_err(|_| InputError::NotUtf8)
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

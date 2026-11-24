//! A read with a byte cap for the workspace crates that read a file into memory; here because
//! `arc-embed` is the lowest crate they all depend on. Opening and checking the file, decoding
//! and error texts stay with each caller.
//!
//! Also the crate's own bounded, non-blocking, no-follow file reader ([`read_regular`]), shared
//! by the model loader (D59), the checksum parser and the recorded embeddings (D63 e); it is
//! outside the `gemma` feature so that the recorded embedder works without candle (D63 h).

use std::fs::{File, Metadata};
use std::io::Read;
use std::path::Path;

use crate::embedder::ModelFileProblem;

/// [`read_capped`] refused the input: it is over the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{size} bytes is over the cap")]
pub struct OverCap {
    /// The size seen: the declared length when that is over the cap, else the bytes read
    /// (at most the cap + 1).
    pub size: u64,
}

/// Reads `reader` to its end, refusing more than `cap` bytes: a `declared` length (a file's
/// metadata) over `cap` without reading, else after reading at most `cap + 1` bytes. The outer
/// error is the reader's.
pub fn read_capped(
    reader: impl Read,
    cap: u64,
    declared: Option<u64>,
) -> std::io::Result<Result<Vec<u8>, OverCap>> {
    if let Some(size) = declared.filter(|&d| d > cap) {
        return Ok(Err(OverCap { size }));
    }
    // Within the cap here, so the declared length bounds the allocation.
    let mut bytes = Vec::with_capacity(declared.and_then(|d| usize::try_from(d).ok()).unwrap_or(0));
    reader.take(cap.saturating_add(1)).read_to_end(&mut bytes)?;
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    Ok(if size > cap {
        Err(OverCap { size })
    } else {
        Ok(bytes)
    })
}

/// Opens `path` for reading without blocking (`O_NONBLOCK`, so a FIFO opens at once) and,
/// unless `follow`, without following a final symlink (`O_NOFOLLOW`), then checks through
/// the handle that it is a regular file (D33 notes; M2-triage m4).
#[cfg(unix)]
#[cfg_attr(
    not(feature = "gemma"),
    allow(
        dead_code,
        reason = "the model loader and the checksum file use it (gemma)"
    )
)]
pub(crate) fn open_regular(
    path: &Path,
    follow: bool,
) -> Result<(File, Metadata), ModelFileProblem> {
    open_regular_at(rustix::fs::CWD, path, follow)
}

/// [`open_regular`] relative to the directory `dir` (the records directory held open, D63 e).
#[cfg(unix)]
pub(crate) fn open_regular_at(
    dir: impl std::os::fd::AsFd,
    path: &Path,
    follow: bool,
) -> Result<(File, Metadata), ModelFileProblem> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    let mut flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }
    let fd = rustix::fs::openat(dir, path, flags, Mode::empty()).map_err(|e| match e {
        Errno::NOENT => ModelFileProblem::Missing,
        // `O_NOFOLLOW` on a symlink: ELOOP (Linux, macOS), EMLINK (FreeBSD).
        Errno::LOOP | Errno::MLINK if !follow => ModelFileProblem::Symlink,
        e => ModelFileProblem::Io(e.to_string()),
    })?;
    let file = File::from(fd);
    let meta = file
        .metadata()
        .map_err(|e| ModelFileProblem::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(ModelFileProblem::NotRegular);
    }
    Ok((file, meta))
}

/// Non-Unix fallback: refuses a symlink (unless `follow`) and a non-regular file; Windows has
/// no FIFOs that `File::open` would block on.
#[cfg(not(unix))]
#[cfg_attr(
    not(feature = "gemma"),
    allow(
        dead_code,
        reason = "the model loader and the checksum file use it (gemma)"
    )
)]
pub(crate) fn open_regular(
    path: &Path,
    follow: bool,
) -> Result<(File, Metadata), ModelFileProblem> {
    let link = std::fs::symlink_metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ModelFileProblem::Missing,
        _ => ModelFileProblem::Io(e.to_string()),
    })?;
    if !follow && link.file_type().is_symlink() {
        return Err(ModelFileProblem::Symlink);
    }
    let file = File::open(path).map_err(|e| ModelFileProblem::Io(e.to_string()))?;
    let meta = file
        .metadata()
        .map_err(|e| ModelFileProblem::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(ModelFileProblem::NotRegular);
    }
    Ok((file, meta))
}

/// Opens `path` once ([`open_regular`]) and reads it whole from that handle, refusing more
/// than `max_bytes`. (Without `gemma` on Unix only the tests use it: the records are read
/// relative to their open directory.)
#[cfg_attr(
    all(unix, not(feature = "gemma")),
    allow(
        dead_code,
        reason = "the model loader and the checksum file use it (gemma)"
    )
)]
pub(crate) fn read_regular(
    path: &Path,
    max_bytes: u64,
    follow: bool,
) -> Result<Vec<u8>, ModelFileProblem> {
    let (file, meta) = open_regular(path, follow)?;
    read_open(file, &meta, max_bytes)
}

/// Reads an opened regular file whole, refusing more than `max_bytes`.
pub(crate) fn read_open(
    file: File,
    meta: &Metadata,
    max_bytes: u64,
) -> Result<Vec<u8>, ModelFileProblem> {
    read_capped(file, max_bytes, Some(meta.len()))
        .map_err(|e| ModelFileProblem::Io(e.to_string()))?
        .map_err(|OverCap { size }| ModelFileProblem::TooLarge {
            size,
            max: max_bytes,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader that fails the test if it is read at all.
    struct Unread;

    impl Read for Unread {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("read although the declared size is over the cap")
        }
    }

    /// A reader that counts the bytes it hands out (an endless stream of 7s).
    struct Counted(u64);

    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            buf.fill(7);
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
    }

    /// A declared length within the cap sizes the buffer up front: it ends below twice the
    /// length, where growing an empty buffer by doubling would land (2048 for 1000 bytes).
    #[test]
    fn declared_length_preallocates() {
        let bytes = read_capped(&[7u8; 1000][..], 4096, Some(1000))
            .unwrap()
            .unwrap();
        assert_eq!(bytes.len(), 1000);
        assert!(bytes.capacity() < 2 * 1000, "{}", bytes.capacity());
    }

    #[test]
    fn exact_fit_is_read_whole() {
        let ok = |declared| {
            read_capped(&[7u8; 100][..], 100, declared)
                .unwrap()
                .unwrap()
        };
        assert_eq!(ok(Some(100)), vec![7u8; 100]);
        assert_eq!(ok(None), vec![7u8; 100]);
        assert_eq!(
            read_capped(&[][..], 0, Some(0)).unwrap().unwrap(),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn declared_over_the_cap_is_refused_without_reading() {
        assert_eq!(
            read_capped(Unread, 100, Some(101)).unwrap(),
            Err(OverCap { size: 101 })
        );
        assert_eq!(
            read_capped(Unread, 0, Some(u64::MAX)).unwrap(),
            Err(OverCap { size: u64::MAX })
        );
    }

    /// An input that grows past the cap (declared within it, or not declared) is cut at
    /// `cap + 1` bytes read and refused with that size.
    #[test]
    fn growth_past_the_cap_is_refused_at_cap_plus_one() {
        for declared in [Some(10), Some(100), None] {
            let mut endless = Counted(0);
            assert_eq!(
                read_capped(&mut endless, 100, declared).unwrap(),
                Err(OverCap { size: 101 }),
                "{declared:?}"
            );
            assert_eq!(
                endless.0, 101,
                "{declared:?}: at most cap + 1 bytes are read"
            );
        }
        assert_eq!(
            read_capped(&[7u8; 101][..], 100, None).unwrap(),
            Err(OverCap { size: 101 })
        );
    }

    #[test]
    fn a_read_error_is_the_outer_error() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("boom"))
            }
        }
        let e = read_capped(Failing, 100, Some(1)).unwrap_err();
        assert_eq!(e.to_string(), "boom");
    }

    #[test]
    fn regular_reads_are_capped() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let f = dir.join("f");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(read_regular(&f, 3, false).unwrap(), b"abc");
        assert_eq!(
            read_regular(&f, 2, false).unwrap_err(),
            ModelFileProblem::TooLarge { size: 3, max: 2 }
        );
        assert_eq!(
            read_regular(dir, 100, false).unwrap_err(),
            ModelFileProblem::NotRegular
        );
        assert_eq!(
            read_regular(&dir.join("absent"), 100, false).unwrap_err(),
            ModelFileProblem::Missing
        );
    }

    /// Tests r1 nit: the handle `open_regular` returns is close-on-exec.
    #[cfg(unix)]
    #[test]
    fn open_regular_sets_cloexec() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("f");
        std::fs::write(&f, b"abc").unwrap();
        let (file, _) = open_regular(&f, false).unwrap();
        let flags = rustix::io::fcntl_getfd(&file).unwrap();
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC), "{flags:?}");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_refused_unless_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("real"), b"abc").unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        assert_eq!(
            read_regular(&dir.join("link"), 100, false).unwrap_err(),
            ModelFileProblem::Symlink
        );
        assert_eq!(read_regular(&dir.join("link"), 100, true).unwrap(), b"abc");
    }
}

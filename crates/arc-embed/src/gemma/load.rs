//! Verified loading of the EmbeddingGemma model directory (D3 notes, D33 notes, D59): pinned
//! SHA-256 digests for every file the backend reads, a flat directory with nothing else in it,
//! and each file opened once (non-blocking, no symlinks), checked to be a regular file within
//! the size cap through that handle, read whole and hashed, so the bytes that were hashed are
//! the bytes that get parsed. Nothing is parsed until every file has passed.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs::{File, Metadata};
use std::path::{Component, Path};

use sha2::{Digest, Sha256};

use super::MODEL_FILES;
use crate::embedder::{EmbedError, ModelFileProblem};

/// Largest checksum file [`super::GemmaConfig::with_checksum_file`] reads (1 MiB); the shipped
/// one is under 2 KiB (M4/12 residual, spec M5/01 A6).
pub const CHECKSUM_FILE_MAX_BYTES: u64 = 1 << 20;

/// A backend error message that keeps the underlying error as its source.
#[derive(Debug)]
struct Context {
    message: String,
    source: Option<Box<dyn Error + Send + Sync>>,
}

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for Context {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.as_deref().map(|e| e as &(dyn Error + 'static))
    }
}

/// [`EmbedError::Backend`] with a message and the real error as its source.
pub(super) fn backend_err(
    message: impl Into<String>,
    source: impl Into<Box<dyn Error + Send + Sync>>,
) -> EmbedError {
    EmbedError::Backend(Box::new(Context {
        message: message.into(),
        source: Some(source.into()),
    }))
}

/// [`EmbedError::ModelFile`] for `file`.
pub(super) fn file_err(file: &str, problem: ModelFileProblem) -> EmbedError {
    EmbedError::ModelFile {
        file: file.to_owned(),
        problem,
    }
}

/// Lowercase-hex SHA-256 of `bytes`.
pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    Sha256::digest(bytes)
        .iter()
        .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 0xf)]])
        .map(char::from)
        .collect()
}

/// Validates a pinned digest (64 hex digits) and returns it lowercased.
pub(super) fn parse_digest(hex: &str) -> Result<String, String> {
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(hex.to_ascii_lowercase())
    } else {
        Err("digest is not 64 hex digits (unfilled placeholder?)".to_owned())
    }
}

/// Checks that `file` is exactly one normal path component (no `/`, `\`, `..`, `.`,
/// root or prefix), i.e. a plain name inside the model directory.
pub(super) fn check_file_name(file: &str) -> Result<(), String> {
    let mut parts = Path::new(file).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) if !file.contains(['/', '\\']) => Ok(()),
        _ => Err(format!(
            "{file:?} must be a plain file name inside the model directory"
        )),
    }
}

/// Opens `path` for reading without blocking (`O_NONBLOCK`, so a FIFO opens at once) and,
/// unless `follow`, without following a final symlink (`O_NOFOLLOW`), then checks through
/// the handle that it is a regular file (D33 notes; M2-triage m4).
#[cfg(unix)]
fn open_regular(path: &Path, follow: bool) -> Result<(File, Metadata), ModelFileProblem> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    let mut flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }
    let fd = rustix::fs::open(path, flags, Mode::empty()).map_err(|e| match e {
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
fn open_regular(path: &Path, follow: bool) -> Result<(File, Metadata), ModelFileProblem> {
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
/// than `max_bytes`.
pub(super) fn read_regular(
    path: &Path,
    max_bytes: u64,
    follow: bool,
) -> Result<Vec<u8>, ModelFileProblem> {
    let (file, meta) = open_regular(path, follow)?;
    crate::read_capped(file, max_bytes, Some(meta.len()))
        .map_err(|e| ModelFileProblem::Io(e.to_string()))?
        .map_err(|crate::OverCap { size }| ModelFileProblem::TooLarge {
            size,
            max: max_bytes,
        })
}

/// The pinned files of a model directory, read into memory and verified, by file name
/// (every name of [`MODEL_FILES`]).
#[derive(Debug)]
pub(super) struct ModelFiles {
    files: BTreeMap<&'static str, Vec<u8>>,
}

impl ModelFiles {
    /// Takes the verified bytes of `name` out (empty if already taken).
    pub(super) fn take(&mut self, name: &str) -> Vec<u8> {
        self.files
            .get_mut(name)
            .map_or_else(Vec::new, std::mem::take)
    }
}

/// Refuses every entry of `dir` other than the model files: a regular file that is not a model
/// file (`*.part` downloads in progress excepted) and any subdirectory, symlink or special file.
/// Entries named like a model file are checked when they are opened.
fn check_entries(dir: &Path, sha256: &BTreeMap<String, String>) -> Result<(), EmbedError> {
    let shown = dir.display();
    let entries =
        std::fs::read_dir(dir).map_err(|e| backend_err(format!("cannot list {shown}"), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| backend_err(format!("cannot list {shown}"), e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if MODEL_FILES.contains(&name.as_str()) {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|e| file_err(&name, ModelFileProblem::Io(e.to_string())))?;
        if !file_type.is_file() {
            return Err(file_err(&name, ModelFileProblem::UnexpectedEntry));
        }
        let partial = Path::new(&name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("part"));
        if partial {
            continue;
        }
        let problem = if sha256.contains_key(&name) {
            // Pinned, but the backend never reads it: it does not belong here either.
            ModelFileProblem::UnexpectedEntry
        } else {
            ModelFileProblem::Unpinned
        };
        return Err(file_err(&name, problem));
    }
    Ok(())
}

/// Checks that every model file is pinned and `dir` holds nothing else, then reads every model
/// file once, each within `max_file_bytes`, and checks its digest; all before anything is
/// parsed.
pub(super) fn read_model_dir(
    dir: &Path,
    sha256: &BTreeMap<String, String>,
    max_file_bytes: u64,
) -> Result<ModelFiles, EmbedError> {
    for name in MODEL_FILES {
        if !sha256.contains_key(name) {
            return Err(file_err(name, ModelFileProblem::MissingPin));
        }
    }
    let shown = dir.display();
    let meta = std::fs::metadata(dir)
        .map_err(|e| backend_err(format!("model directory not found: {shown}"), e))?;
    if !meta.is_dir() {
        return Err(EmbedError::backend(format!(
            "model path is not a directory: {shown}"
        )));
    }
    check_entries(dir, sha256)?;

    let mut files = BTreeMap::new();
    for name in MODEL_FILES {
        let want = sha256
            .get(name)
            .ok_or_else(|| file_err(name, ModelFileProblem::MissingPin))?;
        let bytes =
            read_regular(&dir.join(name), max_file_bytes, false).map_err(|p| file_err(name, p))?;
        let got = sha256_hex(&bytes);
        if &got != want {
            return Err(file_err(
                name,
                ModelFileProblem::DigestMismatch {
                    expected: want.clone(),
                    got,
                },
            ));
        }
        files.insert(name, bytes);
    }
    Ok(ModelFiles { files })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_reads_are_capped() {
        let tmp = super::super::tests::temp_dir();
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

    #[cfg(unix)]
    #[test]
    fn symlinks_are_refused_unless_followed() {
        let tmp = super::super::tests::temp_dir();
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

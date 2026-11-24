//! Verified loading of the EmbeddingGemma model directory (D3 notes, D33 notes, D59): pinned
//! SHA-256 digests for every file the backend reads, a flat directory with nothing else in it,
//! and each file opened once (non-blocking, no symlinks), checked to be a regular file within
//! the size cap through that handle, read whole and hashed, so the bytes that were hashed are
//! the bytes that get parsed. Nothing is parsed until every file has passed.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::path::Path;

use super::MODEL_FILES;
use crate::embedder::{EmbedError, ModelFileProblem};

/// Largest checksum file [`super::GemmaConfig::with_checksum_file`] reads (1 MiB); the shipped
/// one is under 2 KiB (M4/12 residual, spec M5/01 A6).
pub const CHECKSUM_FILE_MAX_BYTES: u64 = 1 << 20;

/// Most entries of a model directory the loader inspects (D63 i, amending D59): a directory with
/// more is refused, so one full of `*.part` files cannot stall setup. The eight model files and
/// a few downloads in progress fit well within it.
pub const MAX_MODEL_DIR_ENTRIES: usize = 64;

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

pub(super) use crate::capped::read_regular;
pub(super) use crate::pins::{check_file_name, parse_digest, sha256_hex};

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
/// file (`*.part` downloads in progress excepted) and any subdirectory, symlink or special file;
/// and a directory of more than [`MAX_MODEL_DIR_ENTRIES`] entries, after inspecting that many.
/// Entries named like a model file are checked when they are opened.
fn check_entries(dir: &Path, sha256: &BTreeMap<String, String>) -> Result<(), EmbedError> {
    let shown = dir.display();
    let entries =
        std::fs::read_dir(dir).map_err(|e| backend_err(format!("cannot list {shown}"), e))?;
    for (seen, entry) in entries.enumerate() {
        if seen >= MAX_MODEL_DIR_ENTRIES {
            return Err(EmbedError::backend(format!(
                "model directory {:?} has more than {MAX_MODEL_DIR_ENTRIES} entries",
                shown.to_string()
            )));
        }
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

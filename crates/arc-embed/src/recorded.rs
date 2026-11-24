//! Recorded real embeddings (D63 e, f): replay without the weights, and recording while a real
//! embedder runs.
//!
//! A records directory holds the vectors of **one** [`EmbeddingProfile`]: one file per distinct
//! embedded text, named by [`record_file_name`] (a SHA-256 of a domain tag and the
//! length-prefixed text). A record holds a format tag and version, the profile id, the text's
//! byte length, the dimension and the vector as the hex of its little-endian f32 bytes; never
//! the text (a guest `load` query or description could carry a secret), so every record fits
//! [`RECORD_MAX_BYTES`] whatever the text.
//!
//! [`RecordedEmbedder`] replays exactly the recorded bits, in caller order (duplicates
//! included), so replayed scores are the same on every machine. [`RecordingEmbedder`] records
//! the first vector computed for a text and afterwards always returns the recorded one, so a
//! recording run and a later replay see the same vectors, whatever the batch shapes (D21's
//! sub-batching changes low bits). Neither ever falls back to computing (replay) or to a fake.
//!
//! Trust: whoever can write a records directory decides which description `do`/`load` resolve
//! to in a replayed build, as whoever can write the LLM fixtures next to it decides the replies;
//! the committed records are trusted because they are reviewed and regenerable. Every file is
//! still read bounded, non-blocking, without following symlinks, regular files only.
//!
//! The paper has no replay (§2.1, §3.4 name only the model); all of this is D63.

use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::capped::read_regular;
use crate::embedder::{EmbedError, Embedder, Embedding, ModelFileProblem};
use crate::profile::{EmbeddingProfile, ProfileId};

/// Format tag of a record file.
pub const RECORD_FORMAT: &str = "arc-embedding-record";

/// Version of the record format.
pub const RECORD_VERSION: u32 = 1;

/// Largest record file read (8 KiB): the metadata plus the largest profile's vector
/// (768 × 8 hex digits = 6144 bytes). Records hold no text, so this is fixed (D63 e).
pub const RECORD_MAX_BYTES: u64 = 8192;

/// Domain tag of a record key, so a record name is never the plain SHA-256 of some other text.
const KEY_DOMAIN: &[u8] = b"arc-embedding-record-key/1\0";

/// The key of `text`'s record: the lowercase hex SHA-256 of [`KEY_DOMAIN`], the text's byte
/// length as a little-endian u64, and the text's exact bytes.
pub fn record_key(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(KEY_DOMAIN);
    hasher.update(u64::try_from(text.len()).unwrap_or(u64::MAX).to_le_bytes());
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

/// The file name of `text`'s record: its [`record_key`] and `.json`.
pub fn record_file_name(text: &str) -> String {
    format!("{}.json", record_key(text))
}

/// A record file (D63 e). Unknown and missing fields are refused.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: String,
    version: u32,
    profile: String,
    text_bytes: u64,
    dim: usize,
    vector: String,
}

/// What is wrong with a records directory.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DirProblem {
    /// It does not exist.
    #[error("missing")]
    Missing,
    /// It is a symlink.
    #[error("is a symlink")]
    Symlink,
    /// It is not a directory.
    #[error("not a directory")]
    NotADirectory,
    /// Inspecting it failed.
    #[error("cannot inspect: {0}")]
    Io(String),
}

/// What is wrong with the contents of a record file.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RecordProblem {
    /// Not a record: not JSON, an unknown or missing field, a wrong type (the parser's message,
    /// escaped).
    #[error("cannot parse: {0:?}")]
    Parse(String),
    /// Another format tag or version.
    #[error(
        "format {format:?} version {version}, expected {RECORD_FORMAT:?} version {RECORD_VERSION}"
    )]
    Format {
        /// The tag found.
        format: String,
        /// The version found.
        version: u32,
    },
    /// The record is of a text of another byte length (a renamed or copied file).
    #[error("records a text of {got} bytes, the text has {expected}")]
    TextLength {
        /// The text's byte length.
        expected: usize,
        /// The length in the record.
        got: u64,
    },
    /// The dimension is not the profile's.
    #[error("dimension {got}, the profile's is {expected}")]
    Dimension {
        /// The profile's dimension.
        expected: usize,
        /// The record's.
        got: usize,
    },
    /// The vector does not have `dim × 8` hex digits.
    #[error("vector has {got} hex digits, expected {expected}")]
    VectorLength {
        /// `dim × 8`.
        expected: usize,
        /// The digits found.
        got: usize,
    },
    /// The vector is not hex.
    #[error("vector is not hex")]
    Hex,
    /// A component is NaN or infinite.
    #[error("a component is not finite")]
    NonFinite,
    /// The vector is not unit length within D49's tolerance.
    #[error("not unit length (self-dot {self_dot})")]
    NotUnit {
        /// The self-dot, accumulated in f64.
        self_dot: f64,
    },
}

/// Why a recorded embedding could not be replayed or recorded (D63 e, f). Messages name files
/// (escaped), keys and byte lengths, never an embedded text.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RecordError {
    /// The records directory is missing, a symlink, not a directory, or cannot be inspected.
    #[error("embeddings directory {dir:?}: {problem}")]
    Directory {
        /// The directory, as given.
        dir: String,
        /// What is wrong with it.
        problem: DirProblem,
    },
    /// No record for a text (replay only).
    #[error("no recorded embedding with key {key} (for a text of {text_bytes} bytes)")]
    Missing {
        /// The text's [`record_key`].
        key: String,
        /// The text's byte length.
        text_bytes: usize,
    },
    /// A record of another embedding profile: the directory belongs to another embedder or
    /// setting (not a miss).
    #[error("record {file:?} is of embedding profile {found}, this embedder's is {expected}")]
    ProfileMismatch {
        /// The record file.
        file: String,
        /// This embedder's profile id.
        expected: String,
        /// The record's profile id (as found, escaped in the message).
        found: String,
    },
    /// The entry at a record's name cannot be read as a record: a symlink, FIFO, directory or
    /// other non-regular entry, over [`RECORD_MAX_BYTES`], or unreadable.
    #[error("record {file:?}: {problem}")]
    File {
        /// The record file.
        file: String,
        /// What is wrong with it.
        problem: ModelFileProblem,
    },
    /// The record's contents are refused.
    #[error("record {file:?} is invalid: {problem}")]
    Invalid {
        /// The record file.
        file: String,
        /// What is wrong with it.
        problem: RecordProblem,
    },
    /// More texts than the profile's `max_batch`, refused before anything is read, as the live
    /// embedder refuses them.
    #[error("batch of {got} texts exceeds the profile's max_batch {max}")]
    BatchTooLarge {
        /// The texts asked for.
        got: usize,
        /// The profile's limit.
        max: usize,
    },
    /// Writing a record failed.
    #[error("cannot write record {file:?}: {message}")]
    Write {
        /// The record file.
        file: String,
        /// The I/O error.
        message: String,
    },
}

/// Where and under which profile records are read and written.
#[derive(Debug, Clone)]
struct Records {
    dir: PathBuf,
    profile: ProfileId,
    dim: usize,
    max_batch: usize,
}

impl Records {
    /// Checks that `dir` is a directory and not a symlink.
    fn open(dir: PathBuf, profile: &EmbeddingProfile) -> Result<Self, RecordError> {
        let problem = match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.file_type().is_symlink() => Some(DirProblem::Symlink),
            Ok(m) if !m.is_dir() => Some(DirProblem::NotADirectory),
            Ok(_) => None,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(DirProblem::Missing),
            Err(e) => Some(DirProblem::Io(e.to_string())),
        };
        if let Some(problem) = problem {
            return Err(RecordError::Directory {
                dir: dir.display().to_string(),
                problem,
            });
        }
        Ok(Self {
            dir,
            profile: profile.id(),
            dim: profile.dim,
            max_batch: profile.max_batch,
        })
    }

    fn check_batch(&self, got: usize) -> Result<(), RecordError> {
        if got > self.max_batch {
            return Err(RecordError::BatchTooLarge {
                got,
                max: self.max_batch,
            });
        }
        Ok(())
    }

    fn path(&self, text: &str) -> PathBuf {
        self.dir.join(record_file_name(text))
    }

    /// The record of `text`, checked; `None` if there is no entry at its name.
    fn read(&self, text: &str) -> Result<Option<Embedding>, RecordError> {
        let path = self.path(text);
        let file = || path.display().to_string();
        let bytes = match read_regular(&path, RECORD_MAX_BYTES, false) {
            Ok(bytes) => bytes,
            Err(ModelFileProblem::Missing) => return Ok(None),
            Err(problem) => {
                return Err(RecordError::File {
                    file: file(),
                    problem,
                });
            }
        };
        self.parse(&bytes, text.len())
            .map(Some)
            .map_err(|e| match e {
                Parsed::Invalid(problem) => RecordError::Invalid {
                    file: file(),
                    problem,
                },
                Parsed::Profile(found) => RecordError::ProfileMismatch {
                    file: file(),
                    expected: self.profile.to_string(),
                    found,
                },
            })
    }

    /// Checks a record's bytes for a text of `text_bytes` bytes, in this order: parse, format,
    /// profile, text length, dimension, vector length, hex, finite, unit.
    fn parse(&self, bytes: &[u8], text_bytes: usize) -> Result<Embedding, Parsed> {
        let invalid = Parsed::Invalid;
        let record: Record = serde_json::from_slice(bytes)
            .map_err(|e| invalid(RecordProblem::Parse(e.to_string())))?;
        if record.format != RECORD_FORMAT || record.version != RECORD_VERSION {
            return Err(invalid(RecordProblem::Format {
                format: record.format,
                version: record.version,
            }));
        }
        if record.profile != self.profile.as_str() {
            return Err(Parsed::Profile(record.profile));
        }
        if u64::try_from(text_bytes).ok() != Some(record.text_bytes) {
            return Err(invalid(RecordProblem::TextLength {
                expected: text_bytes,
                got: record.text_bytes,
            }));
        }
        if record.dim != self.dim {
            return Err(invalid(RecordProblem::Dimension {
                expected: self.dim,
                got: record.dim,
            }));
        }
        let expected = self.dim.saturating_mul(8);
        if record.vector.len() != expected {
            return Err(invalid(RecordProblem::VectorLength {
                expected,
                got: record.vector.len(),
            }));
        }
        let raw = hex::decode(&record.vector).map_err(|_| invalid(RecordProblem::Hex))?;
        let values: Vec<f32> = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        Embedding::from_unit(values).map_err(|e| {
            invalid(match e {
                EmbedError::NotUnit { self_dot } => RecordProblem::NotUnit { self_dot },
                EmbedError::EmptyVector => RecordProblem::Dimension {
                    expected: self.dim,
                    got: 0,
                },
                _ => RecordProblem::NonFinite,
            })
        })
    }

    /// Records `vector` for `text` unless a record appeared at its name meanwhile; returns the
    /// vector now recorded (the existing one in that case, read with every check). The file is
    /// written whole under a temporary name, synced, then published with a no-clobber rename,
    /// so a crash leaves no half file under a record's name and nothing is ever replaced.
    fn write(&self, text: &str, vector: Embedding) -> Result<Embedding, RecordError> {
        let path = self.path(text);
        let failed = |e: std::io::Error| RecordError::Write {
            file: path.display().to_string(),
            message: e.to_string(),
        };
        let record = Record {
            format: RECORD_FORMAT.to_owned(),
            version: RECORD_VERSION,
            profile: self.profile.to_string(),
            text_bytes: u64::try_from(text.len()).unwrap_or(u64::MAX),
            dim: vector.dim(),
            vector: hex::encode(
                vector
                    .as_slice()
                    .iter()
                    .flat_map(|x| x.to_le_bytes())
                    .collect::<Vec<u8>>(),
            ),
        };
        let mut bytes = serde_json::to_vec(&record).map_err(|e| failed(e.into()))?;
        bytes.push(b'\n');
        let mut tmp = tempfile::Builder::new()
            .prefix(".record-")
            .suffix(".tmp")
            .tempfile_in(&self.dir)
            .map_err(failed)?;
        tmp.write_all(&bytes).map_err(failed)?;
        tmp.as_file().sync_all().map_err(failed)?;
        match tmp.persist_noclobber(&path) {
            Ok(_) => Ok(vector),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                // Recorded meanwhile (another thread or process): that record wins, as any
                // existing record does.
                self.read(text)?.ok_or_else(|| failed(e.error))
            }
            Err(e) => Err(failed(e.error)),
        }
    }
}

/// [`Records::parse`] refusals before the file name is attached.
enum Parsed {
    Invalid(RecordProblem),
    Profile(String),
}

/// Replays recorded vectors (D63 e): for each text, exactly the recorded bits, in caller order.
/// A text with no record is an error ([`RecordError::Missing`]); nothing is ever computed.
#[derive(Debug, Clone)]
pub struct RecordedEmbedder {
    records: Records,
}

impl RecordedEmbedder {
    /// Replays the records in `dir` made under `profile` (its id, dimension and `max_batch`).
    ///
    /// # Errors
    /// [`RecordError::Directory`] (as [`EmbedError::Record`]) if `dir` is missing, a symlink or
    /// not a directory.
    pub fn open(dir: impl Into<PathBuf>, profile: &EmbeddingProfile) -> Result<Self, EmbedError> {
        Ok(Self {
            records: Records::open(dir.into(), profile)?,
        })
    }

    /// The id of the profile the records must have.
    pub fn profile_id(&self) -> &ProfileId {
        &self.records.profile
    }

    /// The records directory.
    pub fn dir(&self) -> &Path {
        &self.records.dir
    }
}

impl Embedder for RecordedEmbedder {
    fn dim(&self) -> usize {
        self.records.dim
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        self.records.check_batch(texts.len())?;
        let mut seen: HashMap<&str, Embedding> = HashMap::new();
        let mut out = Vec::with_capacity(texts.len());
        for &text in texts {
            if let Some(e) = seen.get(text) {
                out.push(e.clone());
                continue;
            }
            let e = self
                .records
                .read(text)?
                .ok_or_else(|| RecordError::Missing {
                    key: record_key(text),
                    text_bytes: text.len(),
                })?;
            seen.insert(text, e.clone());
            out.push(e);
        }
        Ok(out)
    }
}

/// Records the vectors an inner (real) embedder computes (D63 f). A text that already has a
/// record in the directory, from earlier in this run or from before, gets the recorded vector,
/// not a fresh one; a text without one gets the inner vector unchanged, which is recorded first.
pub struct RecordingEmbedder {
    inner: Arc<dyn Embedder>,
    records: Records,
}

impl fmt::Debug for RecordingEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordingEmbedder")
            .field("inner", &self.inner)
            .field("records", &self.records)
            .finish()
    }
}

impl RecordingEmbedder {
    /// Records `inner`'s vectors into `dir` under `profile`, which must describe `inner` (the
    /// caller pairs them, e.g. `GemmaEmbedder::profile`). Existing records are read with the
    /// replay checks; a record of another profile is an error.
    ///
    /// # Errors
    /// [`RecordError::Directory`] if `dir` is missing, a symlink or not a directory;
    /// [`EmbedError::DimensionMismatch`] if `inner`'s dimension is not the profile's.
    pub fn new(
        inner: Arc<dyn Embedder>,
        profile: &EmbeddingProfile,
        dir: impl Into<PathBuf>,
    ) -> Result<Self, EmbedError> {
        if inner.dim() != profile.dim {
            return Err(EmbedError::DimensionMismatch {
                expected: profile.dim,
                got: inner.dim(),
            });
        }
        Ok(Self {
            inner,
            records: Records::open(dir.into(), profile)?,
        })
    }

    /// The id of the profile records are made with.
    pub fn profile_id(&self) -> &ProfileId {
        &self.records.profile
    }
}

impl Embedder for RecordingEmbedder {
    fn dim(&self) -> usize {
        self.records.dim
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        self.records.check_batch(texts.len())?;
        let mut known: HashMap<&str, Embedding> = HashMap::new();
        let mut fresh: Vec<&str> = Vec::new();
        for &text in texts {
            if known.contains_key(text) || fresh.contains(&text) {
                continue;
            }
            match self.records.read(text)? {
                Some(e) => {
                    known.insert(text, e);
                }
                None => fresh.push(text),
            }
        }
        if !fresh.is_empty() {
            let computed = self.inner.embed(&fresh)?;
            if computed.len() != fresh.len() {
                return Err(EmbedError::BadOutputCount {
                    expected: fresh.len(),
                    got: computed.len(),
                });
            }
            for (text, vector) in fresh.into_iter().zip(computed) {
                if vector.dim() != self.records.dim {
                    return Err(EmbedError::DimensionMismatch {
                        expected: self.records.dim,
                        got: vector.dim(),
                    });
                }
                known.insert(text, self.records.write(text, vector)?);
            }
        }
        texts
            .iter()
            .map(|t| {
                known.get(t).cloned().ok_or(EmbedError::BadOutputCount {
                    expected: texts.len(),
                    got: known.len(),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;

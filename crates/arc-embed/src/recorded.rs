//! Recorded real embeddings (D63 e, f): replay without the weights, and recording while a real
//! embedder runs.
//!
//! A records directory belongs to **one** [`EmbeddingProfile`]: its [`PROFILE_MARKER`] file names
//! the profile id (written by the first recorder, checked by every later recorder and replayer),
//! and every record names it again. One file per distinct embedded text, named by
//! [`record_file_name`] (a SHA-256 of a domain tag and the length-prefixed text). A record is a
//! JSON object holding a format tag and version, the profile id, the text's key and byte length,
//! the dimension and the vector as the hex of its little-endian f32 bytes; never the text, so
//! every record fits [`RECORD_MAX_BYTES`] whatever the text.
//!
//! Records are **not secret-free**: the name is an unsalted hash of the text (a guessable secret
//! can be confirmed offline) and an embedding can be partly inverted to its text. Record only
//! runs over test inputs meant to be committed (D63 f).
//!
//! [`RecordedEmbedder`] replays exactly the recorded bits, in caller order (duplicates
//! included), so replayed scores are the same on every machine. [`RecordingEmbedder`] records
//! the first vector computed for a text and afterwards always returns the recorded one, so a
//! recording run and a later replay see the same vectors, whatever the batch shapes (D21's
//! sub-batching changes low bits). Neither ever falls back to computing (replay) or to a fake.
//!
//! Trust: whoever can write a records directory decides which description `do`/`load` resolve
//! to in a replayed build, as whoever can write the LLM fixtures next to it decides the replies;
//! the committed records are trusted because they are reviewed and regenerable. The directory
//! is still held open (no symlink followed, everything relative to that handle), every file is
//! read bounded, non-blocking, without following symlinks, regular single-link files only, and
//! no error echoes file contents.
//!
//! The paper has no replay (§2.1, §3.4 name only the model); all of this is D63.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::embedder::{EmbedError, Embedder, Embedding, ModelFileProblem};
use crate::profile::{EmbeddingProfile, MATRYOSHKA_DIMS, ProfileId, is_sha256_hex};

mod dir;

use dir::RecordDir;

/// Format tag of a record file.
pub const RECORD_FORMAT: &str = "arc-embedding-record";

/// Version of the record format.
pub const RECORD_VERSION: u32 = 1;

/// Largest record file read or written (8 KiB): the metadata plus the largest profile's vector
/// (768 × 8 hex digits = 6144 bytes). Records hold no text, so this is fixed (D63 e).
pub const RECORD_MAX_BYTES: u64 = 8192;

/// The file in a records directory that binds it to one profile: the profile id (64 lowercase
/// hex digits) and a newline.
pub const PROFILE_MARKER: &str = "embedding-profile";

/// Most entries (`.` and `..` not counted) a recorder looks at in a directory without a profile
/// marker, when checking that it holds no records before binding it (D63 f): a larger one is
/// refused with [`DirProblem::TooManyEntries`], so a huge directory cannot stall setup.
pub const MAX_UNBOUND_SCAN_ENTRIES: usize = 4096;

/// Largest profile marker read (it is 65 bytes).
const MARKER_MAX_BYTES: u64 = 128;

/// Domain tag of a record key, so a record name is never the plain SHA-256 of some other text.
const KEY_DOMAIN: &[u8] = b"arc-embedding-record-key/1\0";

/// The key of `text`'s record: the lowercase hex SHA-256 of the domain tag
/// `b"arc-embedding-record-key/1\0"`, the text's byte length as a little-endian u64, and the
/// text's exact bytes.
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

/// A record file (D63 e). Unknown, missing and duplicate fields are refused, and the file must
/// be a JSON object (checked before parsing, since serde would accept a positional array).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: String,
    version: u32,
    profile: String,
    key: String,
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
    /// It cannot be opened or inspected for another reason (no permission, a parent that is not
    /// a directory, ...).
    #[error("cannot open: {0}")]
    Io(String),
    /// A recorder's directory is owned by another user (recording only, D63 f).
    #[error("is owned by another user (uid {owner}); record into a directory you own")]
    NotOwned {
        /// The owner's uid.
        owner: u32,
    },
    /// A recorder's directory is writable by its group or by others, so another user could
    /// plant or swap records (recording only, D63 f).
    #[error(
        "is writable by group or others (mode {mode:o}); record into a directory only you can \
         write (chmod go-w)"
    )]
    SharedWritable {
        /// The permission bits.
        mode: u32,
    },
    /// A recorder's markerless directory has more than [`MAX_UNBOUND_SCAN_ENTRIES`] entries:
    /// it is not checked for unbound records further (D63 f bound).
    #[error("has more than {max} entries; record into an empty directory")]
    TooManyEntries {
        /// The limit.
        max: usize,
    },
    /// The path ends in `..`, which would resolve through a final symlink.
    #[error("ends in `..`; name the directory itself")]
    ParentComponent,
}

/// What is wrong with the contents of a record or marker file. Never quotes the file's contents.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RecordProblem {
    /// Not a JSON object.
    #[error("not a JSON object")]
    NotAnObject,
    /// Not a record: invalid JSON, an unknown, missing or duplicate field, or a wrong type. Only
    /// the kind of error and its position are reported, never what the file says.
    #[error("cannot parse ({category} error at line {line}, column {column})")]
    Parse {
        /// `syntax`, `data`, `eof` or `io` (`serde_json::error::Category`).
        category: &'static str,
        /// 1-based line.
        line: usize,
        /// 1-based column.
        column: usize,
    },
    /// Another format tag or version.
    #[error("not format {RECORD_FORMAT:?} version {RECORD_VERSION}")]
    Format,
    /// The profile id is not 64 lowercase hex digits.
    #[error("the profile id is not 64 lowercase hex digits")]
    ProfileId,
    /// The record's key is not the key of the text asked for (a swapped or copied file).
    #[error("records another text (its key does not match its name)")]
    Key,
    /// The record is of a text of another byte length.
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
/// (escaped), keys, profile ids and byte lengths, never an embedded text or a file's contents.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RecordError {
    /// The records directory is missing, a symlink, not a directory, or cannot be opened.
    #[error("embeddings directory {dir:?}: {problem}")]
    Directory {
        /// The directory, as given.
        dir: String,
        /// What is wrong with it.
        problem: DirProblem,
    },
    /// The profile cannot have records: a dimension outside [`MATRYOSHKA_DIMS`] or a
    /// `max_batch` of 0.
    #[error("embedding profile {0} cannot be recorded (unsupported dimension or batch limit)")]
    UnsupportedProfile(String),
    /// No record for a text (replay only).
    #[error("no recorded embedding with key {key} (for a text of {text_bytes} bytes)")]
    Missing {
        /// The text's [`record_key`].
        key: String,
        /// The text's byte length.
        text_bytes: usize,
    },
    /// The directory (its marker) or a record is of another embedding profile: it belongs to
    /// another embedder or setting (not a miss). Both ids are 64 lowercase hex digits.
    #[error("{file:?} is of embedding profile {found}, this embedder's is {expected}")]
    ProfileMismatch {
        /// The marker or record file.
        file: String,
        /// This embedder's profile id.
        expected: String,
        /// The file's profile id.
        found: String,
    },
    /// The entry at a record's (or the marker's) name cannot be read: a symlink, FIFO,
    /// directory or other non-regular entry, a file with more than one hard link, over the
    /// cap, or unreadable.
    #[error("{file:?}: {problem}")]
    File {
        /// The record or marker file.
        file: String,
        /// What is wrong with it.
        problem: ModelFileProblem,
    },
    /// The record's or marker's contents are refused.
    #[error("{file:?} is invalid: {problem}")]
    Invalid {
        /// The record or marker file.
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
    /// A record would exceed [`RECORD_MAX_BYTES`]; nothing was written.
    #[error("record {file:?} would be {size} bytes, over the cap of {max}")]
    Oversize {
        /// The record file.
        file: String,
        /// Its encoded size.
        size: usize,
        /// The cap.
        max: u64,
    },
    /// The directory's file system has no rename that never replaces (`renameat2`
    /// `RENAME_NOREPLACE` on Linux, `renameatx_np` `RENAME_EXCL` on macOS), so nothing can be
    /// published safely; record on a local file system.
    #[error(
        "embeddings directory {dir:?}: the file system cannot publish without replacing (no RENAME_NOREPLACE); record on a local file system"
    )]
    UnsupportedFileSystem {
        /// The directory, as given.
        dir: String,
    },
    /// A recorder was given a directory with record files but no profile marker: their profile
    /// is unknown, so it refuses to bind the directory. Record into an empty directory.
    #[error(
        "embeddings directory {dir:?} holds records but no {PROFILE_MARKER:?} marker; record into an empty directory"
    )]
    UnboundRecords {
        /// The directory, as given.
        dir: String,
    },
    /// A write-only recorder (a live build, D63 f) was given a directory that already holds a
    /// profile marker or a record: it records only into a directory without either, so nothing
    /// in the directory can steer the run.
    #[error(
        "embeddings directory {dir:?} already holds a profile marker or records; a live build \
         records only into a directory without them"
    )]
    NotEmpty {
        /// The directory, as given.
        dir: String,
    },
    /// Writing a record or the marker failed.
    #[error("cannot write {file:?}: {message}")]
    Write {
        /// The record or marker file.
        file: String,
        /// The I/O error.
        message: String,
    },
}

/// The kind name of a JSON error.
fn category(e: &serde_json::Error) -> &'static str {
    use serde_json::error::Category;
    match e.classify() {
        Category::Io => "io",
        Category::Syntax => "syntax",
        Category::Data => "data",
        Category::Eof => "eof",
    }
}

/// [`Records::parse`] refusals before the file name is attached.
enum Parsed {
    Invalid(RecordProblem),
    Profile(String),
}

/// The records directory (held open) and the profile its records must have.
#[derive(Debug)]
struct Records {
    /// The path as given, for messages only; nothing is opened through it after [`Records::open`].
    shown: PathBuf,
    handle: RecordDir,
    profile: ProfileId,
    dim: usize,
    max_batch: usize,
}

impl Records {
    /// Opens `dir` (a directory, not a symlink) and checks its profile marker: if there is one
    /// it must name `profile`; if there is none, `bind` writes it (a recorder), else the
    /// directory stays unbound (a replayer, whose records are still checked one by one).
    fn open(dir: PathBuf, profile: &EmbeddingProfile, bind: bool) -> Result<Self, RecordError> {
        let records = Self::open_handle(dir, profile, bind)?;
        if records.read_marker()?.is_none() && bind {
            // A recorder binds only an empty directory: records without a marker are of an
            // unknown profile (a replayer may still read them, checking each record).
            if records
                .handle
                .has_records(MAX_UNBOUND_SCAN_ENTRIES, false)
                .map_err(|problem| records.dir_error(problem))?
            {
                return Err(RecordError::UnboundRecords {
                    dir: records.shown.display().to_string(),
                });
            }
            if !records.publish_marker()? {
                // Written meanwhile by another recorder: it must be ours.
                records.read_marker()?;
            }
        }
        Ok(records)
    }

    /// Opens `dir` for a write-only recorder (a live build, D63 f amended): the directory must
    /// hold neither a profile marker nor a record (scanned by name; nothing in it is read), and
    /// the marker is then written by this recorder, never replacing one.
    fn open_fresh(dir: PathBuf, profile: &EmbeddingProfile) -> Result<Self, RecordError> {
        let records = Self::open_handle(dir, profile, true)?;
        let not_empty = || RecordError::NotEmpty {
            dir: records.shown.display().to_string(),
        };
        if records
            .handle
            .has_records(MAX_UNBOUND_SCAN_ENTRIES, true)
            .map_err(|problem| records.dir_error(problem))?
        {
            return Err(not_empty());
        }
        if !records.publish_marker()? {
            return Err(not_empty());
        }
        Ok(records)
    }

    fn dir_error(&self, problem: DirProblem) -> RecordError {
        RecordError::Directory {
            dir: self.shown.display().to_string(),
            problem,
        }
    }

    /// Publishes this profile's marker; `false` if a marker already exists.
    fn publish_marker(&self) -> Result<bool, RecordError> {
        let line = format!("{}\n", self.profile);
        self.handle
            .publish(PROFILE_MARKER, line.as_bytes())
            .map_err(|e| self.write_error(PROFILE_MARKER, &e))
    }

    /// Opens `dir` (a directory, not a symlink) under `profile`; a recorder's (`private`) must
    /// be owned by this user and not group or world writable. Nothing in it is read.
    fn open_handle(
        dir: PathBuf,
        profile: &EmbeddingProfile,
        private: bool,
    ) -> Result<Self, RecordError> {
        let id = profile.id();
        if !MATRYOSHKA_DIMS.contains(&profile.dim) || profile.max_batch == 0 {
            return Err(RecordError::UnsupportedProfile(id.to_string()));
        }
        let handle = RecordDir::open(&dir).map_err(|problem| RecordError::Directory {
            dir: dir.display().to_string(),
            problem,
        })?;
        if private {
            // Recording only: nobody else may write a directory whose records are trusted and
            // published (Codex r1 B1); checked on the handle opened above.
            handle
                .check_private()
                .map_err(|problem| RecordError::Directory {
                    dir: dir.display().to_string(),
                    problem,
                })?;
        }
        Ok(Self {
            shown: dir,
            handle,
            profile: id,
            dim: profile.dim,
            max_batch: profile.max_batch,
        })
    }

    /// The marker's profile id, checked against ours; `None` if there is no marker.
    fn read_marker(&self) -> Result<Option<()>, RecordError> {
        let file = || self.file(PROFILE_MARKER);
        let Some(bytes) =
            self.handle
                .read(PROFILE_MARKER, MARKER_MAX_BYTES)
                .map_err(|problem| RecordError::File {
                    file: file(),
                    problem,
                })?
        else {
            return Ok(None);
        };
        let found = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|s| s.strip_suffix('\n'))
            .filter(|s| is_sha256_hex(s))
            .ok_or_else(|| RecordError::Invalid {
                file: file(),
                problem: RecordProblem::ProfileId,
            })?;
        if found != self.profile.as_str() {
            return Err(RecordError::ProfileMismatch {
                file: file(),
                expected: self.profile.to_string(),
                found: found.to_owned(),
            });
        }
        Ok(Some(()))
    }

    /// [`RecordError::UnsupportedFileSystem`] or [`RecordError::Write`] for a failed publish of
    /// `name`.
    fn write_error(&self, name: &str, e: &std::io::Error) -> RecordError {
        if e.kind() == std::io::ErrorKind::Unsupported {
            RecordError::UnsupportedFileSystem {
                dir: self.shown.display().to_string(),
            }
        } else {
            RecordError::Write {
                file: self.file(name),
                message: e.to_string(),
            }
        }
    }

    /// `name` inside the directory, shown for a message.
    fn file(&self, name: &str) -> String {
        self.shown.join(name).display().to_string()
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

    /// The record of `text`, checked; `None` if there is no entry at its name.
    fn read(&self, text: &str) -> Result<Option<Embedding>, RecordError> {
        let key = record_key(text);
        let name = format!("{key}.json");
        let bytes = match self.handle.read(&name, RECORD_MAX_BYTES) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return Ok(None),
            Err(problem) => {
                return Err(RecordError::File {
                    file: self.file(&name),
                    problem,
                });
            }
        };
        self.parse(&bytes, &key, text.len())
            .map(Some)
            .map_err(|e| match e {
                Parsed::Invalid(problem) => RecordError::Invalid {
                    file: self.file(&name),
                    problem,
                },
                Parsed::Profile(found) => RecordError::ProfileMismatch {
                    file: self.file(&name),
                    expected: self.profile.to_string(),
                    found,
                },
            })
    }

    /// Checks a record's bytes for the text with `key` and `text_bytes` bytes, in this order:
    /// object, parse, format, profile id form, profile, key, text length, dimension, vector
    /// length, hex, finite, unit.
    fn parse(&self, bytes: &[u8], key: &str, text_bytes: usize) -> Result<Embedding, Parsed> {
        let invalid = Parsed::Invalid;
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(invalid(RecordProblem::NotAnObject));
        }
        let record: Record = serde_json::from_slice(bytes).map_err(|e| {
            invalid(RecordProblem::Parse {
                category: category(&e),
                line: e.line(),
                column: e.column(),
            })
        })?;
        if record.format != RECORD_FORMAT || record.version != RECORD_VERSION {
            return Err(invalid(RecordProblem::Format));
        }
        if !is_sha256_hex(&record.profile) {
            return Err(invalid(RecordProblem::ProfileId));
        }
        if record.profile != self.profile.as_str() {
            return Err(Parsed::Profile(record.profile));
        }
        if record.key != key {
            return Err(invalid(RecordProblem::Key));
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
        // `dim` is a Matryoshka dimension (checked at open), so the vector is not empty.
        Embedding::from_unit(values).map_err(|e| {
            invalid(match e {
                EmbedError::NotUnit { self_dot } => RecordProblem::NotUnit { self_dot },
                _ => RecordProblem::NonFinite,
            })
        })
    }

    /// The bytes of `text`'s record of `vector`.
    fn encode(&self, text: &str, vector: &Embedding) -> Vec<u8> {
        let record = Record {
            format: RECORD_FORMAT.to_owned(),
            version: RECORD_VERSION,
            profile: self.profile.to_string(),
            key: record_key(text),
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
        // Strings and integers only: serialising a `Record` cannot fail; an empty result would
        // be refused by every reader anyway.
        let mut bytes = serde_json::to_vec(&record).unwrap_or_default();
        bytes.push(b'\n');
        bytes
    }

    /// Records `vector` for `text` unless a record appeared at its name meanwhile; returns the
    /// vector now recorded (the existing one in that case, read with every check). A record over
    /// the cap is refused before anything is written. The file is written whole under a
    /// temporary name, synced, then renamed into place without replacing anything, all inside
    /// the open directory, so a crash leaves no half file under a record's name.
    fn write(&self, text: &str, vector: Embedding) -> Result<Embedding, RecordError> {
        let name = record_file_name(text);
        if self.publish(text, &vector)? {
            return Ok(vector);
        }
        // Recorded meanwhile (another thread or process): that record wins, as any existing
        // record does.
        self.read(text)?.ok_or_else(|| RecordError::Write {
            file: self.file(&name),
            message: "the existing record disappeared".to_owned(),
        })
    }

    /// Publishes `vector`'s record for `text` (cap checked before anything is written; whole,
    /// never replacing); `false` if a record of that name already exists, which is not read.
    fn publish(&self, text: &str, vector: &Embedding) -> Result<bool, RecordError> {
        let name = record_file_name(text);
        let bytes = self.encode(text, vector);
        if u64::try_from(bytes.len()).map_or(true, |n| n > RECORD_MAX_BYTES) {
            return Err(RecordError::Oversize {
                file: self.file(&name),
                size: bytes.len(),
                max: RECORD_MAX_BYTES,
            });
        }
        self.handle
            .publish(&name, &bytes)
            .map_err(|e| self.write_error(&name, &e))
    }
}

/// Replays recorded vectors (D63 e): for each text, exactly the recorded bits, in caller order.
/// A text with no record is an error ([`RecordError::Missing`]); nothing is ever computed.
#[derive(Debug)]
pub struct RecordedEmbedder {
    records: Records,
}

impl RecordedEmbedder {
    /// Replays the records in `dir` made under `profile` (its id, dimension and `max_batch`).
    /// The directory is opened once (not through a symlink) and used through that handle.
    ///
    /// # Errors
    /// As [`EmbedError::Record`]: [`RecordError::Directory`] if `dir` is missing, a symlink, not
    /// a directory or cannot be opened; [`RecordError::ProfileMismatch`] if its profile marker
    /// names another profile; [`RecordError::File`] or [`RecordError::Invalid`] for a marker
    /// that cannot be read or is malformed.
    pub fn open(dir: impl Into<PathBuf>, profile: &EmbeddingProfile) -> Result<Self, EmbedError> {
        Ok(Self {
            records: Records::open(dir.into(), profile, false)?,
        })
    }

    /// The id of the profile the records must have.
    pub fn profile_id(&self) -> &ProfileId {
        &self.records.profile
    }

    /// The records directory, as given.
    pub fn dir(&self) -> &Path {
        &self.records.shown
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

/// Records the vectors a real embedder computes (D63 f). A text that already has a record in
/// the directory, from earlier in this run or from before, gets the recorded vector, not a
/// fresh one; a text without one gets the inner vector unchanged, which is recorded first.
///
/// Records are not secret-free (module docs): record only runs over test inputs meant to be
/// committed.
pub struct RecordingEmbedder {
    inner: Arc<dyn Embedder>,
    records: Records,
    /// Write-only mode (a live build, D63 f amended): the first vector computed per text in
    /// this run; records are published but never read.
    written: Option<Mutex<HashMap<String, Embedding>>>,
}

impl fmt::Debug for RecordingEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordingEmbedder")
            .field("inner", &self.inner)
            .field("records", &self.records)
            .field("write_only", &self.written.is_some())
            .finish()
    }
}

impl RecordingEmbedder {
    /// Records `inner`'s vectors into `dir` under `inner`'s own profile
    /// (`GemmaEmbedder::profile`), so the records' profile always describes the embedder that
    /// made them. The directory is opened once and bound to that profile (D63 e).
    ///
    /// # Errors
    /// [`EmbedError::Record`]: [`RecordError::Directory`] if `dir` is missing, a symlink, not a
    /// directory or cannot be opened; [`RecordError::ProfileMismatch`] if it is bound to another
    /// profile; [`RecordError::UnboundRecords`] if it holds records but no marker;
    /// [`RecordError::UnsupportedFileSystem`] if its file system cannot publish without
    /// replacing; or a marker that cannot be read or written.
    #[cfg(feature = "gemma")]
    pub fn gemma(
        inner: &crate::GemmaEmbedder,
        dir: impl Into<PathBuf>,
    ) -> Result<Self, EmbedError> {
        let profile = inner.profile();
        Self::with_profile(Arc::new(inner.clone()), &profile, dir)
    }

    /// A write-only recorder of `inner`'s vectors into `dir` (a live, paid build; D63 f
    /// amended): `dir` must hold neither a profile marker nor a record, the marker is written
    /// first, each text's first vector of this run is kept in memory and published, and no
    /// record is ever read, so nothing another account can write into `dir` steers the run (a
    /// record that appears at a name meanwhile is left alone, and this run keeps its vector).
    ///
    /// # Errors
    /// As [`RecordingEmbedder::gemma`], and [`RecordError::NotEmpty`] if `dir` holds a marker
    /// or a record.
    #[cfg(feature = "gemma")]
    pub fn gemma_write_only(
        inner: &crate::GemmaEmbedder,
        dir: impl Into<PathBuf>,
    ) -> Result<Self, EmbedError> {
        let profile = inner.profile();
        Self::with_profile_write_only(Arc::new(inner.clone()), &profile, dir)
    }

    /// [`RecordingEmbedder::gemma_write_only`] for any embedder `profile` describes
    /// (crate-private, as [`RecordingEmbedder::with_profile`]).
    ///
    /// # Errors
    /// As [`RecordingEmbedder::gemma_write_only`].
    #[cfg_attr(
        not(feature = "gemma"),
        allow(
            dead_code,
            reason = "recording needs a real embedder (gemma); tests use it"
        )
    )]
    pub(crate) fn with_profile_write_only(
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
            records: Records::open_fresh(dir.into(), profile)?,
            written: Some(Mutex::new(HashMap::new())),
        })
    }

    /// Records `inner`'s vectors under `profile`, which must describe `inner`: crate-private, so
    /// outside callers cannot pair an embedder with a profile it does not have.
    ///
    /// # Errors
    /// [`EmbedError::DimensionMismatch`] if `inner`'s dimension is not the profile's; as
    /// [`EmbedError::Record`]: [`RecordError::UnsupportedProfile`], [`RecordError::Directory`],
    /// [`RecordError::ProfileMismatch`] if the directory is bound to another profile, or a
    /// marker that cannot be read or written.
    #[cfg_attr(
        not(feature = "gemma"),
        allow(
            dead_code,
            reason = "recording needs a real embedder (gemma); tests use it"
        )
    )]
    pub(crate) fn with_profile(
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
            records: Records::open(dir.into(), profile, true)?,
            written: None,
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
        if let Some(written) = &self.written {
            return self.embed_write_only(written, texts);
        }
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
            if let Some(v) = computed.iter().find(|v| v.dim() != self.records.dim) {
                return Err(EmbedError::DimensionMismatch {
                    expected: self.records.dim,
                    got: v.dim(),
                });
            }
            for (text, vector) in fresh.into_iter().zip(computed) {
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

impl RecordingEmbedder {
    /// Write-only `embed`: vectors of this run from memory, new ones computed once (in one
    /// batch), kept and published; no record is read (D63 f amended).
    fn embed_write_only(
        &self,
        written: &Mutex<HashMap<String, Embedding>>,
        texts: &[&str],
    ) -> Result<Vec<Embedding>, EmbedError> {
        let mut memory = written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut fresh: Vec<&str> = Vec::new();
        for &text in texts {
            if !memory.contains_key(text) && !fresh.contains(&text) {
                fresh.push(text);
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
            if let Some(v) = computed.iter().find(|v| v.dim() != self.records.dim) {
                return Err(EmbedError::DimensionMismatch {
                    expected: self.records.dim,
                    got: v.dim(),
                });
            }
            for (text, vector) in fresh.into_iter().zip(computed) {
                // `false`: a record appeared at the name meanwhile; it is not read, and this
                // run keeps its own vector.
                self.records.publish(text, &vector)?;
                memory.insert(text.to_owned(), vector);
            }
        }
        texts
            .iter()
            .map(|t| {
                memory.get(*t).cloned().ok_or(EmbedError::BadOutputCount {
                    expected: texts.len(),
                    got: memory.len(),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;

//! The serve log's store (D67 e, part 1: M5/08f1): one JSON line per serve, appended to a
//! private, size-capped, rotated file outside every store.
//!
//! The paper (§2.2.2) logs nothing; the log is this project's, for calibration and audit.
//! This module is only the store: [`ServeLog::append`] takes a [`LogRecord`] (the reserved
//! keys `time`, `outcome`, `reason`, the non-raw fields and a separate raw part) and writes it
//! as one line, after
//! - **bounded input (F3):** a field holding a string or key over [`MAX_STRING_BYTES`] or an
//!   array or object over [`MAX_MEMBERS`] members (anywhere in it) is dropped whole before
//!   any scan or measurement, and so is the raw part when one of its fields does; each is
//!   listed under `"cut"`. The checks never enter such a container, so an append's scratch is
//!   bounded by these limits and the depth limit, whatever the caller passes;
//! - **the secret gate (F2):** every retained string and key is scanned whole for the markers
//!   [`arc_llm::has_secret_marker`] refuses, Hugging Face `hf_` tokens, and an optional
//!   caller scan ([`ServeLog::with_secret_scan`]), alone and joined with the two strings
//!   before it (so a key split across array elements is caught); a hit in the non-raw part
//!   writes only the reserved keys, else a hit in the raw part drops the raw part; either way
//!   the line carries `"secret_dropped": "fields" | "raw"`. What the cut keeps is scanned
//!   again, all of it joined at once (it fits one line), since shortening a string can make a
//!   match with the next one;
//! - **the cut (F3):** a line over [`MAX_RECORD_BYTES`] (newline included) drops the raw part,
//!   then shortens the longest other strings and arrays, the per-key scores
//!   ([`SCORES_FIELD`]) last, never cutting bytes, and lists what it cut under `"cut"`. Values
//!   are measured with a counter that stops past one line and are never copied whole.
//!
//! The file (F3): `serve.jsonl` holds at most the cap (1 MiB) after every append; an append
//! that would pass it first renames it to `serve.1.jsonl`. Writers take an exclusive `flock`
//! on the opened log directory (which rotation never renames), waiting at most
//! [`LOCK_WAIT`]; a torn last line is cut back to the last complete one before appending. A
//! missing directory is created relative to the directory above it, already opened, never
//! reopened by name; the directory and files are checked on their handles and opened
//! relative to the opened directory without following links; no mode is ever changed, and
//! anything unexpected (one created short of `0700`/`0600` under the umask included) is a
//! [`LogError`] naming the path, never repaired. Which fields a record has, and who writes
//! it, is M5/08f2.
//!
//! [`check_store_path`] is F4's store-path check (the calls are M5/08g's): a store must not
//! be, hold or sit inside the log directory.

mod file;
mod path;
mod record;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

pub use path::{StorePathError, check_store_path};

/// The live file's name in the log directory.
pub const LIVE_FILE: &str = "serve.jsonl";
/// The rotated file's name: the previous live file, replaced at each rotation.
pub const ROTATED_FILE: &str = "serve.1.jsonl";
/// The log directory's name under `<state dir>/reasoning-cache`.
pub const LOG_DIR: &str = "serve-log";
/// Most bytes of one line, newline included (F3); a longer record is cut to fit.
pub const MAX_RECORD_BYTES: usize = 64 * 1024;
/// The live file's cap (F3): at most this many bytes after every append, so the log holds
/// at most twice this. [`ServeLog::with_cap`] may lower it, not below [`MAX_RECORD_BYTES`].
pub const MAX_LOG_FILE_BYTES: u64 = 1 << 20;
/// Longest wait for another writer's lock before the append is a [`LogError::Busy`] (F3).
pub const LOCK_WAIT: Duration = Duration::from_secs(2);
/// The field holding the per-key scores, shortened only after every other string and array.
pub const SCORES_FIELD: &str = "scores";
/// Most fields in each part (non-raw and raw) of a record.
pub const MAX_FIELDS: usize = 256;
/// Longest field name, and longest `outcome` or `reason` code, in bytes.
pub const MAX_NAME_BYTES: usize = 64;
/// Longest string or object key anywhere in a value, in UTF-8 bytes (the record cap): a field
/// holding a longer one is dropped whole before any scan or measurement and listed in `cut`.
pub const MAX_STRING_BYTES: usize = MAX_RECORD_BYTES;
/// Most members of an array or object anywhere in a value: a field holding a wider one is
/// dropped whole before any scan or measurement and listed in `cut` (F1's scores have at most
/// this many).
pub const MAX_MEMBERS: usize = 4096;

/// A caller's extra secret scan: whether a string may hold a secret.
type Scan = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// One serve's record as the writer takes it: `time` (UTC seconds), `outcome` and `reason`
/// (kebab-case codes), the non-raw fields and the raw part (empty when raw logging is off),
/// each in insertion order. The record's content is M5/08f2's; this type only carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct LogRecord {
    time: u64,
    outcome: String,
    reason: Option<String>,
    fields: Vec<(String, Value)>,
    raw: Vec<(String, Value)>,
}

impl LogRecord {
    /// A record stamped with the current UTC time in seconds (0 if the clock is before 1970).
    pub fn new(outcome: &str, reason: Option<&str>) -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self::at(now, outcome, reason)
    }

    /// A record with the given `time` (UTC seconds).
    pub fn at(time: u64, outcome: &str, reason: Option<&str>) -> Self {
        Self {
            time,
            outcome: outcome.to_owned(),
            reason: reason.map(str::to_owned),
            fields: Vec::new(),
            raw: Vec::new(),
        }
    }

    /// The record's time, in UTC seconds.
    pub fn time(&self) -> u64 {
        self.time
    }

    /// Sets a non-raw field, replacing one of the same name. The name must be 1 to
    /// [`MAX_NAME_BYTES`] bytes of `[a-z0-9_]` and not a reserved key or a mark (checked when
    /// the record is appended). A replaced value is dropped without recursion.
    pub fn insert(&mut self, key: impl Into<String>, value: Value) -> &mut Self {
        put(&mut self.fields, key.into(), value);
        self
    }

    /// Sets a field of the raw part (written under `raw`), replacing one of the same name.
    pub fn insert_raw(&mut self, key: impl Into<String>, value: Value) -> &mut Self {
        put(&mut self.raw, key.into(), value);
        self
    }
}

fn put(fields: &mut Vec<(String, Value)>, key: String, value: Value) {
    match fields.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => record::dispose(std::mem::replace(&mut slot.1, value)),
        None => fields.push((key, value)),
    }
}

/// A record's values are dropped without recursion, so one refused for nesting too deep
/// (which `serde_json::Value`'s own drop would recurse through) is safe to drop.
impl Drop for LogRecord {
    fn drop(&mut self) {
        for (_, value) in self.fields.drain(..) {
            record::dispose(value);
        }
        for (_, value) in self.raw.drain(..) {
            record::dispose(value);
        }
    }
}

/// Which part of a record the secret gate dropped (F2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretDropped {
    /// The raw part held a secret: it was not written.
    Raw,
    /// The non-raw part held a secret: only `time`, `outcome` and `reason` were written.
    Fields,
}

impl SecretDropped {
    /// The mark's value in the line.
    pub fn code(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Fields => "fields",
        }
    }
}

/// What an append wrote, beyond the record itself.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Written {
    /// The secret gate's mark, if it dropped anything.
    pub secret_dropped: Option<SecretDropped>,
    /// The fields the cut dropped or shortened, in order (`raw` for the raw part).
    pub cut: Vec<String>,
    /// Whether the live file was rotated before this line.
    pub rotated: bool,
}

/// What is wrong with a log directory or file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LogProblem {
    /// A symlink (never followed).
    #[error("a symlink")]
    Symlink,
    /// Not a directory.
    #[error("not a directory")]
    NotDirectory,
    /// Not a regular file.
    #[error("not a regular file")]
    NotRegular,
    /// Not owned by the effective user.
    #[error("not owned by this user")]
    Foreign,
    /// Group or world writable.
    #[error("group or world writable")]
    Writable,
    /// Readable or searchable by group or others.
    #[error("readable by group or others")]
    Exposed,
    /// A file with more than one link (a hard link to another file).
    #[error("has more than one link")]
    HardLinked,
    /// A live file over the cap, or a torn last line longer than one record: not a file this
    /// log wrote.
    #[error("larger than the log writes")]
    Oversized,
    /// Created by this append with fewer permissions than the log needs (`0700` for a
    /// directory, `0600` for a file): the process umask removed owner bits. Never repaired.
    #[error(
        "created with mode {0:04o}, short of what the log needs (the umask removed owner bits)"
    )]
    Restricted(u32),
}

/// A serve-log failure. It never changes a serve's answer or error (F4, M5/08f2); the CLI
/// prints it (M5/08g). Paths are printed escaped.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LogError {
    /// Neither a state nor a data directory is known for this user.
    #[error("serve log: no state directory for this user")]
    NoStateDir,
    /// A log directory or file is not what the log creates; remove it to log again.
    #[error("serve log: {path:?} is {problem}; remove it to log again")]
    Unsafe {
        /// The path refused.
        path: PathBuf,
        /// What is wrong with it.
        problem: LogProblem,
    },
    /// Reading or writing the log failed.
    #[error("serve log: {path:?}: {source}")]
    Io {
        /// The directory or file.
        path: PathBuf,
        /// The error.
        #[source]
        source: std::io::Error,
    },
    /// Another writer held the log longer than [`LOCK_WAIT`]; nothing was written.
    #[error("serve log: {path:?} stayed locked by another writer for {waited:?}")]
    Busy {
        /// The log directory.
        path: PathBuf,
        /// How long this append waited.
        waited: Duration,
    },
    /// A cap outside [`MAX_RECORD_BYTES`]..=[`MAX_LOG_FILE_BYTES`].
    #[error("serve log: cap {cap} bytes is outside {min}..={max}")]
    CapOutOfRange {
        /// The cap given.
        cap: u64,
        /// The least cap.
        min: u64,
        /// The largest cap.
        max: u64,
    },
    /// The record breaks the writer's input rules; nothing was written.
    #[error("serve log: invalid record: {0}")]
    InvalidRecord(String),
}

/// The serve log's writer (D67 e): where the log lives and how big it may grow. Cheap to
/// clone; every append opens and checks the directory and files again.
#[derive(Clone)]
pub struct ServeLog {
    dir: PathBuf,
    cap: u64,
    scan: Option<Scan>,
}

impl std::fmt::Debug for ServeLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (f.debug_struct("ServeLog"))
            .field("dir", &self.dir)
            .field("cap", &self.cap)
            .field("scan", &self.scan.is_some())
            .finish()
    }
}

impl ServeLog {
    /// This user's log, `<state dir>/reasoning-cache/serve-log` (the D18 ledger's and D45's
    /// key directory's base: `dirs::state_dir()`, else `dirs::data_dir()`), with no
    /// environment override. Nothing is created until the first append.
    ///
    /// # Errors
    /// [`LogError::NoStateDir`].
    pub fn user() -> Result<Self, LogError> {
        let base = dirs::state_dir()
            .or_else(dirs::data_dir)
            .ok_or(LogError::NoStateDir)?;
        Ok(Self::in_dir(base.join("reasoning-cache").join(LOG_DIR)))
    }

    /// The log in `dir` (tests, and M5/08g's CLI tests), cap [`MAX_LOG_FILE_BYTES`]. `dir`
    /// is created `0700` on the first append, and its parent too if missing.
    pub fn in_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            cap: MAX_LOG_FILE_BYTES,
            scan: None,
        }
    }

    /// The same log with the live file capped at `cap` bytes (tests use a small cap).
    ///
    /// # Errors
    /// [`LogError::CapOutOfRange`] below one maximal record ([`MAX_RECORD_BYTES`]) or above
    /// [`MAX_LOG_FILE_BYTES`].
    pub fn with_cap(mut self, cap: u64) -> Result<Self, LogError> {
        let (min, max) = (MAX_RECORD_BYTES as u64, MAX_LOG_FILE_BYTES);
        if !(min..=max).contains(&cap) {
            return Err(LogError::CapOutOfRange { cap, min, max });
        }
        self.cap = cap;
        Ok(self)
    }

    /// The same log with an extra secret scan applied to every string and key, after the
    /// built-in ones (M5/08f2 passes a live client's own key scan,
    /// `LlmClient::may_contain_secret`). A scan given earlier still applies: a string either
    /// one flags is a secret.
    #[must_use]
    pub fn with_secret_scan(mut self, scan: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.scan = Some(match self.scan.take() {
            Some(earlier) => Arc::new(move |s: &str| earlier(s) || scan(s)),
            None => Arc::new(scan),
        });
        self
    }

    /// The same log at `dir` (M5/08f2: the session binds a relative directory to its
    /// absolute path at open).
    pub(crate) fn at(mut self, dir: PathBuf) -> Self {
        self.dir = dir;
        self
    }

    /// The log directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The live file's path.
    pub fn live_path(&self) -> PathBuf {
        self.dir.join(LIVE_FILE)
    }

    /// The rotated file's path.
    pub fn rotated_path(&self) -> PathBuf {
        self.dir.join(ROTATED_FILE)
    }

    /// The live file's cap in bytes.
    pub fn cap(&self) -> u64 {
        self.cap
    }

    /// Appends `record` as one line (F2's gate, F3's cut, rotation and checks; module docs).
    ///
    /// # Errors
    /// [`LogError::InvalidRecord`] before anything is opened; [`LogError::Unsafe`],
    /// [`LogError::Busy`], [`LogError::Io`] from the directory and files. Never a panic.
    pub fn append(&self, record: &LogRecord) -> Result<Written, LogError> {
        let bounds = record::validate(record)?;
        let scan = self.scan.as_deref();
        let line = record::render(record, &bounds, &|s| record::is_secret(s, scan))?;
        let rotated = file::append_line(&self.dir, self.cap, &line.bytes)?;
        Ok(Written {
            secret_dropped: line.secret_dropped,
            cut: line.cut,
            rotated,
        })
    }
}

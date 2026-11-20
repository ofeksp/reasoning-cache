//! The append-only JSONL ledger behind the budget guard (spec M2/03; D18, D32).
//!
//! One line per event, `"v":1`. Lines hold ids, role, model names, amounts in
//! micro-dollars, flags and a timestamp; never request or response bodies, headers or
//! keys. Every read validates the whole file: any bad line is a [`BudgetError::Ledger`]
//! (fail closed). On Unix the directory is created 0700 and the file 0600, the file is
//! opened with `O_NOFOLLOW`, and the open handle must be a regular file owned by the
//! effective user and not group- or world-writable.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use serde::de::{self, IgnoredAny};
use serde::{Deserialize, Deserializer, Serialize};

use super::BudgetError;
use crate::Role;
use crate::pricing::MicroUsd;

/// Schema version written to, and required on, every line.
const VERSION: u32 = 1;
/// How often a blocked lock is retried.
const LOCK_POLL: Duration = Duration::from_millis(10);

/// What a line records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    /// Estimate held before a call.
    Reserve,
    /// Actual cost of a call that was answered.
    Settle,
    /// Reservation returned at cost 0: the request provably was not processed.
    Release,
}

/// One ledger line, as written. Strings from a response are cleaned by the caller.
#[derive(Debug, Serialize)]
pub(super) struct Line {
    pub(super) v: u32,
    pub(super) ts: Timestamp,
    pub(super) kind: Kind,
    pub(super) reservation_id: String,
    pub(super) run_id: String,
    /// Role letter (`S`, `B`, `T`, `G`, `J`).
    pub(super) role: String,
    /// Requested model on `reserve` / `release`, serving model on `settle`.
    pub(super) model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) estimate_micro_usd: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) cost_micro_usd: Option<u64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) by_model: BTreeMap<String, u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) unknown_models: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) nonstandard: Vec<String>,
}

impl Line {
    pub(super) fn new(
        kind: Kind,
        ts: Timestamp,
        id: &str,
        run: &str,
        role: Role,
        model: String,
    ) -> Self {
        Self {
            v: VERSION,
            ts,
            kind,
            reservation_id: id.to_owned(),
            run_id: run.to_owned(),
            role: role.to_string(),
            model,
            estimate_micro_usd: None,
            cost_micro_usd: None,
            by_model: BTreeMap::new(),
            unknown_models: Vec::new(),
            nonstandard: Vec::new(),
        }
    }
}

/// Read-only view of a line: what accounting needs. Every field [`Line`] writes is
/// accepted, anything else is rejected.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    v: u32,
    ts: Timestamp,
    kind: Kind,
    reservation_id: String,
    run_id: String,
    #[serde(deserialize_with = "role")]
    role: Role,
    #[serde(rename = "model")]
    _model: IgnoredAny,
    #[serde(default)]
    estimate_micro_usd: Option<u64>,
    #[serde(default)]
    cost_micro_usd: Option<u64>,
    #[serde(default, rename = "by_model")]
    _by_model: IgnoredAny,
    #[serde(default, rename = "unknown_models")]
    _unknown_models: IgnoredAny,
    #[serde(default, rename = "nonstandard")]
    _nonstandard: IgnoredAny,
}

fn role<'de, D: Deserializer<'de>>(d: D) -> Result<Role, D::Error> {
    let letter = String::deserialize(d)?;
    Role::ALL
        .into_iter()
        .find(|r| r.to_string() == letter)
        .ok_or_else(|| de::Error::custom("unknown role"))
}

/// A reservation as the ledger currently stands.
#[derive(Debug)]
pub(super) struct Entry {
    pub(super) run_id: String,
    pub(super) role: Role,
    /// When it was reserved; decides its month.
    pub(super) ts: Timestamp,
    /// Estimate while open, actual cost once settled, 0 once released.
    pub(super) amount: MicroUsd,
    pub(super) open: bool,
}

/// The ledger file, held under an OS file lock until dropped.
#[derive(Debug)]
pub(super) struct Ledger {
    file: File,
    path: PathBuf,
}

impl Ledger {
    /// Open (creating the file and its directory if needed) under an exclusive lock,
    /// waiting at most `timeout` for it.
    pub(super) fn exclusive(path: &Path, timeout: Duration) -> Result<Self, BudgetError> {
        let io_err = |e| io_error(path, e);
        let dir = path
            .parent()
            .ok_or_else(|| io_err(io::ErrorKind::InvalidInput.into()))?;
        secure::create_dir(dir).map_err(io_err)?;
        let (file, created) = match secure::options()
            .read(true)
            .append(true)
            .create_new(true)
            .open(path)
        {
            Ok(f) => (f, true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (
                secure::options()
                    .read(true)
                    .append(true)
                    .open(path)
                    .map_err(io_err)?,
                false,
            ),
            Err(e) => return Err(io_err(e)),
        };
        let ledger = Self::checked(file, path)?;
        if created {
            File::open(dir).and_then(|d| d.sync_all()).map_err(io_err)?;
            notice_created(path);
        }
        ledger.lock(timeout, File::try_lock)?;
        Ok(ledger)
    }

    /// Open under a shared lock for reading; `None` if there is no ledger yet.
    pub(super) fn shared(path: &Path, timeout: Duration) -> Result<Option<Self>, BudgetError> {
        let file = match secure::options().read(true).open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error(path, e)),
        };
        let ledger = Self::checked(file, path)?;
        ledger.lock(timeout, File::try_lock_shared)?;
        Ok(Some(ledger))
    }

    fn checked(file: File, path: &Path) -> Result<Self, BudgetError> {
        let meta = file.metadata().map_err(|e| io_error(path, e))?;
        secure::check(&meta).map_err(|reason| BudgetError::UnsafeLedger {
            path: path.to_owned(),
            reason,
        })?;
        Ok(Self {
            file,
            path: path.to_owned(),
        })
    }

    fn lock(
        &self,
        timeout: Duration,
        try_lock: fn(&File) -> Result<(), TryLockError>,
    ) -> Result<(), BudgetError> {
        let start = Instant::now();
        loop {
            match try_lock(&self.file) {
                Ok(()) => return Ok(()),
                Err(TryLockError::WouldBlock) if start.elapsed() < timeout => {
                    thread::sleep(LOCK_POLL);
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(BudgetError::LockTimeout {
                        path: self.path.clone(),
                        waited: timeout,
                    });
                }
                Err(TryLockError::Error(e)) => return Err(io_error(&self.path, e)),
            }
        }
    }

    /// Every reservation in the file, in order. Any invalid line fails the whole read.
    pub(super) fn entries(&mut self) -> Result<Vec<Entry>, BudgetError> {
        let mut text = String::new();
        self.file
            .read_to_string(&mut text)
            .map_err(|e| io_error(&self.path, e))?;
        let mut entries: Vec<Entry> = Vec::new();
        let mut index = HashMap::new();
        for (n, raw) in text.split_inclusive('\n').enumerate() {
            let bad = |reason: &str| BudgetError::Ledger {
                path: self.path.clone(),
                line: n + 1,
                reason: reason.to_owned(),
            };
            // A line without its newline is a torn write.
            let raw = raw
                .strip_suffix('\n')
                .ok_or_else(|| bad("incomplete line"))?;
            let rec: Record = serde_json::from_str(raw).map_err(|e| bad(&e.to_string()))?;
            if rec.v != VERSION {
                return Err(bad("unsupported version"));
            }
            match rec.kind {
                Kind::Reserve => {
                    let estimate = rec.estimate_micro_usd.ok_or_else(|| bad("no estimate"))?;
                    if index.insert(rec.reservation_id, entries.len()).is_some() {
                        return Err(bad("duplicate reservation id"));
                    }
                    let (run_id, role, ts) = (rec.run_id, rec.role, rec.ts);
                    entries.push(Entry {
                        run_id,
                        role,
                        ts,
                        amount: MicroUsd(estimate),
                        open: true,
                    });
                }
                Kind::Settle | Kind::Release => {
                    let cost = rec.cost_micro_usd.ok_or_else(|| bad("no cost"))?;
                    let entry = index
                        .get(&rec.reservation_id)
                        .and_then(|&i| entries.get_mut(i))
                        .filter(|e| e.open)
                        .ok_or_else(|| bad("no open reservation with this id"))?;
                    entry.amount = MicroUsd(cost);
                    entry.open = false;
                }
            }
        }
        Ok(entries)
    }

    /// Append one line and sync it. If the write or sync fails, the file is truncated
    /// back to its old length (still under the lock) before the error is returned; if that
    /// also fails, the torn line makes the next read fail closed.
    pub(super) fn append(&mut self, line: &Line) -> Result<(), BudgetError> {
        let mut text =
            serde_json::to_string(line).map_err(|e| io_error(&self.path, io::Error::other(e)))?;
        text.push('\n');
        let before = self
            .file
            .metadata()
            .map_err(|e| io_error(&self.path, e))?
            .len();
        let written = self
            .file
            .write_all(text.as_bytes())
            .and_then(|()| self.file.sync_data());
        if let Err(e) = written {
            let _rollback = self
                .file
                .set_len(before)
                .and_then(|()| self.file.sync_data());
            return Err(io_error(&self.path, e));
        }
        Ok(())
    }
}

fn io_error(path: &Path, source: io::Error) -> BudgetError {
    BudgetError::Io {
        path: path.to_owned(),
        source,
    }
}

#[expect(
    clippy::print_stderr,
    reason = "manager-required one-line notice when a new ledger file is created"
)]
fn notice_created(path: &Path) {
    eprintln!("arc: created budget ledger {}", path.display());
}

#[cfg(unix)]
mod secure {
    use std::fs::{DirBuilder, Metadata, OpenOptions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::path::Path;

    pub(super) fn options() -> OpenOptions {
        let mut o = OpenOptions::new();
        o.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed());
        o
    }

    pub(super) fn create_dir(dir: &Path) -> io::Result<()> {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }

    pub(super) fn check(meta: &Metadata) -> Result<(), &'static str> {
        if !meta.is_file() {
            Err("not a regular file")
        } else if meta.uid() != rustix::process::geteuid().as_raw() {
            Err("not owned by the current user")
        } else if meta.mode() & 0o022 != 0 {
            Err("group- or world-writable")
        } else {
            Ok(())
        }
    }
}

#[cfg(not(unix))]
mod secure {
    use std::fs::{self, Metadata, OpenOptions};
    use std::io;
    use std::path::Path;

    pub(super) fn options() -> OpenOptions {
        OpenOptions::new()
    }

    pub(super) fn create_dir(dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)
    }

    pub(super) fn check(meta: &Metadata) -> Result<(), &'static str> {
        if meta.is_file() {
            Ok(())
        } else {
            Err("not a regular file")
        }
    }
}

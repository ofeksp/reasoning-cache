//! The append-only JSONL ledger behind the budget guard (spec M2/03; D18, D32).
//!
//! One line per event, `"v":1`. Lines hold ids, role, model names, amounts in
//! micro-dollars, flags and a timestamp; never request or response bodies, headers or
//! keys. Every read validates the whole file: any bad line is a [`BudgetError::Ledger`]
//! (fail closed). On Unix the directory and file are checked as described on [`secure`].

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
    #[serde(default, deserialize_with = "unique_map")]
    by_model: BTreeMap<String, u64>,
    #[serde(default, rename = "unknown_models")]
    _unknown_models: IgnoredAny,
    #[serde(default, rename = "nonstandard")]
    _nonstandard: IgnoredAny,
}

/// A JSON object of costs whose names are unique (a duplicate would hide an amount).
fn unique_map<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, u64>, D::Error> {
    struct Unique;
    impl<'de> de::Visitor<'de> for Unique {
        type Value = BTreeMap<String, u64>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object of costs with unique names")
        }
        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((k, v)) = map.next_entry::<String, u64>()? {
                if out.insert(k, v).is_some() {
                    return Err(de::Error::custom("duplicate model in by_model"));
                }
            }
            Ok(out)
        }
    }
    d.deserialize_map(Unique)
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

/// Why the ledger could not be opened.
#[derive(Debug)]
pub(super) enum Refusal {
    Io(io::Error),
    Unsafe(&'static str),
}

impl From<io::Error> for Refusal {
    fn from(e: io::Error) -> Self {
        Refusal::Io(e)
    }
}

impl Ledger {
    /// Open (creating the file and its directory if needed) under an exclusive lock,
    /// waiting at most `timeout` for it.
    pub(super) fn exclusive(path: &Path, timeout: Duration) -> Result<Self, BudgetError> {
        let opened = secure::open(path, true).map_err(|r| refused(path, r))?;
        let (file, created) =
            opened.ok_or_else(|| io_error(path, io::ErrorKind::NotFound.into()))?;
        if created {
            notice_created(path);
        }
        let ledger = Self {
            file,
            path: path.to_owned(),
        };
        ledger.lock(timeout, File::try_lock)?;
        Ok(ledger)
    }

    /// Open under a shared lock for reading; `None` if there is no ledger yet.
    pub(super) fn shared(path: &Path, timeout: Duration) -> Result<Option<Self>, BudgetError> {
        let Some((file, _)) = secure::open(path, false).map_err(|r| refused(path, r))? else {
            return Ok(None);
        };
        let ledger = Self {
            file,
            path: path.to_owned(),
        };
        ledger.lock(timeout, File::try_lock_shared)?;
        Ok(Some(ledger))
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
                    if entry.run_id != rec.run_id || entry.role != rec.role {
                        return Err(bad("run or role differs from its reservation"));
                    }
                    // What the writer produces (`Reservation::record`, D50 e): a release is
                    // free, and a settle's per-model costs sum (saturating) to its cost.
                    let sum = rec
                        .by_model
                        .values()
                        .fold(0, |s: u64, c| s.saturating_add(*c));
                    let consistent = match rec.kind {
                        Kind::Release => cost == 0 && rec.by_model.is_empty(),
                        _ => sum == cost,
                    };
                    if !consistent {
                        return Err(bad("cost does not match its kind or by_model"));
                    }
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
        if let Err(e) = self.write_synced(text.as_bytes()) {
            let _rollback = self
                .file
                .set_len(before)
                .and_then(|()| self.file.sync_data());
            return Err(io_error(&self.path, e));
        }
        Ok(())
    }

    fn write_synced(&mut self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        if let Some(fault) = fault::take() {
            return fault.inject(&mut self.file, bytes);
        }
        self.file.write_all(bytes)?;
        self.file.sync_data()
    }
}

fn io_error(path: &Path, source: io::Error) -> BudgetError {
    BudgetError::Io {
        path: path.to_owned(),
        source,
    }
}

fn refused(path: &Path, r: Refusal) -> BudgetError {
    match r {
        Refusal::Io(e) => io_error(path, e),
        Refusal::Unsafe(reason) => BudgetError::UnsafeLedger {
            path: path.to_owned(),
            reason,
        },
    }
}

/// The manager-required one-line notice when a new ledger file is created, on stderr (in
/// tests, on the writer [`notice_sink::install`] put on this thread, if any).
fn notice_created(path: &Path) {
    #[cfg(test)]
    if notice_sink::with(|out| write_notice(out, path)) {
        return;
    }
    write_notice(&mut io::stderr().lock(), path);
}

/// Test seam: the writer the creation notice goes to on this thread instead of stderr.
#[cfg(test)]
pub(super) mod notice_sink {
    use std::cell::RefCell;
    use std::io::Write;

    thread_local!(static SINK: RefCell<Option<Box<dyn Write>>> = const { RefCell::new(None) });

    pub(in crate::budget) fn install(out: Box<dyn Write>) {
        SINK.with(|s| *s.borrow_mut() = Some(out));
    }

    pub(in crate::budget) fn remove() {
        SINK.with(|s| *s.borrow_mut() = None);
    }

    /// Runs `f` on the installed writer; `false` if there is none.
    pub(super) fn with(f: impl FnOnce(&mut dyn Write)) -> bool {
        SINK.with(|s| match s.borrow_mut().as_mut() {
            Some(out) => {
                f(out.as_mut());
                true
            }
            None => false,
        })
    }
}

/// Writes the creation notice for `path` to `out` (D58 d). A write error (stderr on a closed
/// pipe) is ignored: the notice is informational and must never become a panic. The path is
/// escaped as `arc_build::display_safe` escapes (control and Unicode format characters, the
/// backslash), so it cannot move the cursor, inject terminal sequences or reorder the line.
pub(super) fn write_notice(out: &mut dyn Write, path: &Path) {
    let mut text = String::new();
    for c in path.display().to_string().chars() {
        if c == '\\' {
            text.push_str("\\\\");
        } else if c.is_control() || is_format_char(c) {
            let _ =
                std::fmt::Write::write_fmt(&mut text, format_args!("\\u{{{:x}}}", u32::from(c)));
        } else {
            text.push(c);
        }
    }
    let _ = writeln!(out, "arc: created budget ledger {text}");
}

/// Unicode format characters (category Cf) and U+2028/U+2029: the D37 set `display_safe`
/// escapes (arc-llm cannot depend on arc-build).
fn is_format_char(c: char) -> bool {
    use icu_properties::CodePointMapData;
    use icu_properties::props::GeneralCategory;
    matches!(c, '\u{2028}' | '\u{2029}')
        || CodePointMapData::<GeneralCategory>::new().get(c) == GeneralCategory::Format
}

/// Test seam: make the next append on this thread fail part-way.
#[cfg(test)]
pub(super) mod fault {
    use std::cell::Cell;
    use std::fs::File;
    use std::io::{self, Write};

    #[derive(Debug, Clone, Copy)]
    pub(in crate::budget) enum Fault {
        /// Write half the line, then fail.
        ShortWrite,
        /// Write the whole line, then fail the sync.
        Sync,
    }

    thread_local!(static NEXT: Cell<Option<Fault>> = const { Cell::new(None) });

    pub(in crate::budget) fn arm(f: Fault) {
        NEXT.with(|n| n.set(Some(f)));
    }

    pub(super) fn take() -> Option<Fault> {
        NEXT.with(Cell::take)
    }

    impl Fault {
        pub(super) fn inject(self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
            let n = match self {
                Fault::ShortWrite => bytes.len() / 2,
                Fault::Sync => bytes.len(),
            };
            file.write_all(&bytes[..n])?;
            Err(io::Error::other(format!("injected {self:?} failure")))
        }
    }
}

/// Unix: the directory is created 0700 and opened `O_DIRECTORY|O_NOFOLLOW`; it must be owned
/// by the effective user and not group- or world-writable. The file is opened relative to
/// it with `openat`, `O_NOFOLLOW|O_NONBLOCK` (a planted FIFO cannot hang a read), mode 0600,
/// and must be a regular file owned by the effective user, not group- or world-writable,
/// with one link.
#[cfg(unix)]
pub(super) mod secure {
    use std::fs::{DirBuilder, File};
    use std::io;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::Path;

    use rustix::fs::{self as rfs, FileType, Mode, OFlags, Stat};
    use rustix::io::Errno;

    use super::Refusal;

    fn errno(e: Errno) -> Refusal {
        match e {
            Errno::LOOP | Errno::NOTDIR => Refusal::Unsafe("a symlink or not a directory"),
            Errno::ISDIR => Refusal::Unsafe("not a regular file"),
            e => Refusal::Io(io::Error::from(e)),
        }
    }

    fn owned_private(st: &Stat) -> Result<(), &'static str> {
        if st.st_uid != rustix::process::geteuid().as_raw() {
            Err("not owned by the current user")
        } else if Mode::from_raw_mode(st.st_mode).intersects(Mode::WGRP | Mode::WOTH) {
            Err("group- or world-writable")
        } else {
            Ok(())
        }
    }

    /// The checks on an open ledger file.
    pub(in crate::budget) fn check_file(st: &Stat) -> Result<(), &'static str> {
        if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
            return Err("not a regular file");
        }
        owned_private(st)?;
        if st.st_nlink == 1 {
            Ok(())
        } else {
            Err("has more than one link")
        }
    }

    /// Open the ledger; `Ok(None)` if it (or its directory) does not exist and `write` is
    /// false. With `write`, creates what is missing and returns whether the file is new.
    pub(in crate::budget) fn open(
        path: &Path,
        write: bool,
    ) -> Result<Option<(File, bool)>, Refusal> {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(Refusal::Unsafe("no directory or file name"));
        };
        if write {
            DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let dir_flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC;
        let dir_fd = match rfs::open(dir, dir_flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) if !write => return Ok(None),
            Err(e) => return Err(errno(e)),
        };
        owned_private(&rfs::fstat(&dir_fd).map_err(errno)?).map_err(Refusal::Unsafe)?;
        let base = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let (fd, created) = if write {
            let rw = base | OFlags::RDWR | OFlags::APPEND;
            let new = rw | OFlags::CREATE | OFlags::EXCL;
            match rfs::openat(&dir_fd, name, new, Mode::RUSR | Mode::WUSR) {
                Ok(fd) => (fd, true),
                Err(Errno::EXIST) => (
                    rfs::openat(&dir_fd, name, rw, Mode::empty()).map_err(errno)?,
                    false,
                ),
                Err(e) => return Err(errno(e)),
            }
        } else {
            match rfs::openat(&dir_fd, name, base | OFlags::RDONLY, Mode::empty()) {
                Ok(fd) => (fd, false),
                Err(Errno::NOENT) => return Ok(None),
                Err(e) => return Err(errno(e)),
            }
        };
        check_file(&rfs::fstat(&fd).map_err(errno)?).map_err(Refusal::Unsafe)?;
        if created {
            rfs::fsync(&dir_fd).map_err(errno)?;
        }
        Ok(Some((File::from(fd), created)))
    }
}

#[cfg(not(unix))]
mod secure {
    use std::fs::{self, File, OpenOptions};
    use std::io;
    use std::path::Path;

    use super::Refusal;

    pub(in crate::budget) fn open(
        path: &Path,
        write: bool,
    ) -> Result<Option<(File, bool)>, Refusal> {
        let dir = path.parent().ok_or(Refusal::Unsafe("no directory"))?;
        let mut o = OpenOptions::new();
        o.read(true);
        let (file, created) = if write {
            fs::create_dir_all(dir)?;
            match o.clone().append(true).create_new(true).open(path) {
                Ok(f) => (f, true),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    (o.append(true).open(path)?, false)
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            match o.open(path) {
                Ok(f) => (f, false),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        };
        if !file.metadata()?.is_file() {
            return Err(Refusal::Unsafe("not a regular file"));
        }
        Ok(Some((file, created)))
    }
}

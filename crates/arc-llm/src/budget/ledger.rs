//! The append-only JSONL ledger behind the budget guard (spec M2/03, D18).
//!
//! One line per event, `"v":1`. Lines hold ids, role, model, amounts in micro-dollars,
//! flags and a timestamp; never request or response bodies, headers or keys. Every read
//! validates the whole file: any bad line is a [`BudgetError::Ledger`] (fail closed).

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::BudgetError;
use crate::Role;
use crate::pricing::MicroUsd;

/// Schema version written to, and required on, every line.
const VERSION: u32 = 1;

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

/// One ledger line.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Line {
    pub(super) v: u32,
    /// RFC 3339, UTC.
    pub(super) ts: String,
    pub(super) kind: Kind,
    pub(super) reservation_id: String,
    pub(super) run_id: String,
    /// Role letter (`S`, `B`, `T`, `G`, `J`).
    pub(super) role: String,
    /// Requested model on `reserve` / `release`, serving model on `settle`.
    pub(super) model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) estimate_micro_usd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cost_micro_usd: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) by_model: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) unknown_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) nonstandard: Vec<String>,
}

impl Line {
    pub(super) fn new(
        kind: Kind,
        ts: Timestamp,
        id: &str,
        run: &str,
        role: Role,
        model: &str,
    ) -> Self {
        Self {
            v: VERSION,
            ts: ts.to_string(),
            kind,
            reservation_id: id.to_owned(),
            run_id: run.to_owned(),
            role: role.to_string(),
            model: model.to_owned(),
            estimate_micro_usd: None,
            cost_micro_usd: None,
            by_model: BTreeMap::new(),
            unknown_models: Vec::new(),
            nonstandard: Vec::new(),
        }
    }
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
    /// Open (creating the file and its directory) under an exclusive lock.
    pub(super) fn exclusive(path: &Path) -> Result<Self, BudgetError> {
        let io_err = |source| BudgetError::Io {
            path: path.to_owned(),
            source,
        };
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir).map_err(io_err)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(path)
            .map_err(io_err)?;
        file.lock().map_err(io_err)?;
        Ok(Self {
            file,
            path: path.to_owned(),
        })
    }

    /// Open under a shared lock for reading; `None` if there is no ledger yet.
    pub(super) fn shared(path: &Path) -> Result<Option<Self>, BudgetError> {
        let io_err = |source| BudgetError::Io {
            path: path.to_owned(),
            source,
        };
        let file = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err(e)),
        };
        file.lock_shared().map_err(io_err)?;
        Ok(Some(Self {
            file,
            path: path.to_owned(),
        }))
    }

    /// Every reservation in the file, in order. Any invalid line fails the whole read.
    pub(super) fn entries(&mut self) -> Result<Vec<Entry>, BudgetError> {
        let mut text = String::new();
        self.file
            .read_to_string(&mut text)
            .map_err(|source| BudgetError::Io {
                path: self.path.clone(),
                source,
            })?;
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
            let line: Line = serde_json::from_str(raw).map_err(|e| bad(&e.to_string()))?;
            if line.v != VERSION {
                return Err(bad("unsupported version"));
            }
            let ts: Timestamp = line.ts.parse().map_err(|_| bad("bad timestamp"))?;
            match line.kind {
                Kind::Reserve => {
                    let estimate = line.estimate_micro_usd.ok_or_else(|| bad("no estimate"))?;
                    let role = role_from(&line.role).ok_or_else(|| bad("unknown role"))?;
                    if index.insert(line.reservation_id, entries.len()).is_some() {
                        return Err(bad("duplicate reservation id"));
                    }
                    entries.push(Entry {
                        run_id: line.run_id,
                        role,
                        ts,
                        amount: MicroUsd(estimate),
                        open: true,
                    });
                }
                Kind::Settle | Kind::Release => {
                    let cost = line.cost_micro_usd.ok_or_else(|| bad("no cost"))?;
                    let entry = index
                        .get(&line.reservation_id)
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

    /// Append one line and flush it to disk before returning.
    pub(super) fn append(&mut self, line: &Line) -> Result<(), BudgetError> {
        let io_err = |source| BudgetError::Io {
            path: self.path.clone(),
            source,
        };
        let mut text = serde_json::to_string(line).map_err(|e| io_err(io::Error::other(e)))?;
        text.push('\n');
        self.file.write_all(text.as_bytes()).map_err(io_err)?;
        self.file.sync_data().map_err(io_err)
    }
}

fn role_from(letter: &str) -> Option<Role> {
    Role::ALL.into_iter().find(|r| r.to_string() == letter)
}

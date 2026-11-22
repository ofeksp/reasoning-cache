//! Record/replay transports: deterministic, free tests (`docs/ARCHITECTURE.md#testing`).
//! Replay determinism stands in for T's temperature 0 (§3.4, D9).
//!
//! A fixture is `<dir>/<key>.json` holding a [`Fixture`]: the request JSON and, in order,
//! every response recorded for it in one session (HTTP status and raw body; D50 a). The key
//! is the SHA-256 hex of the canonical request JSON ([`key_of`]). Headers are never stored.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use secrecy::{ExposeSecret, SecretString};
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::client::Latch;
use crate::transport::{RawReply, SendFuture, Transport, TransportError, sealed};
use crate::wire::MessagesRequest;

/// Fixture format version the recorder writes ([`Fixture::v`]); version 1 still loads.
pub const FIXTURE_VERSION: u32 = 2;

/// Largest fixture file replay reads and the recorder writes (D50 c): a response body at
/// the client's 32 MiB cap (D34) escaped to at most twice its size inside the fixture (a
/// JSON body needs one extra byte per `"`, `\` or control character it already escapes),
/// plus 32 MiB for the stored request and the rest of the file.
pub const MAX_FIXTURE_BYTES: usize = 2 * crate::http::MAX_BODY + 32 * 1024 * 1024;

/// Scan work allowed per byte of fixture text (D50 b). A scan does at most about
/// 3 × (1 + [`MAX_NESTED_JSON`]) = 15 units per byte (each nesting level decodes at most
/// the bytes of the level above; each decoded byte is visited once and appended twice),
/// so a well-formed fixture stays under it; the bound is a backstop.
pub const SCAN_WORK_PER_BYTE: usize = 16;
/// Scan work allowed on top of [`SCAN_WORK_PER_BYTE`] (D50 b).
pub const SCAN_WORK_BASE: usize = 64 * 1024;

/// Why [`RecordingTransport`] did not write a fixture (or could not be built).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    /// [`RecordingTransport::new`] got no secrets, or an empty one.
    #[error("recording needs at least one secret (the API key), and none may be empty")]
    NoSecrets,
    /// The fixture contained a secret or a forbidden marker; nothing was written.
    #[error("refusing to write fixture {key}: secret detected")]
    SecretDetected {
        /// Replay key of the exchange.
        key: String,
    },
    /// A body is not valid JSON and contains a backslash (escaped text could hide a secret
    /// from the scan), or scanning would exceed the work bound (D50 b); nothing was written.
    #[error("refusing to write fixture {key}: body cannot be scanned for secrets")]
    Unscannable {
        /// Replay key of the exchange.
        key: String,
    },
    /// The fixture would be larger than replay reads ([`MAX_FIXTURE_BYTES`]); nothing was
    /// written, and earlier responses for the key stay on disk.
    #[error("refusing to write fixture {key}: {bytes} bytes is over the replay cap")]
    TooLarge {
        /// Replay key of the exchange.
        key: String,
        /// Size the fixture would have had.
        bytes: usize,
    },
    /// Serialising or writing the fixture failed; nothing was written.
    #[error("fixture {key}: {message}")]
    Io {
        /// Replay key of the exchange (empty if the request could not be serialised).
        key: String,
        /// What failed.
        message: String,
    },
}

/// Substrings that never appear in a fixture (checked case-insensitively).
const FORBIDDEN: [&str; 2] = ["sk-ant-", "x-api-key"];

/// A request and its recorded responses. Version 2 is
/// `{"v": 2, "request": …, "responses": [{"status": …, "body": …}, …]}` (at least one
/// response); version 1 (`{"v": 1, "request": …, "status": …, "body": …}`) loads as one
/// response. Unknown fields (such as headers) fail to load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "FixtureFile")]
pub struct Fixture {
    /// Format version as stored (the recorder writes [`FIXTURE_VERSION`]).
    pub v: u32,
    /// The request as JSON; its [`key_of`] is the file name.
    pub request: Value,
    /// The responses, in the order they were received.
    pub responses: Vec<Recorded>,
}

/// One recorded response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recorded {
    /// HTTP status. A 2xx replays as [`RawReply`], anything else as [`TransportError::Api`].
    pub status: u16,
    /// Response body exactly as received (2xx), or the error body.
    pub body: String,
}

/// Either fixture version as stored.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    v: u32,
    request: Value,
    status: Option<u16>,
    body: Option<String>,
    responses: Option<Vec<Recorded>>,
}

impl TryFrom<FixtureFile> for Fixture {
    type Error = String;

    fn try_from(f: FixtureFile) -> Result<Self, String> {
        let responses = match (f.v, f.status, f.body, f.responses) {
            (1, Some(status), Some(body), None) => vec![Recorded { status, body }],
            (FIXTURE_VERSION, None, None, Some(r)) if !r.is_empty() => r,
            (v @ (1 | FIXTURE_VERSION), ..) => {
                return Err(format!("malformed version {v} fixture"));
            }
            (v, ..) => return Err(format!("unsupported fixture version {v}")),
        };
        Ok(Self {
            v: f.v,
            request: f.request,
            responses,
        })
    }
}

impl Fixture {
    /// This fixture's replay key, recomputed from [`Fixture::request`].
    pub fn key(&self) -> String {
        key_of(&self.request)
    }
}

impl Recorded {
    fn into_reply(self) -> Result<RawReply, TransportError> {
        if (200..300).contains(&self.status) {
            Ok(RawReply { body: self.body })
        } else {
            Err(TransportError::from_error_body(
                self.status,
                &self.body,
                None,
            ))
        }
    }
}

/// SHA-256 hex (lower case) of `request` written as compact JSON. With `serde_json`'s
/// `preserve_order` feature off (D6) objects are `BTreeMap`s, so keys are sorted and the
/// result does not depend on struct field order; skipped `None` fields are absent.
pub fn key_of(request: &Value) -> String {
    hex::encode(Sha256::digest(request.to_string().as_bytes()))
}

/// The replay key of `req` (see [`key_of`]).
pub fn request_key(req: &MessagesRequest) -> Result<String, TransportError> {
    request_value(req).map(|v| key_of(&v))
}

fn request_value(req: &MessagesRequest) -> Result<Value, TransportError> {
    serde_json::to_value(req).map_err(|e| TransportError::Io(format!("serialising request: {e}")))
}

fn fixture_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.json"))
}

/// Read the fixture at `path`: a regular file (opened non-blocking, so a FIFO cannot hang
/// the read) of at most `cap` bytes, never reading past the cap (D50 c). A missing file is
/// `NotFound`.
fn read_fixture(path: &Path, cap: usize) -> io::Result<Fixture> {
    let file = open_nonblocking(path)?;
    let meta = file.metadata()?;
    let too_big = || io::Error::other(format!("larger than {cap} bytes"));
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let cap64 = u64::try_from(cap).unwrap_or(u64::MAX);
    if meta.len() > cap64 {
        return Err(too_big());
    }
    let mut text = String::new();
    file.take(cap64.saturating_add(1))
        .read_to_string(&mut text)?;
    if text.len() > cap {
        return Err(too_big());
    }
    serde_json::from_str(&text).map_err(io::Error::other)
}

#[cfg(unix)]
fn open_nonblocking(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    Ok(File::from(open(path, flags, Mode::empty())?))
}

#[cfg(not(unix))]
fn open_nonblocking(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Answers from fixture files only. It contains no network code: a missing fixture is
/// [`TransportError::ReplayMiss`]. Free (`is_paid() == false`).
///
/// The n-th lookup of a key returns its n-th recorded response; clones share that order.
/// A lookup past the last response is an [`TransportError::Io`] naming the key and the
/// number of responses, never a repeat (D50 a). Fixture files are read bounded (D50 c).
#[derive(Debug, Clone)]
pub struct ReplayTransport {
    dir: PathBuf,
    /// Responses already returned, per key.
    used: Arc<Mutex<HashMap<String, usize>>>,
}

impl ReplayTransport {
    /// Replay from fixtures in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            used: Arc::default(),
        }
    }

    /// Look `req` up and return its next response. A fixture whose stored request differs
    /// from `req` (hand-edited or stale), a non-regular file and a file over
    /// [`MAX_FIXTURE_BYTES`] are [`TransportError::Io`], never silently used.
    pub fn lookup(&self, req: &MessagesRequest) -> Result<RawReply, TransportError> {
        let request = request_value(req)?;
        let key = key_of(&request);
        let path = fixture_path(&self.dir, &key);
        let io = |e: &dyn fmt::Display| TransportError::Io(format!("{}: {e}", path.display()));
        let fixture = match read_fixture(&path, MAX_FIXTURE_BYTES) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(TransportError::ReplayMiss { key });
            }
            Err(e) => return Err(io(&e)),
        };
        if fixture.request != request {
            return Err(io(&"fixture does not match the request (edited by hand?)"));
        }
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        let n = used.entry(key.clone()).or_default();
        let Some(response) = fixture.responses.into_iter().nth(*n) else {
            return Err(io(&format!(
                "request key {key}: all {n} recorded response(s) already replayed"
            )));
        };
        *n += 1;
        response.into_reply()
    }
}

impl sealed::Sealed for ReplayTransport {}

impl Transport for ReplayTransport {
    fn is_paid(&self) -> bool {
        false
    }

    fn send<'a>(&'a self, req: &'a MessagesRequest) -> SendFuture<'a> {
        Box::pin(async move { self.lookup(req) })
    }
}

/// Wraps a transport and writes each exchange to a fixture. Enabled only by `ARC_RECORD=1`
/// in the client builder (slice M2/04); recording is a live run.
///
/// A 2xx body is stored verbatim. An [`TransportError::Api`] is stored with its status and
/// an error body rebuilt from its fields (headers such as `retry-after` are dropped). Other
/// errors pass through unrecorded.
///
/// **Sessions** (D50 a): one `RecordingTransport` is one session. The n-th exchange with a
/// request key is stored as that key's n-th response: the first one replaces any fixture an
/// older session left, later ones are appended to it (read back from disk: no bodies are
/// kept in memory). After a response of a key could not be written, later responses of
/// that key are refused too, so a fixture never skips one. Two recorders writing the same
/// key at once: the last write wins (not supported).
///
/// **Never writes a secret.** Before every write, the whole fixture is checked for
/// `sk-ant-`, `x-api-key` (any case) and every given secret in:
/// - the literal fixture text and every raw body;
/// - every decoded JSON string (keys and values, every member of an object even if its name
///   repeats) of the request and the bodies, so escaped forms (`-`, `\"`, `\n`,
///   non-ASCII) are caught;
/// - strings that are themselves JSON, decoded and scanned again (up to 4 levels deep);
/// - the concatenation of all decoded strings, and of the values of each field name (e.g.
///   every `text` block, in order; array items count under the array's field), so a key
///   split across strings is caught.
///
/// The scan's work (bytes of decoded strings visited plus bytes appended to the
/// concatenations), and so its memory, is bounded by [`SCAN_WORK_PER_BYTE`] × fixture
/// size + [`SCAN_WORK_BASE`] (D50 b). A body that would exceed it, or that is not valid
/// JSON but contains a backslash, is refused ([`RecordError::Unscannable`]). A fixture over
/// [`MAX_FIXTURE_BYTES`] is refused ([`RecordError::TooLarge`]). The remaining documented
/// exclusion is base64 (or otherwise re-encoded) keys, which are **not** detected.
///
/// **`send` always returns the inner result unchanged**, so a paid reply is never lost to a
/// failed write. Record failures are collected (a record run must check
/// [`RecordingTransport::take_record_errors`]; `LlmClient::finish` does) and, in a client,
/// latch the run (D48).
///
/// Writes are atomic (temp file in `dir` + rename) and are **blocking file IO inside the
/// future**, which is acceptable only because recording is a user-run live job.
#[derive(Debug)]
pub struct RecordingTransport<T> {
    inner: T,
    dir: PathBuf,
    secrets: Vec<SecretString>,
    errors: Mutex<Vec<RecordError>>,
    /// The run's stop latch, set on the first failure (record mode, D48).
    latch: Option<Arc<Latch>>,
    /// Responses written per key in this session; `None` once one could not be written.
    written: Mutex<HashMap<String, Option<usize>>>,
    max_fixture_bytes: usize,
    /// A fixed scan bound instead of the size-derived one (tests).
    scan_limit: Option<usize>,
}

impl<T: Transport> RecordingTransport<T> {
    /// Record calls through `inner` into `dir` (created if missing), refusing to write any
    /// fixture that contains one of `secrets` (the API key at least). Fails with
    /// [`RecordError::NoSecrets`] if `secrets` is empty or any of them is empty.
    pub fn new(
        inner: T,
        dir: impl Into<PathBuf>,
        secrets: Vec<SecretString>,
    ) -> Result<Self, RecordError> {
        if secrets.is_empty() || secrets.iter().any(|s| s.expose_secret().is_empty()) {
            return Err(RecordError::NoSecrets);
        }
        Ok(Self {
            inner,
            dir: dir.into(),
            secrets,
            errors: Mutex::new(Vec::new()),
            latch: None,
            written: Mutex::default(),
            max_fixture_bytes: MAX_FIXTURE_BYTES,
            scan_limit: None,
        })
    }

    /// Also latch `latch` (the run's) on every record failure, so every client of the run
    /// stops before its next attempt even if this one is dropped without `finish` (D48).
    #[must_use]
    pub(crate) fn with_latch(mut self, latch: Arc<Latch>) -> Self {
        self.latch = Some(latch);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_max_fixture_bytes(mut self, max: usize) -> Self {
        self.max_fixture_bytes = max;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_scan_limit(mut self, limit: usize) -> Self {
        self.scan_limit = Some(limit);
        self
    }

    /// Record failures since the last call, oldest first. Empty means every exchange that
    /// should have been recorded was written.
    pub fn take_record_errors(&self) -> Vec<RecordError> {
        std::mem::take(&mut *self.errors.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The oldest record failure, without draining it (the client checks this before each
    /// call so a record run fails early; [`Self::take_record_errors`] still reports it).
    pub fn first_record_error(&self) -> Option<RecordError> {
        self.errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .first()
            .cloned()
    }

    fn record(
        &self,
        request: Value,
        result: &Result<RawReply, TransportError>,
    ) -> Result<(), RecordError> {
        let response = match result {
            Ok(raw) => Recorded {
                status: 200,
                body: raw.body.clone(),
            },
            Err(TransportError::Api {
                status,
                error_type,
                message,
                request_id,
                ..
            }) => {
                let body = json!({
                    "type": "error",
                    "error": {"type": error_type, "message": message},
                    "request_id": request_id,
                });
                Recorded {
                    status: *status,
                    body: body.to_string(),
                }
            }
            Err(_) => return Ok(()),
        };
        let key = key_of(&request);
        // Held across the write, so concurrent exchanges of one key keep their order.
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = written.entry(key.clone()).or_insert(Some(0));
        let outcome = match *slot {
            Some(n) => self.write_nth(&key, request, response, n),
            None => Err(RecordError::Io {
                key,
                message: "an earlier response to this request was not recorded".to_owned(),
            }),
        };
        *slot = slot.filter(|_| outcome.is_ok()).map(|n| n + 1);
        outcome
    }

    /// Store `response` as the `n`-th (0-based) response of `key`.
    fn write_nth(
        &self,
        key: &str,
        request: Value,
        response: Recorded,
        n: usize,
    ) -> Result<(), RecordError> {
        let path = fixture_path(&self.dir, key);
        let io = |message: String| RecordError::Io {
            key: key.to_owned(),
            message,
        };
        let mut fixture = if n == 0 {
            Fixture {
                v: FIXTURE_VERSION,
                request,
                responses: Vec::new(),
            }
        } else {
            let fx = read_fixture(&path, self.max_fixture_bytes)
                .map_err(|e| io(format!("reading back {}: {e}", path.display())))?;
            if fx.v != FIXTURE_VERSION || fx.request != request || fx.responses.len() != n {
                return Err(io("fixture changed on disk during the session".to_owned()));
            }
            fx
        };
        fixture.responses.push(response);
        let text = serde_json::to_string_pretty(&fixture)
            .map_err(|e| io(format!("serialising fixture: {e}")))?;
        if text.len() > self.max_fixture_bytes {
            let (key, bytes) = (key.to_owned(), text.len());
            return Err(RecordError::TooLarge { key, bytes });
        }
        self.check(key, &fixture, &text)?;
        write_atomic(&self.dir, &path, &text).map_err(io)
    }

    /// The secret scan described on [`RecordingTransport`].
    fn check(&self, key: &str, fixture: &Fixture, text: &str) -> Result<(), RecordError> {
        let limit = self.scan_limit.unwrap_or_else(|| scan_limit(text.len()));
        let mut scan = Scan::new(limit);
        let mut unscannable = Strings::new(&mut scan)
            .deserialize(&fixture.request)
            .is_err();
        for r in &fixture.responses {
            // A body we cannot decode may hide escaped text (unicode escapes ...).
            unscannable |= scan.text(&r.body, 0).is_err() && r.body.contains('\\');
        }
        if unscannable || scan.over {
            return Err(RecordError::Unscannable {
                key: key.to_owned(),
            });
        }
        let bodies = fixture.responses.iter().map(|r| r.body.as_str());
        if scan
            .texts()
            .chain(bodies)
            .chain([text])
            .any(|s| self.is_secret(s))
        {
            return Err(RecordError::SecretDetected {
                key: key.to_owned(),
            });
        }
        Ok(())
    }

    fn is_secret(&self, text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        FORBIDDEN.iter().any(|f| lower.contains(f))
            || self
                .secrets
                .iter()
                .any(|s| text.contains(s.expose_secret()))
    }
}

/// Whether `text` may hold `secret` (the live client's key, D50 d): literally, in any
/// string the recorder's scan decodes or concatenates, or (conservatively) when `text` is
/// not valid JSON but contains a backslash, or exceeds the scan bound.
pub(crate) fn may_contain(text: &str, secret: &str) -> bool {
    let mut scan = Scan::new(scan_limit(text.len()));
    let failed = scan.text(text, 0).is_err();
    (failed && (scan.over || text.contains('\\')))
        || scan.texts().chain([text]).any(|s| s.contains(secret))
}

/// How deep the scan follows strings that are themselves JSON.
const MAX_NESTED_JSON: u8 = 4;

/// The scan work bound for a fixture of `len` bytes (D50 b).
fn scan_limit(len: usize) -> usize {
    len.saturating_mul(SCAN_WORK_PER_BYTE)
        .saturating_add(SCAN_WORK_BASE)
}

/// Collects every decoded string of some JSON texts, and the concatenations the secret check
/// runs on, in bounded work (M2-triage M6, M7; D50 b).
#[derive(Debug)]
struct Scan {
    /// Every decoded string, in document order.
    all: String,
    /// Per field name, its decoded strings in order. A field name is copied once.
    by_field: BTreeMap<String, String>,
    /// Bytes visited plus bytes appended (plus field names copied).
    work: usize,
    limit: usize,
    /// Set when a string would have taken `work` past `limit` (it is not taken).
    over: bool,
}

impl Scan {
    fn new(limit: usize) -> Self {
        Self {
            all: String::new(),
            by_field: BTreeMap::new(),
            work: 0,
            limit,
            over: false,
        }
    }

    /// Scan the JSON `text` at nesting `depth`, top-level strings under field `""`.
    fn text(&mut self, text: &str, depth: u8) -> Result<(), serde_json::Error> {
        self.json(text, "", depth)
    }

    fn json(&mut self, text: &str, field: &str, depth: u8) -> Result<(), serde_json::Error> {
        let mut de = serde_json::Deserializer::from_str(text);
        Strings {
            scan: self,
            field,
            depth,
        }
        .deserialize(&mut de)?;
        de.end()
    }

    /// Take the decoded string `s` found under `field`; scan it as JSON too, if it is.
    fn string(&mut self, s: &str, field: &str, depth: u8) -> Result<(), &'static str> {
        let new_field = if self.by_field.contains_key(field) {
            0
        } else {
            field.len()
        };
        let cost = s.len().saturating_mul(3).saturating_add(new_field);
        match self.work.checked_add(cost) {
            Some(w) if w <= self.limit => self.work = w,
            _ => {
                self.over = true;
                return Err("scan work bound exceeded");
            }
        }
        self.all.push_str(s);
        match self.by_field.get_mut(field) {
            Some(v) => v.push_str(s),
            None => {
                self.by_field.insert(field.to_owned(), s.to_owned());
            }
        }
        // Not JSON (or partly): what was visited stays, which only adds to the check.
        if depth < MAX_NESTED_JSON && self.json(s, field, depth + 1).is_err() && self.over {
            return Err("scan work bound exceeded");
        }
        Ok(())
    }

    /// Every text the secret check runs on.
    fn texts(&self) -> impl Iterator<Item = &str> {
        [self.all.as_str()]
            .into_iter()
            .chain(self.by_field.values().map(String::as_str))
    }
}

/// Visits every string of one JSON value: every member of every object (a repeated name
/// included, unlike a `Value`), object keys under field `""`, array items under the array's
/// field.
struct Strings<'a> {
    scan: &'a mut Scan,
    field: &'a str,
    depth: u8,
}

impl<'a> Strings<'a> {
    fn new(scan: &'a mut Scan) -> Self {
        Self {
            scan,
            field: "",
            depth: 0,
        }
    }
}

impl<'de> DeserializeSeed<'de> for Strings<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Strings<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: de::Error>(self, s: &str) -> Result<(), E> {
        self.scan
            .string(s, self.field, self.depth)
            .map_err(E::custom)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let (field, depth) = (self.field, self.depth);
        while seq
            .next_element_seed(Strings {
                scan: &mut *self.scan,
                field,
                depth,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            self.scan
                .string(&key, "", self.depth)
                .map_err(de::Error::custom)?;
            map.next_value_seed(Strings {
                scan: &mut *self.scan,
                field: &key,
                depth: self.depth,
            })?;
        }
        Ok(())
    }
}

/// Write `text` to `path` via a temp file in `dir` and a rename, so readers never see a
/// partial fixture. A failed rename deletes the temp file.
fn write_atomic(dir: &Path, path: &Path, text: &str) -> Result<(), String> {
    let io = |e: io::Error| format!("writing {}: {e}", path.display());
    fs::create_dir_all(dir).map_err(io)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io)?;
    tmp.write_all(text.as_bytes()).map_err(io)?;
    tmp.as_file().sync_all().map_err(io)?;
    tmp.persist(path).map_err(|e| io(e.error))?;
    Ok(())
}

impl<T> sealed::Sealed for RecordingTransport<T> {}

impl<T: Transport> Transport for RecordingTransport<T> {
    fn is_paid(&self) -> bool {
        self.inner.is_paid()
    }

    fn send<'a>(&'a self, req: &'a MessagesRequest) -> SendFuture<'a> {
        Box::pin(async move {
            let result = self.inner.send(req).await;
            let recorded = request_value(req)
                .map_err(|e| RecordError::Io {
                    key: String::new(),
                    message: e.to_string(),
                })
                .and_then(|request| self.record(request, &result));
            if let Err(e) = recorded {
                if let Some(latch) = &self.latch {
                    latch.set(Arc::new(e.clone()));
                }
                self.errors
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(e);
            }
            result
        })
    }
}

#[cfg(test)]
mod tests;

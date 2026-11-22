//! Record/replay transports: deterministic, free tests (`docs/ARCHITECTURE.md#testing`).
//! Replay determinism stands in for T's temperature 0 (§3.4, D9).
//!
//! A fixture is `<dir>/<key>.json` holding a [`Fixture`]: the request JSON and, in order,
//! every response recorded for it in one session (HTTP status, raw body and, for an API
//! error, its `retry-after`; D50 a). The key is the SHA-256 hex of the canonical request
//! JSON ([`key_of`]). Other headers are never stored.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::client::Latch;
use crate::transport::{RawReply, SendFuture, Transport, TransportError, sealed};
use crate::wire::MessagesRequest;

/// Fixture format version the recorder writes ([`Fixture::v`]); version 1 still loads.
pub(crate) const FIXTURE_VERSION: u32 = 2;

/// Largest fixture file replay reads and the recorder writes (D50 c): a JSON response body
/// at the client's 32 MiB cap (D34) escaped to at most twice its size inside the fixture (a
/// JSON body needs one extra byte per `"`, `\` or control character it already escapes),
/// plus 32 MiB for the stored request and the rest of the file. A non-JSON body can escape
/// larger (a control byte becomes `\u00XX`); such a fixture is refused as
/// [`RecordError::TooLarge`].
pub(crate) const MAX_FIXTURE_BYTES: usize = 2 * crate::http::MAX_BODY + 32 * 1024 * 1024;

/// How deep the scan follows strings that are themselves JSON.
const MAX_NESTED_JSON: u8 = 4;

/// Deepest nesting of arrays and objects the scan follows in one JSON text (below
/// `serde_json`'s reader limit of 128, so a fixture the scan accepts can be read back, and
/// the scan never silently stops at that limit). Deeper is incomplete (D50 b).
const MAX_JSON_DEPTH: usize = 100;

/// Scan work allowed per byte of fixture text (D50 b): each nesting level decodes at most
/// the bytes of the level above, and each decoded byte costs at most 5 (visited, appended
/// to two concatenations, and for an object key also looked up and copied once as a field
/// name), plus 1 for a leniently unescaped copy when a string is not decoded completely
/// (broken JSON is partly decoded and also unescaped, at every level); so no fixture can
/// need more than 6 × (1 + [`MAX_NESTED_JSON`]) per byte.
pub(crate) const SCAN_WORK_PER_BYTE: usize = 6 * (1 + MAX_NESTED_JSON as usize);
/// Scan work allowed on top of [`SCAN_WORK_PER_BYTE`] (D50 b).
pub(crate) const SCAN_WORK_BASE: usize = 64 * 1024;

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
    /// The scan could not see every string: a body is not valid JSON and contains a
    /// backslash (escaped text could hide a secret), or JSON nests deeper than the scan
    /// follows, or scanning would exceed the work bound (D50 b); nothing was written.
    #[error("refusing to write fixture {key}: body cannot be scanned for secrets")]
    Unscannable {
        /// Replay key of the exchange.
        key: String,
    },
    /// The fixture would be larger than replay reads; nothing was written, and earlier
    /// responses for the key in this session stay on disk.
    #[error("refusing to write fixture {key}: over the replay cap of {cap} bytes")]
    TooLarge {
        /// Replay key of the exchange.
        key: String,
        /// The cap it would have exceeded.
        cap: usize,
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
/// response; an error response may add `"retry_after_secs"`); version 1
/// (`{"v": 1, "request": …, "status": …, "body": …}`) loads as one response. Both levels
/// must be JSON objects; unknown fields (such as headers) and explicit `null`s fail to load.
/// It always serialises as version 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fixture {
    /// Format version as stored.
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
    /// The error's parsed `retry-after` in seconds, replayed with it, so the client makes
    /// the same retry decision as when it was recorded.
    #[serde(
        rename = "retry_after_secs",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub retry_after: Option<u64>,
}

/// Either fixture version as stored.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    v: u32,
    request: Value,
    #[serde(default, deserialize_with = "present")]
    status: Option<u16>,
    #[serde(default, deserialize_with = "present")]
    body: Option<String>,
    #[serde(default, deserialize_with = "present")]
    responses: Option<Vec<Obj<Recorded>>>,
}

/// An optional field that may be absent but not `null`.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// A struct that must be written as a JSON object (serde's derive also takes an array).
struct Obj<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Obj<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ObjVisitor<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjVisitor<T> {
            type Value = T;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map))
            }
        }
        d.deserialize_map(ObjVisitor(PhantomData)).map(Obj)
    }
}

impl<'de> Deserialize<'de> for Fixture {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let Obj(f) = Obj::<FixtureFile>::deserialize(d)?;
        let responses = match (f.v, f.status, f.body, f.responses) {
            (1, Some(status), Some(body), None) => vec![Recorded {
                status,
                body,
                retry_after: None,
            }],
            (FIXTURE_VERSION, None, None, Some(r))
                if !r.is_empty()
                    && !r
                        .iter()
                        .any(|Obj(r)| r.retry_after.is_some() && r.status / 100 == 2) =>
            {
                r.into_iter().map(|Obj(r)| r).collect()
            }
            (v @ (1 | FIXTURE_VERSION), ..) => {
                return Err(de::Error::custom(format!("malformed version {v} fixture")));
            }
            (v, ..) => {
                return Err(de::Error::custom(format!(
                    "unsupported fixture version {v}"
                )));
            }
        };
        Ok(Self {
            v: f.v,
            request: f.request,
            responses,
        })
    }
}

impl Serialize for Fixture {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct V2<'a> {
            v: u32,
            request: &'a Value,
            responses: &'a [Recorded],
        }
        let (request, responses) = (&self.request, self.responses.as_slice());
        let v = FIXTURE_VERSION;
        V2 {
            v,
            request,
            responses,
        }
        .serialize(s)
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
            let retry_after = self.retry_after.map(Duration::from_secs);
            Err(TransportError::from_error_body(
                self.status,
                &self.body,
                retry_after,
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
    /// from `req` (hand-edited or stale), a non-regular file and a file over the read cap
    /// are [`TransportError::Io`], never silently used.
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
/// A 2xx body is stored verbatim. An [`TransportError::Api`] is stored with its status, an
/// error body rebuilt from its fields and its parsed `retry-after` (other headers are
/// dropped). Other errors pass through unrecorded.
///
/// **Sessions** (D50 a): one `RecordingTransport` is one session. The n-th exchange with a
/// request key (in the order exchanges complete) is stored as that key's n-th response: the
/// first one replaces any fixture an older session left (if it cannot be written, the older
/// fixture is removed, so replay misses rather than serving it), later ones are appended to
/// it (read back from disk: no bodies are kept in memory). After a response of a key could
/// not be written, later responses of that key are refused too, so a fixture never skips
/// one. Two recorders writing the same key at once: the last write wins (not supported).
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
/// The scan's work (bytes of decoded strings visited, appended to the concatenations, and
/// field names looked up or copied), and so its memory, is bounded by
/// [`SCAN_WORK_PER_BYTE`] × fixture size + [`SCAN_WORK_BASE`] (D50 b). A body the scan
/// cannot see completely (over that bound, arrays or objects nested more than 100 deep, or
/// not valid JSON but containing a backslash) is refused ([`RecordError::Unscannable`]). A
/// fixture over the replay read cap is refused ([`RecordError::TooLarge`]) before it is
/// serialised past the cap. Escaped text that is not decoded further also gets a leniently
/// unescaped copy checked (once). The remaining documented exclusion is base64, doubly
/// escaped or otherwise re-encoded keys, which are **not** detected.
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
                retry_after: None,
            },
            Err(TransportError::Api {
                status,
                error_type,
                message,
                request_id,
                retry_after,
            }) => {
                let body = json!({
                    "type": "error",
                    "error": {"type": error_type, "message": message},
                    "request_id": request_id,
                });
                Recorded {
                    status: *status,
                    body: body.to_string(),
                    retry_after: retry_after.map(|d| d.as_secs()),
                }
            }
            Err(_) => return Ok(()),
        };
        let key = key_of(&request);
        // One lock for all keys, held across the write: a key's responses are stored in the
        // order their exchanges complete (accepted for a user-run record job, D50 a).
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = written.entry(key.clone()).or_insert(Some(0));
        let outcome = match *slot {
            Some(0) => self
                .write_nth(&key, request, response, 0)
                .map_err(|e| self.remove_stale(&key, e)),
            Some(n) => self.write_nth(&key, request, response, n),
            None => Err(RecordError::Io {
                key,
                message: "an earlier response to this request was not recorded".to_owned(),
            }),
        };
        *slot = slot.filter(|_| outcome.is_ok()).map(|n| n + 1);
        outcome
    }

    /// The first response of `key` failed with `e`: remove an older session's fixture, so
    /// replay misses instead of serving it.
    fn remove_stale(&self, key: &str, e: RecordError) -> RecordError {
        match fs::remove_file(fixture_path(&self.dir, key)) {
            Ok(()) => e,
            Err(rm) if rm.kind() == ErrorKind::NotFound => e,
            Err(rm) => RecordError::Io {
                key: key.to_owned(),
                message: format!("{e}; the older fixture could not be removed: {rm}"),
            },
        }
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
        let cap = self.max_fixture_bytes;
        let mut out = Capped {
            buf: Vec::new(),
            cap,
        };
        if let Err(e) = serde_json::to_writer_pretty(&mut out, &fixture) {
            if e.is_io() {
                let key = key.to_owned();
                return Err(RecordError::TooLarge { key, cap });
            }
            return Err(io(format!("serialising fixture: {e}")));
        }
        let text = String::from_utf8(out.buf).map_err(|e| io(e.to_string()))?;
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
            unscannable |= scan.text(&r.body).is_err() && r.body.contains('\\');
        }
        if unscannable || scan.incomplete {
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

/// A writer that refuses to grow past `cap` bytes (an IO error), so an oversized fixture is
/// never materialised.
struct Capped {
    buf: Vec<u8>,
    cap: usize,
}

impl io::Write for Capped {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.buf.len().saturating_add(b.len()) > self.cap {
            return Err(io::Error::other("over the fixture cap"));
        }
        self.buf.extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Whether `text` may hold `secret` (the live client's key, D50 d): literally, in any
/// string the recorder's scan decodes or concatenates, or (conservatively) when the scan
/// cannot see all of `text` (not valid JSON but containing a backslash, too deep, or over
/// the scan bound).
pub(crate) fn may_contain(text: &str, secret: &str) -> bool {
    let mut scan = Scan::new(scan_limit(text.len()));
    let failed = scan.text(text).is_err();
    (failed && (scan.incomplete || text.contains('\\')))
        || scan.texts().chain([text]).any(|s| s.contains(secret))
}

/// The scan work bound for a fixture of `len` bytes (D50 b).
fn scan_limit(len: usize) -> usize {
    len.saturating_mul(SCAN_WORK_PER_BYTE)
        .saturating_add(SCAN_WORK_BASE)
}

/// `s` with its valid JSON string escapes decoded (`\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`,
/// `\t`, `\uXXXX` incl. surrogate pairs); anything else is kept as it is (D50 b).
fn unescape(s: &str) -> String {
    // The `\uXXXX` escape at the start of `s`, as a number.
    let hex = |s: &str| {
        let h = s.strip_prefix("\\u")?.get(..4)?;
        let ok = h.bytes().all(|b| b.is_ascii_hexdigit());
        ok.then(|| u32::from_str_radix(h, 16).ok())?
    };
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('\\') {
        out.push_str(rest.get(..i).unwrap_or_default());
        rest = rest.get(i..).unwrap_or_default();
        let (c, used) = match (rest.as_bytes().get(1), hex(rest)) {
            (Some(b'"'), _) => (Some('"'), 2),
            (Some(b'\\'), _) => (Some('\\'), 2),
            (Some(b'/'), _) => (Some('/'), 2),
            (Some(b'b'), _) => (Some('\u{8}'), 2),
            (Some(b'f'), _) => (Some('\u{c}'), 2),
            (Some(b'n'), _) => (Some('\n'), 2),
            (Some(b'r'), _) => (Some('\r'), 2),
            (Some(b't'), _) => (Some('\t'), 2),
            (_, Some(hi @ 0xD800..0xDC00)) => match rest.get(6..).and_then(hex) {
                Some(lo @ 0xDC00..0xE000) => {
                    let c = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                    (char::from_u32(c), 12)
                }
                _ => (None, 1),
            },
            (_, Some(u)) => (char::from_u32(u), 6),
            _ => (None, 1),
        };
        out.push(c.unwrap_or('\\'));
        rest = rest
            .get(if c.is_some() { used } else { 1 }..)
            .unwrap_or_default();
    }
    out.push_str(rest);
    out
}

/// Why the scan stopped before seeing everything.
const INCOMPLETE: &str = "scan incomplete (work or depth bound)";

/// Collects every decoded string of some JSON texts, and the concatenations the secret check
/// runs on, in bounded work (M2-triage M6, M7; D50 b).
#[derive(Debug)]
struct Scan {
    /// Every decoded string, in document order.
    all: String,
    /// Field name → index into `by_field`; each name is looked up once per object member.
    fields: HashMap<String, usize>,
    /// Per field, its decoded strings in order (index 0: keys and top-level strings).
    by_field: Vec<String>,
    /// Leniently unescaped copies of strings with a backslash that were not decoded.
    unescaped: String,
    /// Bytes visited, appended, and field names looked up or copied.
    work: usize,
    limit: usize,
    /// Set when the scan stopped early: a string would have taken `work` past `limit`
    /// (it is not taken), or JSON nested deeper than [`MAX_JSON_DEPTH`].
    incomplete: bool,
}

impl Scan {
    fn new(limit: usize) -> Self {
        Self {
            all: String::new(),
            fields: HashMap::from([(String::new(), 0)]),
            by_field: vec![String::new()],
            unescaped: String::new(),
            work: 0,
            limit,
            incomplete: false,
        }
    }

    /// Scan the JSON `text`, top-level strings under field 0.
    fn text(&mut self, text: &str) -> Result<(), serde_json::Error> {
        self.json(text, 0, 0)
    }

    fn json(&mut self, text: &str, field: usize, depth: u8) -> Result<(), serde_json::Error> {
        let mut de = serde_json::Deserializer::from_str(text);
        Strings {
            scan: self,
            field,
            depth,
            nest: 0,
        }
        .deserialize(&mut de)?;
        de.end()
    }

    fn charge(&mut self, n: usize) -> Result<(), &'static str> {
        match self.work.checked_add(n) {
            Some(w) if w <= self.limit => {
                self.work = w;
                Ok(())
            }
            _ => {
                self.incomplete = true;
                Err(INCOMPLETE)
            }
        }
    }

    /// The index of field `name` (one lookup, and one copy the first time).
    fn field(&mut self, name: &str) -> Result<usize, &'static str> {
        self.charge(name.len())?;
        if let Some(&i) = self.fields.get(name) {
            return Ok(i);
        }
        self.charge(name.len())?;
        let i = self.by_field.len();
        self.fields.insert(name.to_owned(), i);
        self.by_field.push(String::new());
        Ok(i)
    }

    /// Take the decoded string `s` found under `field`; scan it as JSON too, if it is.
    fn string(&mut self, s: &str, field: usize, depth: u8) -> Result<(), &'static str> {
        self.charge(s.len().saturating_mul(3))?;
        self.all.push_str(s);
        if let Some(v) = self.by_field.get_mut(field) {
            v.push_str(s);
        }
        // Not JSON (or partly): what was visited stays, which only adds to the check. A scan
        // stopped by a bound is not "not JSON": it stops the whole scan.
        let decoded = depth < MAX_NESTED_JSON && self.json(s, field, depth + 1).is_ok();
        if self.incomplete {
            return Err(INCOMPLETE);
        }
        // Escaped text that is not decoded further (prose, broken JSON): also check a
        // leniently unescaped copy. It only adds a view, so code and LaTeX are not refused.
        if !decoded && s.contains('\\') {
            self.charge(s.len())?;
            self.unescaped.push_str(&unescape(s));
        }
        Ok(())
    }

    /// Every text the secret check runs on.
    fn texts(&self) -> impl Iterator<Item = &str> {
        [self.all.as_str(), self.unescaped.as_str()]
            .into_iter()
            .chain(self.by_field.iter().map(String::as_str))
    }
}

/// Visits every string of one JSON value: every member of every object (a repeated name
/// included, unlike a `Value`), object keys under field 0, array items under the array's
/// field. `nest` counts the arrays and objects around it.
struct Strings<'a> {
    scan: &'a mut Scan,
    field: usize,
    depth: u8,
    nest: usize,
}

impl<'a> Strings<'a> {
    fn new(scan: &'a mut Scan) -> Self {
        Self {
            scan,
            field: 0,
            depth: 0,
            nest: 0,
        }
    }

    /// The nesting of this array's or object's members, or an error past [`MAX_JSON_DEPTH`].
    fn enter<E: de::Error>(&mut self) -> Result<usize, E> {
        if self.nest >= MAX_JSON_DEPTH {
            self.scan.incomplete = true;
            return Err(E::custom(INCOMPLETE));
        }
        Ok(self.nest + 1)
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

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        let nest = self.enter()?;
        let (field, depth) = (self.field, self.depth);
        while seq
            .next_element_seed(Strings {
                scan: &mut *self.scan,
                field,
                depth,
                nest,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        let nest = self.enter()?;
        while let Some(key) = map.next_key::<String>()? {
            self.scan
                .string(&key, 0, self.depth)
                .map_err(de::Error::custom)?;
            let field = self.scan.field(&key).map_err(de::Error::custom)?;
            map.next_value_seed(Strings {
                scan: &mut *self.scan,
                field,
                depth: self.depth,
                nest,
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

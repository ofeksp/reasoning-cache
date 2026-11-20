//! Record/replay transports: deterministic, free tests (`docs/ARCHITECTURE.md#testing`).
//! Replay determinism stands in for T's temperature 0 (§3.4, D9).
//!
//! A fixture is `<dir>/<key>.json` holding a [`Fixture`]: the request JSON, the HTTP status
//! and the raw response body. The key is the SHA-256 hex of the canonical request JSON
//! ([`key_of`]). Headers are never stored.

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::transport::{RawReply, SendFuture, Transport, TransportError, sealed};
use crate::wire::MessagesRequest;

/// Current fixture format version ([`Fixture::v`]).
pub const FIXTURE_VERSION: u32 = 1;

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

/// One recorded exchange. `deny_unknown_fields` means a fixture carrying anything else,
/// such as headers, fails to load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixture {
    /// Format version, [`FIXTURE_VERSION`].
    pub v: u32,
    /// The request as JSON; its [`key_of`] is the file name.
    pub request: Value,
    /// HTTP status. A 2xx replays as [`RawReply`], anything else as [`TransportError::Api`].
    pub status: u16,
    /// Response body exactly as received (2xx), or the error body.
    pub body: String,
}

impl Fixture {
    /// This fixture's replay key, recomputed from [`Fixture::request`].
    pub fn key(&self) -> String {
        key_of(&self.request)
    }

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

/// Answers from fixture files only. It contains no network code: a missing fixture is
/// [`TransportError::ReplayMiss`]. Free (`is_paid() == false`).
#[derive(Debug, Clone)]
pub struct ReplayTransport {
    dir: PathBuf,
}

impl ReplayTransport {
    /// Replay from fixtures in `dir`.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Look `req` up. A fixture whose stored request differs from `req` (hand-edited or
    /// stale) is an [`TransportError::Io`], never silently used.
    pub fn lookup(&self, req: &MessagesRequest) -> Result<RawReply, TransportError> {
        let request = request_value(req)?;
        let key = key_of(&request);
        let path = fixture_path(&self.dir, &key);
        let io = |e: &dyn std::fmt::Display| TransportError::Io(format!("{}: {e}", path.display()));
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(TransportError::ReplayMiss { key });
            }
            Err(e) => return Err(io(&e)),
        };
        let fixture: Fixture = serde_json::from_str(&text).map_err(|e| io(&e))?;
        if fixture.v != FIXTURE_VERSION {
            return Err(io(&format!("unsupported fixture version {}", fixture.v)));
        }
        if fixture.request != request {
            return Err(io(&"fixture does not match the request (edited by hand?)"));
        }
        fixture.into_reply()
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

/// Wraps a transport and writes each exchange as a fixture. Enabled only by `ARC_RECORD=1`
/// in the client builder (slice M2/04); recording is a live run.
///
/// A 2xx body is stored verbatim. An [`TransportError::Api`] is stored with its status and
/// an error body rebuilt from its fields (headers such as `retry-after` are dropped). Other
/// errors pass through unrecorded.
///
/// **Never writes a secret.** Before writing, the fixture is checked for `sk-ant-`,
/// `x-api-key` (any case) and every given secret, both in the literal fixture text and in
/// every decoded JSON string (keys and values) of the request and of the body, so escaped
/// forms (`-`, `\"`, `\n`, non-ASCII) are caught too. Base64- or otherwise re-encoded
/// keys are **not** detected. On a match nothing is written.
///
/// **`send` always returns the inner result unchanged**, so a paid reply is never lost to a
/// failed write. Record failures (secret detected, IO) are collected instead: a record run
/// must check [`RecordingTransport::take_record_errors`] and fail if it is non-empty (slice
/// M2/04's record mode does this at the end of the run).
///
/// Writes are atomic (temp file in `dir` + rename) and are **blocking file IO inside the
/// future**, which is acceptable only because recording is a user-run live job.
#[derive(Debug)]
pub struct RecordingTransport<T> {
    inner: T,
    dir: PathBuf,
    secrets: Vec<SecretString>,
    errors: Mutex<Vec<RecordError>>,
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
        })
    }

    /// Record failures since the last call, oldest first. Empty means every exchange that
    /// should have been recorded was written.
    pub fn take_record_errors(&self) -> Vec<RecordError> {
        std::mem::take(&mut *self.errors.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn record(
        &self,
        request: Value,
        result: &Result<RawReply, TransportError>,
    ) -> Result<(), RecordError> {
        let (status, body) = match result {
            Ok(raw) => (200, raw.body.clone()),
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
                (*status, body.to_string())
            }
            Err(_) => return Ok(()),
        };
        let fixture = Fixture {
            v: FIXTURE_VERSION,
            request,
            status,
            body,
        };
        let key = fixture.key();
        let text = serde_json::to_string_pretty(&fixture).map_err(|e| RecordError::Io {
            key: key.clone(),
            message: format!("serialising fixture: {e}"),
        })?;
        let mut strings = vec![text.as_str(), fixture.body.as_str()];
        let body = serde_json::from_str::<Value>(&fixture.body).ok();
        for v in [Some(&fixture.request), body.as_ref()]
            .into_iter()
            .flatten()
        {
            collect_strings(v, &mut strings);
        }
        if strings.iter().any(|s| self.is_secret(s)) {
            return Err(RecordError::SecretDetected { key });
        }
        write_atomic(&self.dir, &fixture_path(&self.dir, &key), &text)
            .map_err(|message| RecordError::Io { key, message })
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

/// Push every decoded string in `v` (object keys and string values) onto `out`.
fn collect_strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Array(a) => a.iter().for_each(|v| collect_strings(v, out)),
        Value::Object(m) => {
            for (k, v) in m {
                out.push(k);
                collect_strings(v, out);
            }
        }
        _ => {}
    }
}

/// Write `text` to `path` via a temp file in `dir` and a rename, so readers never see a
/// partial fixture. A failed rename deletes the temp file.
fn write_atomic(dir: &Path, path: &Path, text: &str) -> Result<(), String> {
    let io = |e: std::io::Error| format!("writing {}: {e}", path.display());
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

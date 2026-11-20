//! Record/replay transports: deterministic, free tests (`docs/ARCHITECTURE.md#testing`).
//! Replay determinism stands in for T's temperature 0 (§3.4, D9).
//!
//! A fixture is `<dir>/<key>.json` holding a [`Fixture`]: the request JSON, the HTTP status
//! and the raw response body. The key is the SHA-256 hex of the canonical request JSON
//! ([`key_of`]). Headers are never stored.

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::transport::{RawReply, SendFuture, Transport, TransportError, sealed};
use crate::wire::MessagesRequest;

/// Current fixture format version ([`Fixture::v`]).
pub const FIXTURE_VERSION: u32 = 1;

/// Error returned when a fixture about to be written contains a secret.
const SECRET_DETECTED: &str = "refusing to write fixture: secret detected";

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
        if fixture.v != FIXTURE_VERSION || fixture.request != request {
            return Err(io(
                &"fixture does not match the request (version, or edited by hand)",
            ));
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
        let reply = self.lookup(req);
        Box::pin(async move { reply })
    }
}

/// Wraps a transport and writes each exchange as a fixture. Enabled only by `ARC_RECORD=1`
/// in the client builder (slice M2/04); recording is a live run.
///
/// A 2xx body is stored verbatim. An [`TransportError::Api`] is stored with its status and
/// an error body rebuilt from its fields (headers such as `retry-after` are dropped). Other
/// errors pass through unrecorded. Before writing, the fixture is checked for `sk-ant-`,
/// `x-api-key` (any case) and every given secret; on a match nothing is written and the
/// call fails with [`TransportError::Io`]. Writes are atomic (temp file + rename).
#[derive(Debug)]
pub struct RecordingTransport<T> {
    inner: T,
    dir: PathBuf,
    secrets: Vec<SecretString>,
}

impl<T: Transport> RecordingTransport<T> {
    /// Record calls through `inner` into `dir` (created if missing), refusing to write any
    /// fixture that contains one of `secrets` (e.g. the API key).
    pub fn new(inner: T, dir: impl Into<PathBuf>, secrets: Vec<SecretString>) -> Self {
        Self {
            inner,
            dir: dir.into(),
            secrets,
        }
    }

    fn record(
        &self,
        request: Value,
        result: &Result<RawReply, TransportError>,
    ) -> Result<(), TransportError> {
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
        let text = serde_json::to_string_pretty(&fixture)
            .map_err(|e| TransportError::Io(format!("serialising fixture: {e}")))?;
        // Check the unescaped body too, in case a secret contains JSON-escaped characters.
        if self.contains_secret(&text) || self.contains_secret(&fixture.body) {
            return Err(TransportError::Io(SECRET_DETECTED.to_owned()));
        }
        write_atomic(&self.dir, &fixture_path(&self.dir, &fixture.key()), &text)
    }

    fn contains_secret(&self, text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        FORBIDDEN.iter().any(|f| lower.contains(f))
            || self.secrets.iter().any(|s| {
                let s = s.expose_secret();
                !s.is_empty() && text.contains(s)
            })
    }
}

/// Write `text` to `path` via a temp file in `dir` and a rename, so readers never see a
/// partial fixture.
fn write_atomic(dir: &Path, path: &Path, text: &str) -> Result<(), TransportError> {
    let io = |e: std::io::Error| TransportError::Io(format!("writing {}: {e}", path.display()));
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

    /// Note: fixture writes are blocking file IO inside the future (small files, record
    /// runs only).
    fn send<'a>(&'a self, req: &'a MessagesRequest) -> SendFuture<'a> {
        Box::pin(async move {
            let request = request_value(req)?;
            let result = self.inner.send(req).await;
            self.record(request, &result)?;
            result
        })
    }
}

#[cfg(test)]
mod tests;

//! The real Anthropic Messages API transport (spec M2/04; D7, D17, D19, D34).
//!
//! Crate-private on purpose: the only way to use it is [`crate::LlmClient::live_from_env`],
//! which always puts the budget guard in front of it.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use reqwest::header::{CONTENT_TYPE, HeaderValue, RETRY_AFTER};
use reqwest::{Client, Response, Url, redirect};
use secrecy::{ExposeSecret, SecretString};
use url::Host;

use crate::client::SetupError;
use crate::transport::{RawReply, SendFuture, Transport, TransportError, sealed};
use crate::wire::MessagesRequest;

/// API key variable, read through the injected lookup.
pub(crate) const API_KEY_ENV: &str = "ANTHROPIC_API_KEY";
/// Base URL override; must be `https://` (or loopback `http://` for tests).
pub(crate) const BASE_URL_ENV: &str = "ANTHROPIC_BASE_URL";
/// Whole-request timeout in seconds (D19, default 600).
pub(crate) const TIMEOUT_ENV: &str = "ARC_HTTP_TIMEOUT_SECS";
const DEFAULT_BASE: &str = "https://api.anthropic.com";
const API_VERSION: &str = "2026-10-21";
/// Sent only when the request has server-side fallbacks (D17).
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
pub(crate) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);
/// A connect that takes longer fails as `sent: false` (released), not as a whole-request
/// timeout (held open).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest response body read (2xx or error); larger is `Network { sent: true }`.
pub(crate) const MAX_BODY: usize = 32 * 1024 * 1024;

/// `POST {base}/v1/messages`, non-streaming. The key header is validated once, marked
/// sensitive and added per request (never a default header). Redirects are not followed
/// and no proxy is used, so the key only ever goes to the configured host.
pub(crate) struct HttpTransport {
    client: Client,
    url: Url,
    /// `scheme://host[:port]`: all that `Debug` and errors show (a gateway base path may
    /// carry an account segment).
    origin: String,
    key: SecretString,
    key_header: HeaderValue,
    pub(crate) timeout: Duration,
    pub(crate) max_body: usize,
}

impl fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTransport")
            .field("origin", &self.origin)
            .field("key", &"[redacted]")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl HttpTransport {
    /// `ANTHROPIC_API_KEY` (required), `ANTHROPIC_BASE_URL` and `ARC_HTTP_TIMEOUT_SECS` via
    /// `lookup`. Blank values count as unset.
    pub(crate) fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SetupError> {
        let get = |k: &str| lookup(k).filter(|v| !v.trim().is_empty());
        let key = get(API_KEY_ENV).ok_or(SetupError::MissingKey)?;
        let base = get(BASE_URL_ENV).unwrap_or_else(|| DEFAULT_BASE.to_owned());
        let timeout = match get(TIMEOUT_ENV) {
            None => DEFAULT_TIMEOUT,
            Some(v) => match v.trim().parse::<u64>() {
                Ok(s) if s > 0 => Duration::from_secs(s),
                _ => return Err(SetupError::BadTimeout { value: v }),
            },
        };
        Self::new(&base, SecretString::from(key), timeout)
    }

    /// Validate `base` and the key, and build the client.
    pub(crate) fn new(
        base: &str,
        key: SecretString,
        timeout: Duration,
    ) -> Result<Self, SetupError> {
        Self::with_builder(base, key, timeout, Client::builder())
    }

    /// [`Self::new`] on top of `builder`. Tests pass a builder with a proxy already set (as
    /// reqwest would pick one up from `HTTP_PROXY` / `ALL_PROXY`) to prove `no_proxy` drops it.
    fn with_builder(
        base: &str,
        key: SecretString,
        timeout: Duration,
        builder: reqwest::ClientBuilder,
    ) -> Result<Self, SetupError> {
        let base = check_base(base)?;
        // An empty key would redact everywhere; a padded one would be trimmed by the server
        // but not by the redaction (D50 d).
        let k = key.expose_secret();
        if k.is_empty() || k.trim() != k {
            return Err(SetupError::InvalidKey);
        }
        let mut key_header =
            HeaderValue::from_str(key.expose_secret()).map_err(|_| SetupError::InvalidKey)?;
        key_header.set_sensitive(true);
        let client = builder
            .timeout(timeout)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(redirect::Policy::none())
            // Neither the API nor the loopback test servers need a proxy; this also drops any
            // proxy reqwest would take from the environment.
            .no_proxy()
            // `localhost` always means this machine, whatever the resolver says.
            .resolve("localhost", SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .build()
            .map_err(|e| SetupError::HttpClient(e.to_string()))?;
        let url = base
            .join("v1/messages")
            .map_err(|_| SetupError::BadBaseUrl {
                reason: "cannot append v1/messages".to_owned(),
            })?;
        let origin = url.origin().ascii_serialization();
        Ok(Self {
            client,
            url,
            origin,
            key,
            key_header,
            timeout,
            max_body: MAX_BODY,
        })
    }

    /// The API key, for [`crate::RecordingTransport`]'s secret scan.
    pub(crate) fn key(&self) -> &SecretString {
        &self.key
    }

    #[cfg(test)]
    pub(crate) fn key_header(&self) -> &HeaderValue {
        &self.key_header
    }

    /// Read at most `max_body` bytes of body. Any failure here comes after the request was
    /// sent.
    async fn read_body(&self, mut resp: Response) -> Result<Vec<u8>, TransportError> {
        let max = self.max_body;
        let too_big = || TransportError::Network {
            message: format!("response body larger than {max} bytes"),
            sent: true,
        };
        if resp
            .content_length()
            .is_some_and(|n| usize::try_from(n).map_or(true, |n| n > max))
        {
            return Err(too_big());
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| self.network(e))? {
            if buf.len() + chunk.len() > max {
                return Err(too_big());
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    }

    /// A reqwest failure as [`TransportError::Network`], showing only the origin (no path).
    /// `sent: false` only when the request provably never left: a connector failure (DNS,
    /// TCP connect incl. the 10 s connect timeout, TLS handshake: reqwest's `is_connect()`),
    /// or a request that could not be built. Everything else, including any other timeout,
    /// a body read error and a drop after writing, is `sent: true` (may be billed).
    fn network(&self, e: reqwest::Error) -> TransportError {
        let sent = !(e.is_connect() || e.is_builder());
        let e = e.without_url();
        let mut message = format!("{}: {e}", self.origin);
        let mut source = std::error::Error::source(&e);
        while let Some(s) = source {
            message.push_str(": ");
            message.push_str(&s.to_string());
            source = s.source();
        }
        TransportError::Network { message, sent }
    }

    async fn post(&self, req: &MessagesRequest) -> Result<RawReply, TransportError> {
        let mut builder = self
            .client
            .post(self.url.clone())
            .header("x-api-key", self.key_header.clone())
            .header("anthropic-version", API_VERSION)
            .header(CONTENT_TYPE, "application/json")
            .json(req);
        if req.fallbacks.as_ref().is_some_and(|f| !f.is_empty()) {
            builder = builder.header("anthropic-beta", FALLBACK_BETA);
        }
        let resp = builder.send().await.map_err(|e| self.network(e))?;
        let status = resp.status();
        let retry_after = resp
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let bytes = self.read_body(resp).await?;
        let code = status.as_u16();
        if status.is_success() {
            // A reply is the API's only as sent: a non-UTF-8 body is never decoded lossily,
            // and it came after sending, so it may be billed (A3, D34, D48).
            return String::from_utf8(bytes)
                .map(|body| RawReply { body })
                .map_err(|_| TransportError::Network {
                    message: format!("HTTP {code} body is not UTF-8"),
                    sent: true,
                });
        }
        // An error body is the API's only as sent: invalid UTF-8 is a non-API body (D48).
        let body = String::from_utf8(bytes).unwrap_or_default();
        if status.is_redirection() {
            // Never followed. A gateway may have forwarded (and billed) the call before
            // answering, e.g. 303 See Other, so it counts as sent: not retried, held open.
            return Err(TransportError::Network {
                message: format!("HTTP {code} redirect (not followed)"),
                sent: true,
            });
        }
        match TransportError::from_error_body(code, &body, retry_after) {
            // Not the API's error shape (e.g. a gateway 502/504): the API may already have
            // processed and billed the call, so it counts as sent and is not retried.
            TransportError::Decode { .. } => Err(TransportError::Network {
                message: format!("HTTP {code} with non-API body"),
                sent: true,
            }),
            e => Err(e),
        }
    }
}

/// `https://` anywhere, or `http://` only to a loopback IP or `localhost` (test servers;
/// `localhost` is pinned to 127.0.0.1), so the key is never sent in clear text over a
/// network. Errors show only the scheme and host, never credentials or the path.
fn check_base(base: &str) -> Result<Url, SetupError> {
    let mut url = Url::parse(base).map_err(|_| SetupError::BadBaseUrl {
        reason: "not a valid URL".to_owned(),
    })?;
    let shown = format!("{}://{}", url.scheme(), url.host_str().unwrap_or(""));
    let bad = |why: &str| SetupError::BadBaseUrl {
        reason: format!("{shown}: {why}"),
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("must not contain credentials"));
    }
    let loopback = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(d)) => d == "localhost",
        None => false,
    };
    match url.scheme() {
        "https" if url.host().is_some() => {}
        "http" if loopback => {}
        _ => {
            return Err(bad(
                "must be https:// (http:// only for a loopback address or localhost)",
            ));
        }
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

impl sealed::Sealed for HttpTransport {}

impl Transport for HttpTransport {
    fn is_paid(&self) -> bool {
        true
    }

    fn send<'a>(&'a self, req: &'a MessagesRequest) -> SendFuture<'a> {
        Box::pin(self.post(req))
    }
}

#[cfg(test)]
pub(crate) mod tests;

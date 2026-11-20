//! The real Anthropic Messages API transport (spec M2/04; D7, D17, D19).
//!
//! Crate-private on purpose: the only way to use it is [`crate::LlmClient::live_from_env`],
//! which always puts the budget guard in front of it.

use std::fmt;
use std::time::Duration;

use reqwest::header::{CONTENT_TYPE, HeaderValue, RETRY_AFTER};
use reqwest::{Client, Url, redirect};
use secrecy::{ExposeSecret, SecretString};

use crate::client::LlmError;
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

/// `POST {base}/v1/messages`, non-streaming. The key is added per request (never as a
/// default header) and marked sensitive; redirects are not followed, so the key is only
/// ever sent to the configured host.
pub(crate) struct HttpTransport {
    client: Client,
    url: Url,
    key: SecretString,
}

impl fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTransport")
            .field("url", &self.url.as_str())
            .field("key", &"[redacted]")
            .finish_non_exhaustive()
    }
}

impl HttpTransport {
    /// `ANTHROPIC_API_KEY` (required), `ANTHROPIC_BASE_URL` and `ARC_HTTP_TIMEOUT_SECS` via
    /// `lookup`. Blank values count as unset.
    pub(crate) fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, LlmError> {
        let get = |k: &str| lookup(k).filter(|v| !v.trim().is_empty());
        let key =
            get(API_KEY_ENV).ok_or_else(|| LlmError::Setup(format!("{API_KEY_ENV} is not set")))?;
        let base = get(BASE_URL_ENV).unwrap_or_else(|| DEFAULT_BASE.to_owned());
        let timeout = match get(TIMEOUT_ENV) {
            None => DEFAULT_TIMEOUT,
            Some(v) => match v.trim().parse::<u64>() {
                Ok(s) if s > 0 => Duration::from_secs(s),
                _ => {
                    let msg = format!("{TIMEOUT_ENV}={v:?}: expected whole seconds > 0");
                    return Err(LlmError::Setup(msg));
                }
            },
        };
        Self::new(&base, SecretString::from(key), timeout)
    }

    /// Validate `base` and the key, and build the client.
    pub(crate) fn new(base: &str, key: SecretString, timeout: Duration) -> Result<Self, LlmError> {
        let base = check_base(base)?;
        if HeaderValue::from_str(key.expose_secret()).is_err() {
            let msg = format!("{API_KEY_ENV} is not a valid HTTP header value");
            return Err(LlmError::Setup(msg));
        }
        let mut builder = Client::builder()
            .timeout(timeout)
            .redirect(redirect::Policy::none());
        if base.scheme() == "http" {
            // Loopback test server: never route it (or the key) through a proxy.
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| LlmError::Setup(format!("building the HTTP client: {e}")))?;
        let url = base
            .join("v1/messages")
            .map_err(|e| LlmError::Setup(format!("{BASE_URL_ENV}: {e}")))?;
        Ok(Self { client, url, key })
    }

    /// The API key, for [`crate::RecordingTransport`]'s secret scan.
    pub(crate) fn key(&self) -> &SecretString {
        &self.key
    }

    async fn post(&self, req: &MessagesRequest) -> Result<RawReply, TransportError> {
        let mut key = HeaderValue::from_str(self.key.expose_secret()).map_err(|_| {
            TransportError::Network {
                message: format!("{API_KEY_ENV} is not a valid HTTP header value"),
                sent: false,
            }
        })?;
        key.set_sensitive(true);
        let mut builder = self
            .client
            .post(self.url.clone())
            .header("x-api-key", key)
            .header("anthropic-version", API_VERSION)
            .header(CONTENT_TYPE, "application/json")
            .json(req);
        if req.fallbacks.as_ref().is_some_and(|f| !f.is_empty()) {
            builder = builder.header("anthropic-beta", FALLBACK_BETA);
        }
        let resp = builder.send().await.map_err(|e| network(&e))?;
        let status = resp.status();
        let retry_after = resp
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let body = resp.text().await.map_err(|e| network(&e))?;
        if status.is_success() {
            Ok(RawReply { body })
        } else {
            Err(TransportError::from_error_body(
                status.as_u16(),
                &body,
                retry_after,
            ))
        }
    }
}

/// `https://` anywhere, or `http://` only to `127.0.0.1` / `localhost` (test servers), so
/// the key is never sent in clear text over a network.
fn check_base(base: &str) -> Result<Url, LlmError> {
    let bad = |why: &str| LlmError::Setup(format!("{BASE_URL_ENV}={base:?}: {why}"));
    let mut url = Url::parse(base).map_err(|e| bad(&e.to_string()))?;
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => {
            return Err(bad(
                "must be https:// (http:// only for 127.0.0.1 or localhost)",
            ));
        }
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("must not contain credentials"));
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// A reqwest failure as [`TransportError::Network`]. `sent: false` only when the request
/// provably never left: a connector failure (DNS, TCP connect, TLS handshake: reqwest's
/// `is_connect()`), or a request that could not be built. Everything else, including any
/// timeout and a connection dropped after writing, is `sent: true` (may be billed).
fn network(e: &reqwest::Error) -> TransportError {
    let mut message = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        message.push_str(": ");
        message.push_str(&s.to_string());
        source = s.source();
    }
    let sent = !(e.is_connect() || e.is_builder());
    TransportError::Network { message, sent }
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
mod tests;

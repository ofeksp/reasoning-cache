//! The transport seam every model call goes through.
//!
//! The trait is **sealed**: only `arc-llm` can implement it, so no outside code can add a
//! transport that bypasses the budget guard (CLAUDE.md "Budget", slice M2/04).

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::wire::MessagesRequest;

pub(crate) mod sealed {
    /// Private supertrait: implementable only inside this crate.
    pub trait Sealed {}
}

/// Largest body prefix kept in [`TransportError::Decode`] (64 KiB).
pub const MAX_DECODE_BODY: usize = 64 * 1024;

/// A successful (2xx) reply, undecoded. Decoding is [`crate::wire::decode_response`], so a
/// recorder can store exactly what the API sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawReply {
    /// Response body as received.
    pub body: String,
}

/// Boxed future returned by [`Transport::send`] (no async runtime needed here, D7).
pub type SendFuture<'a> =
    Pin<Box<dyn Future<Output = Result<RawReply, TransportError>> + Send + 'a>>;

/// Sends one non-streaming Messages API request (D19).
pub trait Transport: sealed::Sealed + Send + Sync + std::fmt::Debug {
    /// Whether calls through this transport cost money (HTTP: true; replay/fake: false).
    fn is_paid(&self) -> bool;

    /// Send `req`. A 2xx reply is returned raw; any other status is
    /// [`TransportError::Api`], parsed from the error body.
    fn send<'a>(&'a self, req: &'a MessagesRequest) -> SendFuture<'a>;
}

/// Errors from a [`Transport`]. Contains no `reqwest` types.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// The API answered with a non-success status and an error body.
    #[error("API error {status} ({error_type}): {message}")]
    Api {
        /// HTTP status code.
        status: u16,
        /// `error.type` from the body, e.g. `overloaded_error`.
        error_type: String,
        /// `error.message` from the body.
        message: String,
        /// `request_id` from the body, if present.
        request_id: Option<String>,
        /// Parsed `retry-after` header, if present.
        retry_after: Option<Duration>,
    },
    /// The request failed at the network layer.
    #[error("network error (request {}sent): {message}", if *sent { "" } else { "not " })]
    Network {
        /// Human-readable cause.
        message: String,
        /// Whether the request may have reached the API. `false` only for DNS, connect or
        /// TLS failures before the body was written; timeouts and drops after that are
        /// `true` (the call may be billed).
        sent: bool,
    },
    /// A 2xx body could not be decoded.
    #[error("could not decode response: {message}")]
    Decode {
        /// serde's error text, including line and column.
        message: String,
        /// The body, truncated to [`MAX_DECODE_BODY`] bytes on a char boundary.
        body: String,
    },
    /// A replay transport has no recording for this request.
    #[error(
        "no recorded response for request key {key}: the request matches no recorded fixture \
         (fixture file {key}.json is missing); re-make the fixtures the way this directory was \
         made"
    )]
    ReplayMiss {
        /// The request's replay key.
        key: String,
    },
    /// Local IO failed (e.g. reading a fixture).
    #[error("io error: {0}")]
    Io(String),
}

impl TransportError {
    /// A [`TransportError::Api`] from a non-2xx `status` and its error `body`. A body that is
    /// not exactly the documented error shape (a JSON object with `type` `"error"` and an
    /// `error` object with string `type` and `message`; D48) is a [`TransportError::Decode`]
    /// (body truncated to [`MAX_DECODE_BODY`]).
    pub fn from_error_body(status: u16, body: &str, retry_after: Option<Duration>) -> Self {
        let parsed = serde_json::from_str::<serde_json::Value>(body).and_then(|v| {
            // serde's derive also accepts arrays for structs: require objects.
            if !v.is_object() || !v.get("error").is_some_and(serde_json::Value::is_object) {
                return Err(serde::de::Error::custom("not an API error object"));
            }
            // From the original text, not `v`: the derive rejects duplicate keys there, which
            // a `Value` (last one wins) would hide.
            let b = serde_json::from_str::<crate::wire::ApiErrorBody>(body)?;
            if b.kind == "error" {
                Ok(b)
            } else {
                Err(serde::de::Error::custom(
                    "top-level `type` is not \"error\"",
                ))
            }
        });
        match parsed {
            Ok(b) => TransportError::Api {
                status,
                error_type: b.error.kind,
                message: b.error.message,
                request_id: b.request_id,
                retry_after,
            },
            Err(e) => TransportError::decode(&e, body),
        }
    }

    /// Whether the request provably was not processed, so it was not billed: an API error
    /// status, or a network failure before sending. Anything else (`sent: true`, `Decode`,
    /// `Io`, …) may have been billed (D18).
    pub(crate) fn is_definitely_unbilled(&self) -> bool {
        matches!(self, Self::Api { .. } | Self::Network { sent: false, .. })
    }

    /// A [`TransportError::Decode`] for `body`, truncated to [`MAX_DECODE_BODY`].
    pub fn decode(err: &serde_json::Error, body: &str) -> Self {
        TransportError::Decode {
            message: err.to_string(),
            body: body[..body.floor_char_boundary(MAX_DECODE_BODY)].to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Message, decode_response};
    use std::task::{Context, Poll, Waker};

    /// In-crate fake: proves the sealed trait is implementable here and object-safe.
    #[derive(Debug)]
    struct Echo;
    impl sealed::Sealed for Echo {}
    impl Transport for Echo {
        fn is_paid(&self) -> bool {
            false
        }
        fn send<'a>(&'a self, req: &'a MessagesRequest) -> SendFuture<'a> {
            let body = format!(
                r#"{{"id":"msg_fake","model":"{}","role":"assistant","content":[],"stop_reason":"end_turn","usage":{{"input_tokens":0,"output_tokens":0}}}}"#,
                req.model
            );
            Box::pin(async move { Ok(RawReply { body }) })
        }
    }

    #[test]
    fn sealed_transport_is_object_safe_and_sends() {
        let t: Box<dyn Transport> = Box::new(Echo);
        assert!(!t.is_paid());
        let req = crate::RoleConfig::default_for(crate::Role::Target)
            .request(vec![], vec![Message::user("hi")])
            .unwrap();
        let mut fut = t.send(&req);
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Ok(reply)) = fut.as_mut().poll(&mut cx) else {
            unreachable!("echo future resolves immediately");
        };
        assert!(reply.body.starts_with(r#"{"id":"msg_fake""#));
        assert_eq!(decode_response(&reply).unwrap().model, "claude-haiku-5-5");
    }

    #[test]
    fn decode_error_display_omits_the_body() {
        let body = r#"{"secret-ish": "#;
        let Err(err) = serde_json::from_str::<serde_json::Value>(body) else {
            unreachable!("invalid json");
        };
        let e = TransportError::decode(&err, body);
        let TransportError::Decode {
            message,
            body: kept,
        } = &e
        else {
            unreachable!("{e:?}");
        };
        assert_eq!(kept, body);
        assert_eq!(message, &err.to_string());
        assert_eq!(e.to_string(), format!("could not decode response: {err}"));
    }

    #[test]
    fn network_error_records_whether_request_was_sent() {
        let before = TransportError::Network {
            message: "dns lookup failed".into(),
            sent: false,
        };
        let after = TransportError::Network {
            message: "timed out".into(),
            sent: true,
        };
        assert_eq!(
            before.to_string(),
            "network error (request not sent): dns lookup failed"
        );
        assert_eq!(after.to_string(), "network error (request sent): timed out");
        assert!(matches!(
            before,
            TransportError::Network { sent: false, .. }
        ));
        assert!(matches!(after, TransportError::Network { sent: true, .. }));
    }

    #[test]
    fn api_error_from_body_parses_or_keeps_the_text() {
        let body = r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow"},"request_id":"req_9"}"#;
        assert_eq!(
            TransportError::from_error_body(429, body, Some(Duration::from_secs(2))),
            TransportError::Api {
                status: 429,
                error_type: "rate_limit_error".into(),
                message: "slow".into(),
                request_id: Some("req_9".into()),
                retry_after: Some(Duration::from_secs(2)),
            }
        );
        let html = "<html>502 bad gateway</html>";
        let TransportError::Decode { message, body } =
            TransportError::from_error_body(502, html, None)
        else {
            unreachable!()
        };
        assert_eq!(body, html);
        assert!(message.contains("line 1"), "{message}");
    }

    #[test]
    fn only_the_exact_api_error_shape_is_an_api_error() {
        // JSON, but not the API's `{"type":"error", ...}` shape: a non-API body (D48).
        for body in [
            r#"{"type":"gateway_error","error":{"type":"x","message":"y"}}"#,
            r#"{"error":{"type":"x","message":"y"}}"#,
            r#"{"type":"error","error":{"type":"x"}}"#,
            r#"{"type":"error","error":{"type":1,"message":"y"}}"#,
            r#"{"type":"error","error":"y"}"#,
            r#"{"type":"error","error":["x","y"]}"#,
            r#"["error",{"type":"x","message":"y"},null]"#,
            // Duplicate keys: the struct is parsed from the original text, which rejects them.
            r#"{"type":"gateway_error","type":"error","error":{"type":"api_error","message":"m"}}"#,
            r#"{"type":"error","error":"oops","error":{"type":"api_error","message":"m"}}"#,
        ] {
            let e = TransportError::from_error_body(500, body, None);
            assert!(matches!(e, TransportError::Decode { .. }), "{body}: {e:?}");
        }
        let ok = r#"{"type":"error","error":{"type":"api_error","message":"y"}}"#;
        assert!(matches!(
            TransportError::from_error_body(500, ok, None),
            TransportError::Api { status: 500, .. }
        ));
    }

    #[test]
    fn api_error_display() {
        let e = TransportError::Api {
            status: 529,
            error_type: "overloaded_error".into(),
            message: "Overloaded".into(),
            request_id: Some("req_1".into()),
            retry_after: Some(Duration::from_secs(3)),
        };
        assert_eq!(
            e.to_string(),
            "API error 529 (overloaded_error): Overloaded"
        );
    }
}

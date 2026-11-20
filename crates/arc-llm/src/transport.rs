//! The transport seam every model call goes through.
//!
//! The trait is **sealed**: only `arc-llm` can implement it, so no outside code can add a
//! transport that bypasses the budget guard (CLAUDE.md "Budget", slice M2/04).

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::wire::{MessagesRequest, MessagesResponse};

mod sealed {
    /// Private supertrait: implementable only inside this crate.
    #[allow(unreachable_pub)]
    pub trait Sealed {}
}

/// Boxed future returned by [`Transport::send`] (no async runtime needed here, D7).
pub type SendFuture<'a> =
    Pin<Box<dyn Future<Output = Result<MessagesResponse, TransportError>> + Send + 'a>>;

/// Sends one non-streaming Messages API request (D19).
pub trait Transport: sealed::Sealed + Send + Sync + std::fmt::Debug {
    /// Whether calls through this transport cost money (HTTP: true; replay/fake: false).
    fn is_paid(&self) -> bool;

    /// Send `req` and return the decoded response.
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
    /// The response body could not be decoded.
    #[error("could not decode response: {0}")]
    Decode(String),
    /// A replay transport has no recording for this request.
    #[error("no recorded response for request key {key}")]
    ReplayMiss {
        /// The request's replay key.
        key: String,
    },
    /// Local IO failed (e.g. reading a fixture).
    #[error("io error: {0}")]
    Io(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Message, StopReason, Usage};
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
            Box::pin(async move {
                Ok(MessagesResponse {
                    id: "msg_fake".into(),
                    model: req.model.clone(),
                    role: crate::wire::MessageRole::Assistant,
                    content: vec![],
                    stop_reason: StopReason::EndTurn,
                    stop_details: None,
                    usage: Usage::default(),
                })
            })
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
        let Poll::Ready(Ok(resp)) = fut.as_mut().poll(&mut cx) else {
            unreachable!("echo future resolves immediately");
        };
        assert_eq!(resp.model, "claude-haiku-5-5");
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

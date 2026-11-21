//! A scripted, free [`Transport`] for unit tests here and in M4/M5
//! (`docs/ARCHITECTURE.md#testing`).

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::transport::{RawReply, SendFuture, Transport, TransportError, sealed};
use crate::wire::{MessagesRequest, MessagesResponse};

type Scripted = Result<RawReply, TransportError>;

/// Answers each [`Transport::send`] with the next scripted result, in order, and keeps
/// every request it saw. When the script runs out it returns [`TransportError::Io`].
/// [`FakeTransport::new`] is free (`is_paid() == false`).
#[derive(Debug, Default)]
pub struct FakeTransport {
    script: Mutex<VecDeque<Scripted>>,
    seen: Mutex<Vec<MessagesRequest>>,
    paid: bool,
    delay: Duration,
}

/// Lock, ignoring poisoning: the data is a plain queue / log with no invariants to break.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeTransport {
    /// An empty, free fake.
    pub fn new() -> Self {
        Self::default()
    }

    /// A fake that reports `is_paid() == true`, for proving the budget guard refuses a call
    /// before it reaches the transport (`calls() == 0`, slice M2/04). Test-only.
    #[cfg(test)]
    pub(crate) fn paid_for_test() -> Self {
        Self {
            paid: true,
            ..Self::default()
        }
    }

    /// Every `send` waits `delay` (a tokio sleep, so it needs a runtime with time) after it is
    /// recorded and before it answers: an in-flight slow call, e.g. for caller timeouts.
    #[must_use]
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Script a 2xx reply whose body is `resp` serialised.
    pub fn push_response(&self, resp: &MessagesResponse) -> &Self {
        let reply = serde_json::to_string(resp)
            .map(|body| RawReply { body })
            .map_err(|e| TransportError::Io(format!("FakeTransport: cannot serialise: {e}")));
        self.push(reply)
    }

    /// Script a 2xx reply with this exact body (e.g. malformed JSON).
    pub fn push_raw(&self, body: impl Into<String>) -> &Self {
        self.push(Ok(RawReply { body: body.into() }))
    }

    /// Script an error.
    pub fn push_error(&self, err: TransportError) -> &Self {
        self.push(Err(err))
    }

    /// Script a non-2xx reply, parsed like the HTTP transport does
    /// ([`TransportError::from_error_body`]; no `retry-after`).
    pub fn push_api_error(&self, status: u16, body: &str) -> &Self {
        self.push_error(TransportError::from_error_body(status, body, None))
    }

    fn push(&self, item: Scripted) -> &Self {
        lock(&self.script).push_back(item);
        self
    }

    /// Requests seen so far, in order.
    pub fn requests(&self) -> Vec<MessagesRequest> {
        lock(&self.seen).clone()
    }

    /// The most recent request, if any.
    pub fn last_request(&self) -> Option<MessagesRequest> {
        lock(&self.seen).last().cloned()
    }

    /// Number of `send` calls so far.
    pub fn calls(&self) -> usize {
        lock(&self.seen).len()
    }
}

impl sealed::Sealed for FakeTransport {}

impl Transport for FakeTransport {
    fn is_paid(&self) -> bool {
        self.paid
    }

    /// Work happens when the future is polled: a dropped, unpolled future neither counts as
    /// a call nor consumes a scripted reply.
    fn send<'a>(&'a self, req: &'a MessagesRequest) -> SendFuture<'a> {
        Box::pin(async move {
            let calls = {
                let mut seen = lock(&self.seen);
                seen.push(req.clone());
                seen.len()
            };
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            lock(&self.script).pop_front().unwrap_or_else(|| {
                Err(TransportError::Io(format!(
                    "FakeTransport: no scripted reply left for call {calls}"
                )))
            })
        })
    }
}

#[cfg(test)]
mod tests;

//! [`LlmClient`]: the one public way to call a model, and the only paid path (spec M2/04).
//!
//! Every role (S/B/T/G/J, §2.1, §2.2.1, §3.4) calls through [`LlmClient::complete`]. A paid
//! client always holds a [`BudgetGuard`]: the request's maximum cost is reserved **before**
//! any byte is sent and settled from the response afterwards
//! (`docs/ARCHITECTURE.md#budget-guard-m2`, D18, D32). Free clients (replay, fake) skip the
//! guard.
//!
//! # Prompt caching
//! [`crate::RoleConfig::cache_ttl`] sets the request's top-level `cache_control` (automatic
//! caching; B defaults to 5 minutes because it re-reads S's transcript). To cache a stable
//! system prefix explicitly, put it first and mark its **last** block:
//! ```
//! use arc_llm::wire::{CacheControl, Message, SystemBlock};
//! let cfg = arc_llm::RoleConfig::default_for(arc_llm::Role::Builder);
//! let system = vec![
//!     SystemBlock::text("stable instructions + primitives reference")
//!         .with_cache_control(CacheControl::ephemeral()),
//!     SystemBlock::text("per-call details (not cached)"),
//! ];
//! let req = cfg.request(system, vec![Message::user("decompose this transcript")])?;
//! # Ok::<(), arc_llm::ConfigError>(())
//! ```
//! Cache writes and reads are priced by the guard (D15).

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use backon::{ExponentialBuilder, Retryable as _};

use crate::Role;
use crate::budget::{BudgetError, BudgetGuard, RunReport};
use crate::config::{ConfigError, RoleConfigs};
use crate::fake::FakeTransport;
use crate::http::HttpTransport;
use crate::pricing::CallCost;
use crate::replay::{RecordError, RecordingTransport, ReplayTransport};
use crate::transport::{RawReply, Transport, TransportError};
use crate::wire::{self, MessagesRequest, MessagesResponse};

/// Must be `1` for [`LlmClient::live_from_env`].
pub const LIVE_ENV: &str = "ARC_LIVE";
/// `1` records every exchange to [`FIXTURES_ENV`] in a live run.
pub const RECORD_ENV: &str = "ARC_RECORD";
/// Fixture directory for [`RECORD_ENV`].
pub const FIXTURES_ENV: &str = "ARC_FIXTURES_DIR";
/// Default retries after the first attempt.
pub const DEFAULT_MAX_RETRIES: usize = 2;
/// Longest backoff; a `retry-after` above it is not waited for.
pub const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Errors from [`LlmClient`]. Never contains the API key.
#[derive(Debug, thiserror::Error)]
pub enum LlmError {
    /// The budget guard refused or failed (nothing was sent if this came from reserving).
    #[error(transparent)]
    Budget(#[from] BudgetError),
    /// The transport failed after retries.
    #[error(transparent)]
    Transport(#[from] TransportError),
    /// Invalid role configuration.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The client could not be built (missing opt-in, key, insecure URL, …).
    #[error("LLM client setup: {0}")]
    Setup(String),
    /// The model refused (`stop_reason: refusal`). Already settled at `cost` (D16, D17).
    #[error("model {served_model} refused (category {category:?}, cost {})", cost.total())]
    Refused {
        /// `stop_details.category`.
        category: Option<String>,
        /// `stop_details.explanation`.
        explanation: Option<String>,
        /// The model that served (and refused) the call.
        served_model: String,
        /// What the call cost (zero on a free client); boxed to keep the error small.
        cost: Box<CallCost>,
    },
    /// An earlier settle error stopped the run; nothing is reserved or sent any more.
    #[error("run stopped: {reason}")]
    RunStopped {
        /// The error that latched the stop.
        reason: String,
    },
    /// Record mode could not write some fixtures (checked by [`LlmClient::finish`]).
    #[error("{} fixture(s) not recorded: {}", .0.len(), .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))]
    Record(Vec<RecordError>),
}

/// Injectable backoff sleep (tests record instead of waiting).
pub(crate) type SleepFn =
    Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

enum Mode {
    /// Replay or fake: no money, no guard.
    Free(Arc<dyn Transport>),
    /// Paid: the guard is part of the variant, so it cannot be missing.
    Paid {
        transport: Arc<dyn Transport>,
        guard: BudgetGuard,
        recorder: Option<Arc<RecordingTransport<HttpTransport>>>,
    },
}

/// Calls models for the ARC roles.
///
/// Build it with [`LlmClient::replay`] or [`LlmClient::fake`] (free), or
/// [`LlmClient::live_from_env`] (paid, guarded). There is no other constructor: the HTTP
/// transport is crate-private, so code outside `arc-llm` cannot build one (private module)
/// ```compile_fail,E0603
/// let t = arc_llm::http::HttpTransport::from_env(|_| None);
/// ```
/// nor wrap one in a paid client next to a guard of its own (private function)
/// ```compile_fail,E0624
/// fn paid(roles: arc_llm::RoleConfigs, guard: arc_llm::BudgetGuard) {
///     let _ = arc_llm::LlmClient::live(roles, todo!(), guard, None);
/// }
/// ```
pub struct LlmClient {
    roles: RoleConfigs,
    mode: Mode,
    max_retries: usize,
    sleep: SleepFn,
    stopped: OnceLock<String>,
}

impl fmt::Debug for LlmClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (transport, guard) = match &self.mode {
            Mode::Free(t) => (t, None),
            Mode::Paid {
                transport, guard, ..
            } => (transport, Some(guard)),
        };
        f.debug_struct("LlmClient")
            .field("transport", transport)
            .field("guard", &guard)
            .field("max_retries", &self.max_retries)
            .field("stopped", &self.stopped.get())
            .finish_non_exhaustive()
    }
}

impl LlmClient {
    fn new(roles: RoleConfigs, mode: Mode) -> Self {
        let sleep: SleepFn = Arc::new(|d| Box::pin(tokio::time::sleep(d)));
        Self {
            roles,
            mode,
            max_retries: DEFAULT_MAX_RETRIES,
            sleep,
            stopped: OnceLock::new(),
        }
    }

    /// Free: answer from fixtures in `dir` ([`ReplayTransport`]).
    pub fn replay(roles: RoleConfigs, dir: impl Into<PathBuf>) -> Self {
        Self::new(roles, Mode::Free(Arc::new(ReplayTransport::new(dir))))
    }

    /// Free: a scripted [`FakeTransport`] (pass an `Arc` to keep inspecting it).
    pub fn fake(roles: RoleConfigs, fake: impl Into<Arc<FakeTransport>>) -> Self {
        let fake: Arc<FakeTransport> = fake.into();
        Self::new(roles, Mode::Free(fake))
    }

    /// Paid: the real API behind the budget guard. Requires `ARC_LIVE=1`,
    /// `ANTHROPIC_API_KEY` and `ARC_BUDGET_USD` ([`BudgetGuard::from_env`], bundled prices
    /// only); `ARC_RECORD=1` also records fixtures to `ARC_FIXTURES_DIR`. Roles come from
    /// [`RoleConfigs::resolve`]. Anything missing is an error, never a fallback.
    pub fn live_from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, LlmError> {
        let get = |k: &str| lookup(k).filter(|v| !v.trim().is_empty());
        if get(LIVE_ENV).as_deref().map(str::trim) != Some("1") {
            let msg = format!("{LIVE_ENV}=1 is required for paid API calls");
            return Err(LlmError::Setup(msg));
        }
        let roles = RoleConfigs::resolve(&lookup)?;
        let http = HttpTransport::from_env(&lookup)?;
        let guard = BudgetGuard::from_env(&lookup)?;
        let record =
            match get(RECORD_ENV).as_deref().map(str::trim) {
                None | Some("0") => None,
                Some("1") => Some(get(FIXTURES_ENV).map(PathBuf::from).ok_or_else(|| {
                    LlmError::Setup(format!("{RECORD_ENV}=1 needs {FIXTURES_ENV}"))
                })?),
                Some(v) => {
                    return Err(LlmError::Setup(format!(
                        "{RECORD_ENV}={v:?}: expected 0 or 1"
                    )));
                }
            };
        Self::live(roles, http, guard, record)
    }

    /// The paid client over `http`, optionally recording to `record`.
    pub(crate) fn live(
        roles: RoleConfigs,
        http: HttpTransport,
        guard: BudgetGuard,
        record: Option<PathBuf>,
    ) -> Result<Self, LlmError> {
        let (transport, recorder): (Arc<dyn Transport>, _) = match record {
            None => (Arc::new(http), None),
            Some(dir) => {
                let secret = http.key().clone();
                let rec = RecordingTransport::new(http, dir, vec![secret])
                    .map_err(|e| LlmError::Setup(e.to_string()))?;
                let rec = Arc::new(rec);
                (Arc::clone(&rec) as Arc<dyn Transport>, Some(rec))
            }
        };
        Ok(Self::new(
            roles,
            Mode::Paid {
                transport,
                guard,
                recorder,
            },
        ))
    }

    /// Any transport behind `guard` (tests: a paid fake).
    #[cfg(test)]
    pub(crate) fn guarded(
        roles: RoleConfigs,
        transport: Arc<dyn Transport>,
        guard: BudgetGuard,
    ) -> Self {
        let recorder = None;
        Self::new(
            roles,
            Mode::Paid {
                transport,
                guard,
                recorder,
            },
        )
    }

    /// Retries after the first attempt (default [`DEFAULT_MAX_RETRIES`]).
    #[must_use]
    pub fn with_max_retries(mut self, max_retries: usize) -> Self {
        self.max_retries = max_retries;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_sleep(mut self, sleep: SleepFn) -> Self {
        self.sleep = sleep;
        self
    }

    /// Per-role request settings; build requests with [`crate::RoleConfig::request`].
    pub fn roles(&self) -> &RoleConfigs {
        &self.roles
    }

    /// Whether calls cost money.
    pub fn is_paid(&self) -> bool {
        matches!(self.mode, Mode::Paid { .. })
    }

    /// Send `req` for `role`.
    ///
    /// Paid: reserve the maximum cost (refused → nothing is sent), send with retries on one
    /// reservation, then settle the final outcome: a reply at its actual cost, an API error
    /// or pre-send failure released at 0, anything that may have been billed (timeout,
    /// drop after sending) held open at its estimate. Guard work runs in
    /// `spawn_blocking`. A settle error that makes spend untrustworthy ([`stops_run`])
    /// latches: every later call returns [`LlmError::RunStopped`] without reserving.
    ///
    /// Retries: 429 with `retry-after`, 500, 529 and pre-send network failures, up to
    /// `max_retries`, exponential from 1 s, at least `retry-after`, capped at
    /// [`MAX_BACKOFF`] (a longer `retry-after` is not retried). A 429 without `retry-after`
    /// (spend limit) is not retried.
    ///
    /// A refusal is settled first, then returned as [`LlmError::Refused`] (D17). Dropping
    /// the future mid-call leaves the reservation open (conservative).
    pub async fn complete(
        &self,
        role: Role,
        req: MessagesRequest,
    ) -> Result<MessagesResponse, LlmError> {
        if let Some(reason) = self.stopped.get() {
            let reason = reason.clone();
            return Err(LlmError::RunStopped { reason });
        }
        let (transport, guard) = match &self.mode {
            Mode::Paid {
                transport, guard, ..
            } => (transport, guard.clone()),
            Mode::Free(t) if t.is_paid() => {
                let msg = "a paid transport needs a budget guard".to_owned();
                return Err(LlmError::Setup(msg));
            }
            Mode::Free(t) => {
                let resp = wire::decode_response(&self.send(t.as_ref(), &req).await?)?;
                return refusal_check(resp, CallCost::default());
            }
        };
        let (reserved, req) = self
            .blocking(move || (guard.reserve(role, &req), req))
            .await?;
        let reservation = reserved?;
        match self.send(transport.as_ref(), &req).await {
            Ok(raw) => {
                let settled = self
                    .blocking(move || reservation.settle_reply(&raw))
                    .await?;
                let (resp, cost) = settled.map_err(|e| self.budget_failure(e))?;
                refusal_check(resp, cost)
            }
            Err(err) => {
                let (settled, err) = self
                    .blocking(move || (reservation.settle_failed(&err), err))
                    .await?;
                settled.map_err(|e| self.budget_failure(e))?;
                Err(err.into())
            }
        }
    }

    async fn send(
        &self,
        transport: &dyn Transport,
        req: &MessagesRequest,
    ) -> Result<RawReply, TransportError> {
        let backoff = ExponentialBuilder::default()
            .with_min_delay(Duration::from_secs(1))
            .with_max_delay(MAX_BACKOFF)
            .with_max_times(self.max_retries);
        let sleep = Arc::clone(&self.sleep);
        (|| transport.send(req))
            .retry(backoff)
            .sleep(move |d| sleep(d))
            .when(retryable)
            .adjust(|e, next| backoff_for(e, next?))
            .await
    }

    /// Latch the stop for errors that make spend untrustworthy.
    fn budget_failure(&self, e: BudgetError) -> LlmError {
        if stops_run(&e) {
            let _ = self.stopped.set(e.to_string());
        }
        LlmError::Budget(e)
    }

    /// Run blocking guard work off the async runtime (file lock + fsync, D32). A failed
    /// task leaves the ledger state unknown, so it latches the stop.
    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, LlmError> {
        tokio::task::spawn_blocking(f).await.map_err(|e| {
            let reason = format!("budget task failed: {e}");
            let _ = self.stopped.set(reason.clone());
            LlmError::RunStopped { reason }
        })
    }

    /// This run's spend per role from the ledger; `None` for a free client.
    pub async fn budget_report(&self) -> Result<Option<RunReport>, LlmError> {
        let Mode::Paid { guard, .. } = &self.mode else {
            return Ok(None);
        };
        let guard = guard.clone();
        Ok(Some(self.blocking(move || guard.report()).await??))
    }

    /// End the run: in record mode, any fixture that could not be written is an error;
    /// otherwise the run's [`RunReport`] (`None` for a free client).
    pub async fn finish(self) -> Result<Option<RunReport>, LlmError> {
        if let Mode::Paid {
            recorder: Some(rec),
            ..
        } = &self.mode
        {
            let errors = rec.take_record_errors();
            if !errors.is_empty() {
                return Err(LlmError::Record(errors));
            }
        }
        self.budget_report().await
    }
}

/// `Ok(resp)`, or [`LlmError::Refused`] for a refusal (already settled at `cost`).
fn refusal_check(resp: MessagesResponse, cost: CallCost) -> Result<MessagesResponse, LlmError> {
    if !resp.is_refusal() {
        return Ok(resp);
    }
    let details = resp.stop_details;
    Err(LlmError::Refused {
        category: details.as_ref().and_then(|d| d.category.clone()),
        explanation: details.and_then(|d| d.explanation),
        served_model: resp.model,
        cost: Box::new(cost),
    })
}

/// Worth another attempt: rate limit with `retry-after`, 500, 529, or never sent.
fn retryable(e: &TransportError) -> bool {
    match e {
        TransportError::Api {
            status: 429,
            retry_after,
            ..
        } => retry_after.is_some(),
        TransportError::Api { status, .. } => matches!(status, 500 | 529),
        TransportError::Network { sent, .. } => !sent,
        _ => false,
    }
}

/// The exponential `next` delay, raised to `retry-after`; `None` (give up) if the server
/// asks for more than [`MAX_BACKOFF`].
fn backoff_for(e: &TransportError, next: Duration) -> Option<Duration> {
    match e {
        TransportError::Api {
            retry_after: Some(after),
            ..
        } => (*after <= MAX_BACKOFF).then(|| next.max(*after)),
        _ => Some(next),
    }
}

/// Settle errors after which no further paid call is safe (spec M2/03 handoff, D32).
pub(crate) fn stops_run(e: &BudgetError) -> bool {
    match e {
        BudgetError::Flagged { .. }
        | BudgetError::EstimateExceeded { .. }
        | BudgetError::Ledger { .. }
        | BudgetError::LockTimeout { .. }
        | BudgetError::UnsafeLedger { .. }
        | BudgetError::Io { .. } => true,
        BudgetError::Undecodable { settle_error, .. } => {
            settle_error.as_deref().is_some_and(stops_run)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;

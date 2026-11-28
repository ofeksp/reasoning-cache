//! [`LlmClient`]: the one public way to call a model, and the only paid path (spec M2/04).
//!
//! Every role (S/B/T/G/J, §2.1, §2.2.1, §3.4) calls through [`LlmClient::complete`]. A paid
//! client always holds a [`BudgetGuard`]: the request's maximum cost is reserved **before**
//! any byte is sent and settled from the response afterwards
//! (`docs/ARCHITECTURE.md#budget-guard-m2`, D18, D32, D34). Free clients (replay, fake)
//! skip the guard.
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

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use backon::{ExponentialBuilder, Retryable as _};
use secrecy::{ExposeSecret, SecretString};
use tracing::Instrument as _;

use crate::Role;
use crate::budget::{BudgetError, BudgetGuard, RunReport};
use crate::call_log::{CallLog, CallRecord};
use crate::config::{ConfigError, RoleConfigs, check_structured_models};
use crate::fake::FakeTransport;
use crate::http::{API_KEY_ENV, BASE_URL_ENV, HttpTransport, TIMEOUT_ENV};
use crate::pricing::{CallCost, MicroUsd};
use crate::replay::{RecordError, RecordingTransport, ReplayTransport};
use crate::trace::{self, Observed};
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

/// Why a stopped run stopped.
pub type StopReason = Arc<dyn Error + Send + Sync>;

/// Why a client could not be built or used. Never contains the API key or URL credentials.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SetupError {
    /// `ARC_LIVE=1` is missing.
    #[error("{LIVE_ENV}=1 is required for paid API calls")]
    NotLive,
    /// `ANTHROPIC_API_KEY` is unset or blank.
    #[error("{API_KEY_ENV} is not set")]
    MissingKey,
    /// The key cannot be sent as a header.
    #[error("{API_KEY_ENV} is not a valid HTTP header value")]
    InvalidKey,
    /// `ANTHROPIC_BASE_URL` is not an allowed URL (shown as scheme and host only).
    #[error("{BASE_URL_ENV}: {reason}")]
    BadBaseUrl {
        /// What is wrong.
        reason: String,
    },
    /// `ARC_HTTP_TIMEOUT_SECS` is not whole seconds > 0.
    #[error("{TIMEOUT_ENV}={value:?}: expected whole seconds > 0")]
    BadTimeout {
        /// Offending value.
        value: String,
    },
    /// `ARC_RECORD` is not 0 or 1.
    #[error("{RECORD_ENV}={value:?}: expected 0 or 1")]
    BadRecordFlag {
        /// Offending value.
        value: String,
    },
    /// `ARC_RECORD=1` without `ARC_FIXTURES_DIR`.
    #[error("{RECORD_ENV}=1 needs {FIXTURES_ENV}")]
    NoFixturesDir,
    /// The recorder could not be built.
    #[error("cannot record fixtures")]
    Recorder(#[source] RecordError),
    /// reqwest could not build its client.
    #[error("building the HTTP client: {0}")]
    HttpClient(String),
    /// [`LlmClient`] was used outside a tokio runtime.
    #[error("LlmClient needs a tokio runtime with time enabled")]
    NoRuntime,
    /// A free client was handed a paid transport.
    #[error("a paid transport needs a budget guard")]
    PaidWithoutGuard,
    /// A role's `max_tokens` exceeds the bundled `opaque_block_tokens` (D24, D48).
    #[error(
        "role {role}: max_tokens {max_tokens} exceeds opaque_block_tokens {allowance}: lower \
         the role's max_tokens ({}), or raise opaque_block_tokens in the bundled \
         config/prices.toml (a code change, D18)",
        role.env_name("MAX_TOKENS")
    )]
    MaxTokensAboveAllowance {
        /// The role.
        role: Role,
        /// Its `max_tokens`.
        max_tokens: u32,
        /// The bundled `opaque_block_tokens`.
        allowance: u64,
    },
}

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
    /// The client could not be built or used.
    #[error(transparent)]
    Setup(#[from] SetupError),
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
    /// An earlier error stopped this run (process-wide, D34); nothing is reserved or sent.
    #[error("run stopped: {reason}")]
    RunStopped {
        /// The error that latched the stop.
        #[source]
        reason: StopReason,
    },
    /// Record mode could not write some fixtures. `report` is the run's spend, if readable.
    #[error("{} fixture(s) not recorded: {}", errors.len(), errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))]
    Record {
        /// What could not be recorded.
        errors: Vec<RecordError>,
        /// The run's spend report.
        report: Option<Box<RunReport>>,
    },
}

impl LlmError {
    /// The HTTP status of an API error.
    pub fn status(&self) -> Option<u16> {
        match self {
            LlmError::Transport(TransportError::Api { status, .. }) => Some(*status),
            _ => None,
        }
    }

    /// Whether this is the class of transport error the client's retry loop retries (the
    /// same predicate; independent of `max_retries`, the stop latch and jitter): a 429 with
    /// a `retry-after`, 500 or 529, each with any `retry-after` at most [`MAX_BACKOFF`], or a
    /// network failure before sending.
    pub fn is_retryable(&self) -> bool {
        matches!(self, LlmError::Transport(e) if retryable(e))
    }
}

/// A boxed `'static` future. The helpers `complete` awaits own their captures, so its
/// future is `Send` (borrowing `&self` across those awaits trips higher-ranked inference).
type Owned<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// Injectable backoff sleep (tests record instead of waiting).
pub(crate) type SleepFn =
    Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A run's stop latch: set once, never cleared.
#[derive(Debug, Default)]
pub(crate) struct Latch(OnceLock<StopReason>);

impl Latch {
    pub(crate) fn get(&self) -> Option<StopReason> {
        self.0.get().cloned()
    }

    /// Latch with `reason` unless already latched.
    pub(crate) fn set(&self, reason: StopReason) {
        let _ = self.0.set(reason);
    }
}

/// The process-wide latch of `run_id`: every client of a run shares it, so rebuilding a
/// client cannot clear a stop (D32: one run id per process).
pub(crate) fn latch_for(run_id: &str) -> Arc<Latch> {
    static LATCHES: Mutex<BTreeMap<String, Arc<Latch>>> = Mutex::new(BTreeMap::new());
    let mut map = LATCHES.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(map.entry(run_id.to_owned()).or_default())
}

/// Latches the run if dropped while its thread unwinds: a guard task that panics stops the
/// run even when no future is left to see the `JoinError` (D48).
struct LatchOnUnwind(Arc<Latch>);

impl Drop for LatchOnUnwind {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.set(reason("budget task panicked".to_owned()));
        }
    }
}

fn reason(message: String) -> StopReason {
    Arc::from(Box::<dyn Error + Send + Sync>::from(message))
}

/// Shown in place of the API key in errors.
const REDACTED: &str = "[redacted]";

/// Keeps the live client's API key out of the errors it returns (D50 d): any string that
/// contains it (or its Debug-escaped form) has it replaced, and a kept body that may hold it
/// in any decoded form is dropped.
#[derive(Debug)]
struct Redactor(SecretString);

impl Redactor {
    fn text(&self, s: &mut String) {
        let key = self.0.expose_secret();
        let quoted = format!("{key:?}");
        let escaped = quoted.get(1..quoted.len().saturating_sub(1)).unwrap_or(key);
        for k in [key, escaped] {
            if s.contains(k) {
                *s = s.replace(k, REDACTED);
            }
        }
    }

    fn transport(&self, e: &mut TransportError) {
        match e {
            TransportError::Api {
                error_type,
                message,
                request_id,
                ..
            } => {
                self.text(error_type);
                self.text(message);
                if let Some(r) = request_id {
                    self.text(r);
                }
            }
            TransportError::Decode { message, body } => {
                self.text(message);
                if crate::scan::may_contain(body, self.0.expose_secret()) {
                    REDACTED.clone_into(body);
                }
            }
            TransportError::Network { message, .. } | TransportError::Io(message) => {
                self.text(message);
            }
            TransportError::ReplayMiss { .. } => {}
        }
    }

    fn budget(&self, e: &mut BudgetError) {
        match e {
            BudgetError::Undecodable {
                source,
                settle_error,
                ..
            } => {
                self.transport(source);
                if let Some(e) = settle_error {
                    self.budget(e);
                }
            }
            BudgetError::Flagged {
                unknown_models,
                nonstandard,
                ..
            } => unknown_models
                .iter_mut()
                .chain(nonstandard)
                .for_each(|s| self.text(s)),
            _ => {}
        }
    }

    fn llm(&self, e: &mut LlmError) {
        match e {
            LlmError::Transport(t) => self.transport(t),
            LlmError::Budget(b) => self.budget(b),
            LlmError::Refused {
                category,
                explanation,
                served_model,
                ..
            } => {
                category
                    .iter_mut()
                    .chain(explanation)
                    .for_each(|s| self.text(s));
                self.text(served_model);
            }
            LlmError::Config(ConfigError::StructuredOutputUnsupported { model }) => {
                self.text(model);
            }
            _ => {}
        }
    }
}

enum Mode {
    /// Replay or fake: no money, no guard.
    Free(Arc<dyn Transport>),
    /// Paid: the guard is part of the variant, so it cannot be missing.
    Paid {
        transport: Arc<dyn Transport>,
        guard: BudgetGuard,
        recorder: Option<Arc<dyn Recorder>>,
    },
}

/// A [`RecordingTransport`] whatever it wraps: the client only collects its record errors
/// ([`LlmClient::finish`]).
trait Recorder: Send + Sync {
    fn take_record_errors(&self) -> Vec<RecordError>;
}

impl<T: Transport> Recorder for RecordingTransport<T> {
    fn take_record_errors(&self) -> Vec<RecordError> {
        RecordingTransport::take_record_errors(self)
    }
}

/// A shared [`FakeTransport`], so a test keeps inspecting the fake a recorder wraps
/// ([`LlmClient::fake_paid_recording`]).
#[cfg(feature = "test-support")]
#[derive(Debug)]
struct SharedFake(Arc<FakeTransport>);

#[cfg(feature = "test-support")]
impl crate::transport::sealed::Sealed for SharedFake {}

#[cfg(feature = "test-support")]
impl Transport for SharedFake {
    fn is_paid(&self) -> bool {
        self.0.is_paid()
    }

    fn send<'a>(&'a self, req: &'a MessagesRequest) -> crate::transport::SendFuture<'a> {
        self.0.send(req)
    }
}

/// How a send loop ended without a reply.
enum Attempt {
    /// The run was stopped before an attempt was sent.
    Stopped(StopReason),
    /// The last attempt failed.
    Failed(TransportError),
}

impl Attempt {
    fn retryable(&self) -> bool {
        matches!(self, Attempt::Failed(e) if retryable(e))
    }

    fn delay(&self, next: Option<Duration>) -> Option<Duration> {
        match self {
            Attempt::Failed(e) => backoff_for(e, next?),
            Attempt::Stopped(_) => None,
        }
    }
}

/// Calls models for the ARC roles. Needs a tokio runtime with `time` enabled (backoff
/// sleeps; guard work goes to `spawn_blocking`); without one, calls fail with
/// [`SetupError::NoRuntime`].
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
    /// `sleep` is tokio's, so `complete` first checks the runtime has a timer (D48).
    probe_timer: bool,
    /// The run's stop latch (paid: shared per run id, and set by its recorder on a failed
    /// write; free: this client's own).
    latch: Arc<Latch>,
    /// Live clients: keeps the API key out of errors and the ledger (D50 d).
    redactor: Option<Arc<Redactor>>,
    /// The per-call observations, when on ([`Self::with_call_log`], D62).
    call_log: Option<Arc<Mutex<CallLog>>>,
    #[cfg(test)]
    fail_next_blocking: AtomicBool,
    /// Test hook: guard work panics after it ran (read when the task runs).
    #[cfg(test)]
    pub(crate) panic_after_guard_work: Arc<AtomicBool>,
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
            .field("stopped", &self.latch.get())
            .finish_non_exhaustive()
    }
}

impl LlmClient {
    fn new(roles: RoleConfigs, mode: Mode) -> Self {
        let sleep: SleepFn = Arc::new(|d| Box::pin(tokio::time::sleep(d)));
        let latch = match &mode {
            Mode::Free(_) => Arc::default(),
            Mode::Paid { guard, .. } => latch_for(&guard.config().run_id),
        };
        Self {
            roles,
            mode,
            max_retries: DEFAULT_MAX_RETRIES,
            sleep,
            probe_timer: true,
            latch,
            redactor: None,
            call_log: None,
            #[cfg(test)]
            fail_next_blocking: AtomicBool::new(false),
            #[cfg(test)]
            panic_after_guard_work: Arc::default(),
        }
    }

    /// Free: answer from fixtures in `dir` ([`ReplayTransport`]).
    /// Recorded `retry-after`s are honoured without waiting (replay has no rate limit, D50 a).
    pub fn replay(roles: RoleConfigs, dir: impl Into<PathBuf>) -> Self {
        let client = Self::new(roles, Mode::Free(Arc::new(ReplayTransport::new(dir))));
        Self {
            sleep: Arc::new(|_| Box::pin(std::future::ready(()))),
            probe_timer: false,
            ..client
        }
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
            return Err(SetupError::NotLive.into());
        }
        let roles = RoleConfigs::resolve(&lookup)?;
        let http = HttpTransport::from_env(&lookup)?;
        let guard = BudgetGuard::from_env(&lookup)?;
        let record = match get(RECORD_ENV).as_deref().map(str::trim) {
            None | Some("0") => None,
            Some("1") => Some(PathBuf::from(
                get(FIXTURES_ENV).ok_or(SetupError::NoFixturesDir)?,
            )),
            Some(value) => {
                let value = value.to_owned();
                return Err(SetupError::BadRecordFlag { value }.into());
            }
        };
        Self::live(roles, http, guard, record)
    }

    /// The paid client over `http`, optionally recording to `record`. Fails if any role's
    /// `max_tokens` exceeds the bundled `opaque_block_tokens` (D24, D48).
    pub(crate) fn live(
        roles: RoleConfigs,
        http: HttpTransport,
        guard: BudgetGuard,
        record: Option<PathBuf>,
    ) -> Result<Self, LlmError> {
        let allowance = guard.opaque_block_tokens();
        for role in Role::ALL {
            let max_tokens = roles.get(role).max_tokens.get();
            if u64::from(max_tokens) > allowance {
                let e = SetupError::MaxTokensAboveAllowance {
                    role,
                    max_tokens,
                    allowance,
                };
                return Err(e.into());
            }
        }
        let redactor = Some(Arc::new(Redactor(http.key().clone())));
        let (transport, recorder): (Arc<dyn Transport>, _) = match record {
            None => (Arc::new(http), None),
            Some(dir) => {
                let secret = http.key().clone();
                let rec = RecordingTransport::new(http, dir, vec![secret])
                    .map_err(SetupError::Recorder)?
                    .with_latch(latch_for(&guard.config().run_id));
                let rec = Arc::new(rec);
                let recorder: Arc<dyn Recorder> = Arc::clone(&rec) as _;
                (rec as Arc<dyn Transport>, Some(recorder))
            }
        };
        let mode = Mode::Paid {
            transport,
            guard,
            recorder,
        };
        Ok(Self {
            redactor,
            ..Self::new(roles, mode)
        })
    }

    /// Any transport behind `guard` (tests: a paid fake).
    #[cfg(test)]
    pub(crate) fn guarded(
        roles: RoleConfigs,
        transport: Arc<dyn Transport>,
        guard: BudgetGuard,
    ) -> Self {
        let recorder = None;
        let mode = Mode::Paid {
            transport,
            guard,
            recorder,
        };
        Self::new(roles, mode)
    }

    /// Paid, for other crates' tests (feature `test-support`): a [`FakeTransport`] behind
    /// `guard`. It **requires** a [`BudgetGuard`] and goes through the same paid path as
    /// [`LlmClient::live_from_env`] (reserve before sending, settle after, stop latch), so a
    /// guard refusal reaches the fake zero times. It cannot reach the network: the only
    /// transport it takes is the fake.
    #[cfg(feature = "test-support")]
    pub fn fake_paid(
        roles: RoleConfigs,
        fake: impl Into<Arc<FakeTransport>>,
        guard: BudgetGuard,
    ) -> Self {
        let transport: Arc<FakeTransport> = fake.into();
        let recorder = None;
        let mode = Mode::Paid {
            transport,
            guard,
            recorder,
        };
        Self::new(roles, mode)
    }

    /// [`Self::fake_paid`] in record mode, for other crates' tests (feature `test-support`;
    /// slice M5/06, the Q6 spike's record → replay proof): every exchange with the fake is
    /// written to `dir` by the same [`RecordingTransport`] (secret scan against `secret`, D50)
    /// that `ARC_RECORD=1` puts over the live transport, latched to the run like it, and its
    /// failures come back from [`Self::finish`]. Like `fake_paid` it cannot reach the network:
    /// the only transport it takes is the fake.
    ///
    /// # Errors
    /// [`SetupError::Recorder`] when `secret` is empty.
    #[cfg(feature = "test-support")]
    pub fn fake_paid_recording(
        roles: RoleConfigs,
        fake: impl Into<Arc<FakeTransport>>,
        guard: BudgetGuard,
        dir: impl Into<PathBuf>,
        secret: SecretString,
    ) -> Result<Self, LlmError> {
        let rec = RecordingTransport::new(SharedFake(fake.into()), dir, vec![secret])
            .map_err(SetupError::Recorder)?
            .with_latch(latch_for(&guard.config().run_id));
        let rec = Arc::new(rec);
        let recorder: Arc<dyn Recorder> = Arc::clone(&rec) as _;
        let mode = Mode::Paid {
            transport: rec,
            guard,
            recorder: Some(recorder),
        };
        Ok(Self::new(roles, mode))
    }

    /// [`Self::fake`] for other crates' tests (feature `test-support`; M5/09a) that treats `key`
    /// as its own API key in [`Self::may_contain_secret`] and its redaction (D50 d), as a live
    /// client does with its real key, so a test can show a check consults this client's scan.
    /// A constructor over a [`FakeTransport`] only (never a method on an existing client, which
    /// could replace a live client's redaction of its real key): nothing is sent with `key`.
    #[cfg(feature = "test-support")]
    pub fn fake_with_test_key(
        roles: RoleConfigs,
        fake: impl Into<Arc<FakeTransport>>,
        key: &str,
    ) -> Self {
        Self {
            redactor: Some(Arc::new(Redactor(SecretString::from(key.to_owned())))),
            ..Self::fake(roles, fake)
        }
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
        self.probe_timer = false;
        self
    }

    /// Make the next guard task fail as if it panicked.
    #[cfg(test)]
    pub(crate) fn fail_next_blocking(&self) {
        self.fail_next_blocking.store(true, Ordering::SeqCst);
    }

    /// Keep a [`CallRecord`] of every [`Self::complete`] that reaches an outcome, read with
    /// [`Self::call_log`] (D62, `live-lite`'s per-call report), at most
    /// [`crate::call_log::CALL_LOG_CAP`] of them. It only observes: the calls take the same
    /// path, guard included. A live client's key is redacted from every string a record holds.
    #[must_use]
    pub fn with_call_log(mut self) -> Self {
        self.call_log = Some(Arc::default());
        self
    }

    /// The calls recorded so far, in the order they finished; empty unless
    /// [`Self::with_call_log`] is on.
    pub fn call_log(&self) -> Vec<CallRecord> {
        self.call_log.as_ref().map_or_else(Vec::new, |log| {
            let log = log.lock().unwrap_or_else(PoisonError::into_inner);
            log.records.clone()
        })
    }

    /// Calls that finished after the log was full ([`crate::call_log::CALL_LOG_CAP`]), not
    /// recorded.
    pub fn call_log_dropped(&self) -> u64 {
        self.call_log.as_ref().map_or(0, |log| {
            log.lock().unwrap_or_else(PoisonError::into_inner).dropped
        })
    }

    /// Per-role request settings; build requests with [`crate::RoleConfig::request`].
    pub fn roles(&self) -> &RoleConfigs {
        &self.roles
    }

    /// Replaces a live client's API key in `s` (D50 d); a no-op on other clients.
    pub(crate) fn scrub(&self, s: &mut String) {
        if let Some(r) = &self.redactor {
            r.text(s);
        }
    }

    /// Whether `text` may hold a secret (D50; a cache manifest's provenance, M5/08c C1): the
    /// markers a fixture never holds (`sk-ant-`, `x-api-key`, any case) on every client, and
    /// a live client's own key, found by the recorder's bounded scan (escaped forms too).
    pub fn may_contain_secret(&self, text: &str) -> bool {
        crate::replay::has_secret_marker(text)
            || (self.redactor.as_ref())
                .is_some_and(|r| crate::scan::may_contain(text, r.0.expose_secret()))
    }

    /// Whether caller prose `text` may hold a secret (D67 b, amended by M5/08g: a build's
    /// query, transcript and golden label): the markers (`sk-ant-`, `x-api-key`, any case) on
    /// every client and a live client's own key, each found in the text as it stands, in its
    /// leniently JSON-unescaped form, or in any string the recorder's bounded scan decodes or
    /// rebuilds from it; and `true` when that scan stops at its work or depth bound. Unlike
    /// [`Self::may_contain_secret`] (made for response bodies), prose that is not JSON and
    /// holds a backslash (LaTeX) is not refused for that alone.
    pub fn may_contain_secret_in_prose(&self, text: &str) -> bool {
        let key = self.redactor.as_ref().map(|r| r.0.expose_secret());
        let found =
            |s: &str| crate::replay::has_secret_marker(s) || key.is_some_and(|k| s.contains(k));
        crate::scan::prose_may_contain(text, &found)
    }

    /// Whether calls cost money.
    pub fn is_paid(&self) -> bool {
        matches!(self.mode, Mode::Paid { .. })
    }

    /// Whether this client writes fixtures (D75 a): true exactly for a paid client built in
    /// record mode (`ARC_RECORD=1` through [`Self::live_from_env`], or
    /// `fake_paid_recording`); false for replay, fake and plain paid clients. Fixed when the
    /// client is built, so a caller judges recording by the client it will use.
    pub fn records_fixtures(&self) -> bool {
        matches!(
            self.mode,
            Mode::Paid {
                recorder: Some(_),
                ..
            }
        )
    }

    /// The run cap this client's budget guard enforces (D75 a): `Some` for a paid client
    /// (every paid client has a guard), `None` for a free one (replay, fake).
    pub fn run_cap(&self) -> Option<MicroUsd> {
        match &self.mode {
            Mode::Paid { guard, .. } => Some(guard.config().run_cap),
            Mode::Free(_) => None,
        }
    }

    /// Send `req` for `role`.
    ///
    /// Paid: reserve the maximum cost (refused → nothing is sent), send with retries on one
    /// reservation, then settle the final outcome: a reply at its actual cost, an API error
    /// or pre-send failure released at 0, anything that may have been billed (timeout,
    /// drop after sending, gateway error) held open at its estimate. Guard work runs in
    /// `spawn_blocking`. Refused before reserving (D48): a block whose wire type the
    /// estimate cannot bound ([`BudgetError::Unboundable`]) and a `max_tokens` above the
    /// opaque-block allowance ([`BudgetError::MaxTokensAboveAllowance`]); neither stops the
    /// run. Free clients send both.
    ///
    /// **Structured requests** (D61 c): a request with `output_config.format` whose model or
    /// any fallback model is not in [`crate::config::STRUCTURED_OUTPUT_MODELS`] is refused
    /// with [`ConfigError::StructuredOutputUnsupported`] before reserving or sending, on
    /// every client (paid, replay, fake); it does not stop the run.
    ///
    /// **Stop latch** (process-wide per run id, D34, D48): a guard error that makes spend
    /// untrustworthy ([`stops_run`], at reserve, settle or release; latched by the guard
    /// task itself, so it holds even if this future is dropped), a failed guard task, or
    /// (record mode) a fixture that could not be written (latched by the recorder for every
    /// client of the run), stops the run. The latch is
    /// checked before reserving and before every attempt; a stop seen before a retry
    /// releases the reservation (every earlier attempt was an unbilled, retryable one).
    /// Then [`LlmError::RunStopped`]. After the latch is observed no new attempt starts; a
    /// call already past the check may still send, but it holds a reservation and settles
    /// normally. A client built with a different `ARC_RUN_ID` in the same process gets a
    /// fresh latch and run cap; the monthly cap still bounds it.
    ///
    /// Without a tokio runtime, or (production backoff sleep) without its time driver, it
    /// fails with [`SetupError::NoRuntime`] before reserving or sending.
    ///
    /// Retries: 429 with `retry-after`, 500, 529 and pre-send network failures, up to
    /// `max_retries`, exponential from 1 s with jitter, at least `retry-after`, capped at
    /// [`MAX_BACKOFF`] (a longer `retry-after` is not retried). A 429 without `retry-after`
    /// (spend limit) is not retried.
    ///
    /// A refusal is settled first, then returned as [`LlmError::Refused`] (D17).
    /// Cancelling the future (including during a backoff sleep) leaves the reservation
    /// open at its estimate (conservative).
    ///
    /// A live client's errors (and stop reasons) never contain its API key (D50 d).
    pub async fn complete(
        &self,
        role: Role,
        req: MessagesRequest,
    ) -> Result<MessagesResponse, LlmError> {
        let mut record = self.call_log.as_ref().map(|_| CallRecord::of(role, &req));
        // D66: the span lives on the future (never an entered guard across an await); a
        // dropped future records it `cancelled`.
        let (call, mut observed) = trace::Call::start(self, role, &req);
        let out = (self.complete_unredacted(role, req, record.as_mut(), &mut observed))
            .instrument(call.span.clone())
            .await;
        call.finish(&out, &observed);
        if let (Some(log), Some(mut record)) = (&self.call_log, record) {
            if let Some(r) = &self.redactor {
                record.scrub(&|s: &mut String| r.text(s));
            }
            log.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(record);
        }
        out.map_err(|mut e| {
            if let Some(r) = &self.redactor {
                r.llm(&mut e);
            }
            e
        })
    }

    async fn complete_unredacted(
        &self,
        role: Role,
        req: MessagesRequest,
        mut record: Option<&mut CallRecord>,
        observed: &mut Observed,
    ) -> Result<MessagesResponse, LlmError> {
        if tokio::runtime::Handle::try_current().is_err() {
            return Err(SetupError::NoRuntime.into());
        }
        if self.probe_timer && !timer_enabled() {
            return Err(SetupError::NoRuntime.into());
        }
        if let Some(reason) = self.latch.get() {
            return Err(LlmError::RunStopped { reason });
        }
        // A structured request whose model or fallback does not support structured outputs
        // is refused before any reservation or send (D61 c), however it was built.
        check_structured_models(&req)?;
        let (transport, guard) = match &self.mode {
            Mode::Paid {
                transport, guard, ..
            } => (transport, guard.clone()),
            Mode::Free(t) if t.is_paid() => return Err(SetupError::PaidWithoutGuard.into()),
            Mode::Free(t) => {
                let attempts = Arc::clone(&observed.attempts);
                let raw = match self.send(Arc::clone(t), Arc::new(req), attempts).await {
                    Ok(raw) => raw,
                    Err(Attempt::Failed(e)) => return Err(e.into()),
                    Err(Attempt::Stopped(reason)) => return Err(LlmError::RunStopped { reason }),
                };
                if let Some(rec) = record {
                    observe(rec, &raw);
                }
                observed.usage = wire::usage_from_body(&raw.body).map(|u| u.usage.tokens);
                observed.cost = Some(MicroUsd::ZERO);
                let resp = wire::decode_response(&raw)?;
                return refusal_check(resp, CallCost::default());
            }
        };
        let guard_prices = guard.prices();
        let req = Arc::new(req);
        let to_price = Arc::clone(&req);
        let key = self.redactor.as_ref().map(|r| r.0.clone());
        let reservation = self
            .guard_work(move || Ok(guard.reserve(role, &to_price)?.redacting(key)))
            .await?;
        if let Some(rec) = record.as_deref_mut() {
            rec.reservation = Some(reservation.estimate());
        }
        // Only unbilled outcomes are retried, so every attempt before the last one was
        // unbilled and the last outcome alone decides: an unbilled failure, or a stop seen
        // before an attempt, releases; anything else stays open at its estimate (D18).
        let attempts = Arc::clone(&observed.attempts);
        let err = match self.send(Arc::clone(transport), req, attempts).await {
            Ok(raw) => {
                if let Some(rec) = record.as_deref_mut() {
                    observe(rec, &raw);
                }
                let served = wire::usage_from_body(&raw.body);
                let settled = self
                    .guard_work(move || reservation.settle_reply(&raw))
                    .await;
                let charged = match &settled {
                    Ok((_, cost)) => Some(cost.total()),
                    Err(LlmError::Budget(
                        BudgetError::EstimateExceeded { cost, .. }
                        | BudgetError::Flagged { cost, .. },
                    )) => Some(*cost),
                    // Settled from the usage alone: the guard charged exactly this.
                    Err(LlmError::Budget(BudgetError::Undecodable { settled: true, .. })) => {
                        (served.as_ref()).map(|s| guard_prices.cost(&s.usage, &s.model).total())
                    }
                    Err(_) => None,
                };
                observed.usage = served.map(|s| s.usage.tokens);
                observed.cost = charged;
                if let Some(rec) = record {
                    rec.cost = charged;
                }
                let (resp, cost) = settled?;
                return refusal_check(resp, cost);
            }
            Err(Attempt::Failed(e)) if !e.is_definitely_unbilled() => return Err(e.into()),
            Err(Attempt::Failed(e)) => e.into(),
            Err(Attempt::Stopped(reason)) => LlmError::RunStopped { reason },
        };
        // A release that fails stops the run (`guard_work`) and its error wins.
        self.guard_work(move || reservation.release()).await?;
        Err(err)
    }

    /// Send with retries. Before every attempt, a latched stop ends the loop. Every attempt
    /// that reaches the transport is counted in `attempts` (the `complete` span's retries).
    fn send(
        &self,
        transport: Arc<dyn Transport>,
        req: Arc<MessagesRequest>,
        attempts: Arc<AtomicU32>,
    ) -> Owned<Result<RawReply, Attempt>> {
        let backoff = ExponentialBuilder::default()
            .with_min_delay(Duration::from_secs(1))
            .with_max_delay(MAX_BACKOFF)
            .with_max_times(self.max_retries)
            .with_jitter();
        let sleep = Arc::clone(&self.sleep);
        let latch = Arc::clone(&self.latch);
        let attempt = move || {
            let (latch, transport, req) =
                (Arc::clone(&latch), Arc::clone(&transport), Arc::clone(&req));
            let attempts = Arc::clone(&attempts);
            async move {
                if let Some(reason) = latch.get() {
                    return Err(Attempt::Stopped(reason));
                }
                attempts.fetch_add(1, AtomicOrdering::Relaxed);
                transport.send(&req).await.map_err(Attempt::Failed)
            }
        };
        Box::pin(
            attempt
                .retry(backoff)
                .sleep(move |d| sleep(d))
                .when(Attempt::retryable)
                .adjust(Attempt::delay),
        )
    }

    /// Guard work (reserve, settle, release) in [`Self::blocking`]. A stop-worthy outcome
    /// ([`stops_run`]) is latched **by the blocking task itself**, before it returns, and so
    /// is a panic of that task (the ledger state is then unknown), so dropping the awaiting
    /// future (e.g. a caller's timeout) cannot lose the stop (D48).
    fn guard_work<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> Result<T, BudgetError> + Send + 'static,
    ) -> Owned<Result<T, LlmError>> {
        let latch = Arc::clone(&self.latch);
        let unwinding = LatchOnUnwind(Arc::clone(&latch));
        #[cfg(test)]
        let panic_after = Arc::clone(&self.panic_after_guard_work);
        let work = self.blocking(move || {
            let _unwinding = unwinding;
            // A stop reason is the error's `Display`, which carries no response text but
            // ledger-cleaned (so key-free) model names and flags (D50 d).
            let out = f();
            #[cfg(test)]
            if panic_after.load(Ordering::SeqCst) {
                std::panic::resume_unwind(Box::new("test: guard task panicked"));
            }
            if let Err(e) = &out
                && stops_run(e)
            {
                latch.set(reason(e.to_string()));
            }
            out
        });
        Box::pin(async move { Ok(work.await??) })
    }

    /// Run blocking guard work off the async runtime (file lock + fsync, D32). A failed
    /// task leaves the ledger state unknown, so it latches the stop.
    fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Owned<Result<T, LlmError>> {
        let latch = Arc::clone(&self.latch);
        #[cfg(test)]
        let fail = self.fail_next_blocking.swap(false, Ordering::SeqCst);
        Box::pin(async move {
            if tokio::runtime::Handle::try_current().is_err() {
                return Err(SetupError::NoRuntime.into());
            }
            let task_failed = |e: tokio::task::JoinError| {
                let reason = reason(format!("budget task failed: {e}"));
                latch.set(Arc::clone(&reason));
                LlmError::RunStopped { reason }
            };
            #[cfg(test)]
            if fail {
                let hook = || std::panic::resume_unwind(Box::new("test: guard task failed"));
                let Err(e) = tokio::task::spawn_blocking(hook).await;
                return Err(task_failed(e));
            }
            tokio::task::spawn_blocking(f).await.map_err(task_failed)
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

    /// End the run: the run's [`RunReport`] (`None` for a free client). In record mode, any
    /// fixture that could not be written is [`LlmError::Record`], carrying the report.
    pub async fn finish(self) -> Result<Option<RunReport>, LlmError> {
        let errors = match &self.mode {
            Mode::Paid {
                recorder: Some(rec),
                ..
            } => rec.take_record_errors(),
            _ => Vec::new(),
        };
        // Each of `errors` already latched the run when the recorder failed to write it.
        let report = self.budget_report().await;
        if errors.is_empty() {
            return report;
        }
        let report = report.ok().flatten().map(Box::new);
        Err(LlmError::Record { errors, report })
    }
}

/// The reply half of `rec` from a 2xx body: the decoded reply, or (undecodable) its model and
/// usage alone.
fn observe(rec: &mut CallRecord, raw: &RawReply) {
    rec.replied = true;
    match wire::decode_response(raw) {
        Ok(resp) => rec.reply(&resp),
        Err(_) => {
            if let Some(served) = wire::usage_from_body(&raw.body) {
                rec.served_model = Some(served.model);
                rec.usage = Some(served.usage);
            }
        }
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

/// Worth another attempt: rate limit with a `retry-after`, 500, 529 (any `retry-after`
/// at most [`MAX_BACKOFF`]), or never sent. The retry loop and [`LlmError::is_retryable`] both use it (D48).
/// Every retryable outcome is unbilled; `complete`'s release logic relies on that.
fn retryable(e: &TransportError) -> bool {
    match e {
        TransportError::Api {
            retry_after: Some(after),
            ..
        } if *after > MAX_BACKOFF => false,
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

/// The jittered exponential `next` delay, raised to `retry-after` and capped at
/// [`MAX_BACKOFF`]; `None` (give up) if the server asks for more than the cap.
fn backoff_for(e: &TransportError, next: Duration) -> Option<Duration> {
    let floor = match e {
        TransportError::Api {
            retry_after: Some(after),
            ..
        } if *after > MAX_BACKOFF => return None,
        TransportError::Api {
            retry_after: Some(after),
            ..
        } => *after,
        _ => Duration::ZERO,
    };
    Some(next.max(floor).min(MAX_BACKOFF))
}

/// Whether the current tokio runtime (call it only inside one) has its time driver, probed
/// on every `complete` that uses the production sleep, before reserving (D48). Tokio has
/// no non-panicking way to ask: creating a sleep panics without the driver, so the probe
/// catches that panic. On such a runtime the panic hook still runs (and prints) on every
/// call, and a build with `panic = "abort"` aborts here instead; on a runtime with a timer
/// nothing panics. Without it the first retry backoff would panic after reserving.
fn timer_enabled() -> bool {
    std::panic::catch_unwind(|| drop(tokio::time::sleep(Duration::ZERO))).is_ok()
}

/// Guard errors after which no further paid call is safe (spec M2/03 handoff, D32, D34).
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
#[cfg(test)]
const _: () = {
    // `complete` must stay spawnable.
    fn is_send<T: Send>(_: &T) {}
    #[allow(dead_code)]
    fn check(c: &LlmClient, r: MessagesRequest) {
        is_send(&c.complete(Role::Target, r));
    }
};

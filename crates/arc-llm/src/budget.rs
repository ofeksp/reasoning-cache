//! The budget guard: the single money gate for paid API calls (spec M2/03; D18, D32,
//! `docs/ARCHITECTURE.md#budget-guard-m2`).
//!
//! Before a call, the guard reserves the request's maximum cost
//! ([`PriceTable::max_cost`], D14) and refuses it if the per-run or monthly cap would be
//! exceeded. After the call, the reservation is settled at the actual cost, released at 0
//! when the request provably was not processed, or left open (counted at its estimate).
//! Every step is appended to one per-user JSONL ledger under an OS file lock before it
//! takes effect, so a crash mid-call still counts and concurrent processes (and worktrees)
//! share the caps. Feeds the paper's per-role cost reporting (Build× / Savings×, §3.4)
//! through [`RunReport`].
//!
//! Reserving and settling are crate-private: the only public paid path is the guarded
//! client (slice 04), and a cost comes only from an actual response or transport error.

mod ledger;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use secrecy::{ExposeSecret, SecretString};

use crate::Role;
use crate::pricing::{CallCost, MicroUsd, PriceTable, PricingError};
use crate::transport::{RawReply, TransportError};
use crate::wire::{self, MessagesRequest, MessagesResponse, ServedUsage, Usage};
use ledger::{Kind, Ledger, Line};

/// Per-run cap in dollars. Required: there is no library default (D18).
pub const BUDGET_ENV: &str = "ARC_BUDGET_USD";
/// Monthly cap in dollars over all runs; default and hard ceiling 200.
pub const MONTHLY_ENV: &str = "ARC_MONTHLY_BUDGET_USD";
/// Run id; default: UTC timestamp and process id, fixed once per process.
pub const RUN_ID_ENV: &str = "ARC_RUN_ID";
/// Seconds to wait for the ledger lock; default 30.
pub const LOCK_TIMEOUT_ENV: &str = "ARC_LEDGER_LOCK_TIMEOUT_SECS";
/// Largest allowed monthly cap ($200, CLAUDE.md "Budget"). Raising it is a code change.
pub const MONTHLY_CEILING: MicroUsd = MicroUsd(200_000_000);
const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest model name or flag value written to the ledger.
const MAX_NAME: usize = 128;
/// Written in place of a response string that is too long or has unexpected characters.
const INVALID: &str = "<invalid>";

/// Source of the current time (injected so tests can cross a month boundary).
pub(crate) trait Clock: Send + Sync + fmt::Debug {
    fn now(&self) -> Timestamp;
}

#[derive(Debug, Clone, Copy)]
struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// Caps, ledger location, run id and lock deadline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetConfig {
    /// Most this run may spend (`ARC_BUDGET_USD`).
    pub run_cap: MicroUsd,
    /// Most all runs together may spend in one UTC calendar month (`ARC_MONTHLY_BUDGET_USD`).
    pub monthly_cap: MicroUsd,
    /// The ledger file: always [`default_ledger_path`] outside tests (no env override, D18).
    pub ledger_path: PathBuf,
    /// This run's id (`ARC_RUN_ID`).
    pub run_id: String,
    /// Longest wait for the ledger lock (`ARC_LEDGER_LOCK_TIMEOUT_SECS`).
    pub lock_timeout: Duration,
}

impl BudgetConfig {
    /// Read the budget variables through `lookup` (pass `|k| std::env::var(k).ok()`).
    /// Blank values count as unset. Fails without `ARC_BUDGET_USD`, on a malformed value, on a
    /// monthly cap above [`MONTHLY_CEILING`], or without a per-user state directory. The
    /// ledger path is not configurable (D18).
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, BudgetError> {
        let get = |k: &str| lookup(k).filter(|v| !v.trim().is_empty());
        let run_cap = parse_usd(BUDGET_ENV, &get(BUDGET_ENV).ok_or(BudgetError::NoRunCap)?)?;
        let monthly_cap = match get(MONTHLY_ENV) {
            Some(v) => parse_usd(MONTHLY_ENV, &v)?,
            None => MONTHLY_CEILING,
        };
        if monthly_cap > MONTHLY_CEILING {
            return Err(BudgetError::InvalidEnv {
                var: MONTHLY_ENV,
                value: monthly_cap.to_string(),
                reason: format!(
                    "above the hard ceiling of {MONTHLY_CEILING}/month; raising the ceiling \
                     needs a code change and the user's OK"
                ),
            });
        }
        let ledger_path = default_ledger_path().ok_or(BudgetError::NoLedgerDir)?;
        let lock_timeout = match get(LOCK_TIMEOUT_ENV) {
            Some(v) => {
                Duration::from_secs(v.trim().parse().map_err(|_| BudgetError::InvalidEnv {
                    var: LOCK_TIMEOUT_ENV,
                    reason: "expected whole seconds".to_owned(),
                    value: v,
                })?)
            }
            None => DEFAULT_LOCK_TIMEOUT,
        };
        let run_id = get(RUN_ID_ENV).unwrap_or_else(default_run_id);
        Ok(Self {
            run_cap,
            monthly_cap,
            ledger_path,
            run_id,
            lock_timeout,
        })
    }
}

/// `<state dir>/reasoning-cache/ledger.jsonl`: `$XDG_STATE_HOME` or `~/.local/state` on
/// Linux, `~/Library/Application Support` on macOS (which has no state dir).
pub fn default_ledger_path() -> Option<PathBuf> {
    let dir = dirs::state_dir().or_else(dirs::data_dir)?;
    Some(dir.join("reasoning-cache").join("ledger.jsonl"))
}

/// This process's default run id (`<UTC timestamp>-<pid>`, fixed once per process).
fn default_run_id() -> String {
    static RUN_ID: OnceLock<String> = OnceLock::new();
    run_id_once(&RUN_ID, Timestamp::now)
}

/// The prefix that marks a live-lite run's id in the ledger (D64). A default run id starts with
/// a digit, so only [`live_lite_run_id`] (or a hand-set `ARC_RUN_ID`, which only makes the
/// live-lite cap stricter) produces it.
pub const LIVE_LITE_RUN_MARK: &str = "live-lite-";

/// The run id of a live-lite run (D62, D64): [`LIVE_LITE_RUN_MARK`] and this process's default
/// run id, so it is fixed per process and unique to it. The live-lite test sets it itself (its
/// environment masks `ARC_RUN_ID`), whoever starts it.
pub fn live_lite_run_id() -> String {
    format!("{LIVE_LITE_RUN_MARK}{}", default_run_id())
}

/// Whether `run_id` carries the live-lite mark (D64).
pub fn is_live_lite_run(run_id: &str) -> bool {
    run_id.starts_with(LIVE_LITE_RUN_MARK)
}

/// This UTC calendar month's spend of live-lite runs (D64, `scripts/live-lite`): what the guard
/// itself counts toward its monthly cap ([`BudgetGuard`]: same file, [`default_ledger_path`];
/// same validation; open reservations at their estimate, released ones at 0, settled ones at
/// cost; by the UTC month of each reservation, a later month counting too), restricted to run
/// ids with [`LIVE_LITE_RUN_MARK`]. Waits at most the guard's default lock timeout (30 s; not
/// `ARC_LEDGER_LOCK_TIMEOUT_SECS`). No ledger yet is $0; creates nothing.
///
/// # Errors
/// No per-user state directory, or any ledger the guard would refuse.
pub fn live_lite_month_spend() -> Result<MicroUsd, BudgetError> {
    let path = default_ledger_path().ok_or(BudgetError::NoLedgerDir)?;
    month_spend(
        &path,
        DEFAULT_LOCK_TIMEOUT,
        Timestamp::now(),
        is_live_lite_run,
    )
}

/// The spend [`BudgetGuard::reserve`] counts for the month of `now`, over the run ids `keep`
/// accepts, read under a shared lock (waiting at most `timeout`).
fn month_spend(
    path: &std::path::Path,
    timeout: Duration,
    now: Timestamp,
    keep: impl Fn(&str) -> bool,
) -> Result<MicroUsd, BudgetError> {
    let entries = match Ledger::shared(path, timeout)? {
        Some(mut ledger) => ledger.entries()?,
        None => Vec::new(),
    };
    Ok(month_spent(&entries, month_of(now), |e| keep(&e.run_id)))
}

/// The monthly-cap rule: reservations dated in `month` or later, at their current amount.
fn month_spent(
    entries: &[ledger::Entry],
    month: (i16, i8),
    keep: impl Fn(&ledger::Entry) -> bool,
) -> MicroUsd {
    entries
        .iter()
        .filter(|e| month_of(e.ts) >= month && keep(e))
        .map(|e| e.amount)
        .sum()
}

/// The default run id, generated once into `cell` (process-wide in production), so every
/// guard built in a process shares one run cap.
fn run_id_once(cell: &OnceLock<String>, now: impl FnOnce() -> Timestamp) -> String {
    cell.get_or_init(|| {
        let now = now().strftime("%Y%m%dT%H%M%SZ");
        format!("{now}-{}", std::process::id())
    })
    .clone()
}

/// Dollars (`5`, `0.25`, at most 6 decimals) to micro-dollars, exactly.
fn parse_usd(var: &'static str, value: &str) -> Result<MicroUsd, BudgetError> {
    let bad = |reason: &str| BudgetError::InvalidEnv {
        var,
        value: value.to_owned(),
        reason: reason.to_owned(),
    };
    let t = value.trim();
    let (whole, frac) = t.split_once('.').unwrap_or((t, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(frac) || frac.len() > 6 {
        return Err(bad("expected dollars like 5 or 0.25, at most 6 decimals"));
    }
    let too_large = || bad("too large");
    let whole: u64 = whole.parse().map_err(|_| too_large())?;
    let frac: u64 = format!("{frac:0<6}").parse().map_err(|_| too_large())?;
    whole
        .checked_mul(1_000_000)
        .and_then(|w| w.checked_add(frac))
        .map(MicroUsd)
        .ok_or_else(too_large)
}

/// `s` if it is a plausible model name or flag value, else [`INVALID`].
fn clean(s: &str) -> String {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"._:@-".contains(&b);
    if !s.is_empty() && s.len() <= MAX_NAME && s.bytes().all(ok) {
        s.to_owned()
    } else {
        INVALID.to_owned()
    }
}

/// A `field=value` flag with both sides cleaned.
fn clean_flag(s: &str) -> String {
    s.split_once('=')
        .map_or_else(|| clean(s), |(f, v)| format!("{}={}", clean(f), clean(v)))
}

/// Which cap refused a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    /// Per-run cap.
    Run,
    /// Monthly cap over all runs.
    Monthly,
}

impl fmt::Display for Cap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Cap::Run => "run",
            Cap::Monthly => "monthly",
        })
    }
}

/// Budget guard errors. Every one of them means: do not (or no longer) make paid calls.
#[derive(Debug, thiserror::Error)]
pub enum BudgetError {
    /// `ARC_BUDGET_USD` is not set (D18).
    #[error("{BUDGET_ENV} is not set: a per-run budget cap is required for paid calls")]
    NoRunCap,
    /// A budget variable is malformed or out of bounds.
    #[error("invalid {var}={value:?}: {reason}")]
    InvalidEnv {
        /// Variable name.
        var: &'static str,
        /// Its value.
        value: String,
        /// What is wrong.
        reason: String,
    },
    /// No per-user state directory (`HOME` / `XDG_STATE_HOME` unset) for the ledger.
    #[error("no per-user state directory for the budget ledger (is HOME set?)")]
    NoLedgerDir,
    /// The request could not be priced (e.g. a model missing from the price table).
    #[error("cannot price the request")]
    Pricing(#[from] PricingError),
    /// Paid call refused before reserving: a content block the estimate cannot bound
    /// (D48). Nothing was written or sent; the run is not stopped.
    #[error(
        "message {message}: content block {} cannot be bounded by the budget estimate; paid \
         calls accept only text, thinking, redacted_thinking and fallback blocks",
        block_type.as_deref().map_or_else(|| "has no string `type`".to_owned(), |t| format!("type {t}"))
    )]
    Unboundable {
        /// Index of the message in `messages`.
        message: usize,
        /// The block's wire `type`, cut to its first 64 characters and stored quoted and
        /// Debug-escaped (log-safe when printed), or `None` if missing / not a string / not
        /// an object.
        block_type: Option<String>,
    },
    /// Paid call refused before reserving: its `max_tokens` exceeds the opaque-block
    /// allowance, so an opaque block in its reply could not be bounded later (D24, D48).
    #[error(
        "max_tokens {max_tokens} exceeds opaque_block_tokens {allowance}: lower the role's \
         max_tokens, or raise opaque_block_tokens in the bundled config/prices.toml (a code \
         change, D18)"
    )]
    MaxTokensAboveAllowance {
        /// The request's `max_tokens`.
        max_tokens: u32,
        /// The bundled `opaque_block_tokens`.
        allowance: u64,
    },
    /// The call was refused: `spent + estimate` would exceed `limit`.
    #[error("{cap} cap {limit} would be exceeded: spent {spent} + estimate {estimate}")]
    WouldExceed {
        /// The cap that refused.
        cap: Cap,
        /// Already spent or reserved under that cap.
        spent: MicroUsd,
        /// This call's maximum cost.
        estimate: MicroUsd,
        /// The cap.
        limit: MicroUsd,
    },
    /// The ledger has an invalid line; no call is allowed until it is repaired.
    #[error("corrupt budget ledger {}:{line}: {reason}", path.display())]
    Ledger {
        /// Ledger file.
        path: PathBuf,
        /// 1-based line number.
        line: usize,
        /// What is wrong.
        reason: String,
    },
    /// The ledger file is not safe to trust (owner, permissions or type).
    #[error("refusing budget ledger {}: {reason}", path.display())]
    UnsafeLedger {
        /// Ledger file.
        path: PathBuf,
        /// What is wrong.
        reason: &'static str,
    },
    /// Another process held the ledger lock for longer than the deadline.
    #[error("budget ledger {} still locked after {waited:?}", path.display())]
    LockTimeout {
        /// Ledger file.
        path: PathBuf,
        /// How long we waited.
        waited: Duration,
    },
    /// The ledger could not be read or written (a symlinked ledger fails here too).
    #[error("budget ledger {}", path.display())]
    Io {
        /// Ledger file.
        path: PathBuf,
        /// I/O error.
        source: std::io::Error,
    },
    /// Settled (already recorded), but priced with an unknown model or a non-standard
    /// modifier. The guard has no latch: the client must stop the run.
    #[error(
        "call cost {cost} is flagged: unknown models {unknown_models:?}, non-standard {nonstandard:?}"
    )]
    Flagged {
        /// Models missing from the price table (priced at the dearest rates), cleaned.
        unknown_models: Vec<String>,
        /// Non-standard `field=value` modifiers, cleaned.
        nonstandard: Vec<String>,
        /// The recorded cost.
        cost: MicroUsd,
    },
    /// Settled (already recorded) above its estimate: a bug in the estimate. The client
    /// must stop the run.
    #[error("call cost {cost} exceeded its estimate {estimate}")]
    EstimateExceeded {
        /// The reserved estimate.
        estimate: MicroUsd,
        /// The recorded cost.
        cost: MicroUsd,
    },
    /// A 2xx body could not be decoded. If `settled`, its usage was still read and recorded;
    /// otherwise the reservation stays open at its estimate. `settle_error` is the error from
    /// settling from the usage, if any (e.g. `Flagged`, or a ledger write failure).
    #[error(
        "undecodable response (cost {}){}",
        if *settled { "recorded" } else { "held at estimate" },
        settle_error.as_ref().map_or_else(String::new, |e| format!("; settling it: {e}"))
    )]
    Undecodable {
        /// The decode error.
        source: TransportError,
        /// Whether the call's cost is in the ledger.
        settled: bool,
        /// Error from settling from the usage.
        settle_error: Option<Box<BudgetError>>,
    },
}

#[derive(Debug)]
struct Inner {
    config: BudgetConfig,
    prices: Arc<PriceTable>,
    clock: Arc<dyn Clock>,
    /// In-process refusal counts, by [`Role::index`] (not in the ledger).
    refusals: [AtomicU32; 5],
}

/// The single money gate. Cheap to clone; clones share the refusal counts.
///
/// Build it with [`BudgetGuard::from_env`]; read spend with [`BudgetGuard::report`].
/// Reserving and settling are crate-private (the guarded client is the only paid path).
/// Every operation **blocks** on a file lock (up to `lock_timeout`) and an fsync: from
/// async code, call it through `spawn_blocking`.
///
/// ```no_run
/// let guard = arc_llm::BudgetGuard::from_env(|k| std::env::var(k).ok())?;
/// println!("{}", guard.report()?);
/// # Ok::<(), arc_llm::BudgetError>(())
/// ```
/// Code outside the crate cannot reserve:
/// ```compile_fail,E0624
/// # let guard = arc_llm::BudgetGuard::from_env(|_| None).unwrap();
/// # let req: arc_llm::wire::MessagesRequest = todo!();
/// let reservation = guard.reserve(arc_llm::Role::Source, &req);
/// ```
/// cannot name a reservation to settle it, at any cost:
/// ```compile_fail,E0603
/// fn settle(r: arc_llm::budget::Reservation, s: &arc_llm::wire::ServedUsage) {
///     let _ = r.settle(s);
/// }
/// ```
/// and cannot build a guard around its own config, prices or clock:
/// ```compile_fail,E0624
/// let guard = arc_llm::BudgetGuard::new(todo!(), todo!(), todo!());
/// ```
#[derive(Debug, Clone)]
pub struct BudgetGuard {
    inner: Arc<Inner>,
}

const _: fn() = || {
    fn ok<T: Send + 'static>() {}
    ok::<Reservation>();
    ok::<BudgetGuard>();
};

impl BudgetGuard {
    pub(crate) fn new(
        config: BudgetConfig,
        prices: Arc<PriceTable>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let refusals = Default::default();
        Self {
            inner: Arc::new(Inner {
                config,
                prices,
                clock,
                refusals,
            }),
        }
    }

    /// [`BudgetConfig::from_env`] and the **bundled** price table ([`PriceTable::bundled`];
    /// `ARC_PRICES_PATH` is never read here, D18) on the system clock. Fails without
    /// `ARC_BUDGET_USD`. Touches no file.
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, BudgetError> {
        let config = BudgetConfig::from_env(&lookup)?;
        let prices = Arc::new(PriceTable::bundled()?);
        Ok(Self::new(config, prices, Arc::new(SystemClock)))
    }

    /// A guard on `config` (any ledger path, e.g. in a temp dir), with the **bundled** price
    /// table on the system clock, for other crates' tests (feature `test-support`; D18 keeps
    /// the ledger path fixed everywhere else). Touches no file.
    ///
    /// # Errors
    /// The bundled price table could not be loaded.
    #[cfg(feature = "test-support")]
    pub fn for_tests(config: BudgetConfig) -> Result<Self, BudgetError> {
        let prices = Arc::new(PriceTable::bundled()?);
        Ok(Self::new(config, prices, Arc::new(SystemClock)))
    }

    /// The configuration in use.
    pub fn config(&self) -> &BudgetConfig {
        &self.inner.config
    }

    /// The bundled price table the guard settles with (the call log prices an undecodable
    /// settled reply with it, D62).
    pub(crate) fn prices(&self) -> Arc<PriceTable> {
        Arc::clone(&self.inner.prices)
    }

    /// The price table's `opaque_block_tokens` (D24): no paid `max_tokens` may exceed it.
    pub(crate) fn opaque_block_tokens(&self) -> u64 {
        self.inner.prices.opaque_block_tokens()
    }

    /// Hold `req`'s maximum cost for `role`, or refuse it.
    ///
    /// Under an exclusive lock on the ledger: spend is recomputed from the whole ledger
    /// (open reservations at their estimate, closed ones at their cost); the call is refused
    /// with [`BudgetError::WouldExceed`] if it would push this run's spend past the run cap,
    /// or the spend of the current UTC calendar month (all runs; reservations dated in a
    /// later month count too) past the monthly cap. Otherwise a `reserve` line is written
    /// and synced. Every error leaves the ledger as it was (a failed append is truncated
    /// away; D32).
    pub(crate) fn reserve(
        &self,
        role: Role,
        req: &MessagesRequest,
    ) -> Result<Reservation, BudgetError> {
        if let Some(e) = unbounded(&self.inner.prices, req) {
            self.inner.refusals[role.index()].fetch_add(1, Ordering::Relaxed);
            return Err(e);
        }
        let estimate = self.inner.prices.max_cost(req)?;
        let cfg = &self.inner.config;
        let mut ledger = Ledger::exclusive(&cfg.ledger_path, cfg.lock_timeout)?;
        let entries = ledger.entries()?;
        let now = self.inner.clock.now();
        let month = month_of(now);
        let sum = |keep: &dyn Fn(&ledger::Entry) -> bool| -> MicroUsd {
            entries.iter().filter(|e| keep(e)).map(|e| e.amount).sum()
        };
        let checks = [
            (Cap::Run, sum(&|e| e.run_id == cfg.run_id), cfg.run_cap),
            (
                Cap::Monthly,
                month_spent(&entries, month, |_| true),
                cfg.monthly_cap,
            ),
        ];
        for (cap, spent, limit) in checks {
            if spent + estimate > limit {
                self.inner.refusals[role.index()].fetch_add(1, Ordering::Relaxed);
                return Err(BudgetError::WouldExceed {
                    cap,
                    spent,
                    estimate,
                    limit,
                });
            }
        }
        let id = format!("r{}", entries.len() + 1);
        let mut line = Line::new(
            Kind::Reserve,
            now,
            &id,
            &cfg.run_id,
            role,
            clean(&req.model),
        );
        line.estimate_micro_usd = Some(estimate.0);
        ledger.append(&line)?;
        Ok(Reservation {
            guard: Arc::clone(&self.inner),
            id,
            role,
            model: req.model.clone(),
            estimate,
            redact: None,
        })
    }

    /// Calls, refusals, open reservations and cost per role for this run id, from the
    /// ledger (refusals: this guard and its clones only). Creates nothing.
    pub fn report(&self) -> Result<RunReport, BudgetError> {
        let cfg = &self.inner.config;
        let entries = match Ledger::shared(&cfg.ledger_path, cfg.lock_timeout)? {
            Some(mut ledger) => ledger.entries()?,
            None => Vec::new(),
        };
        let mut roles = Role::ALL.map(|role| RoleStats {
            role,
            calls: 0,
            refusals: 0,
            open: 0,
            cost: MicroUsd::ZERO,
        });
        for (stats, refused) in roles.iter_mut().zip(&self.inner.refusals) {
            stats.refusals = refused.load(Ordering::Relaxed);
        }
        for e in entries.iter().filter(|e| e.run_id == cfg.run_id) {
            let s = &mut roles[e.role.index()];
            s.calls = s.calls.saturating_add(1);
            s.open = s.open.saturating_add(u32::from(e.open));
            s.cost = s.cost + e.amount;
        }
        Ok(RunReport {
            run_id: cfg.run_id.clone(),
            roles,
        })
    }
}

/// Longest block type kept in [`BudgetError::Unboundable`].
const MAX_TYPE_CHARS: usize = 64;
/// Wire types [`PriceTable::max_cost`] bounds: `text` and `fallback` by bytes (a fallback
/// marker carries no hidden billed content), opaque blocks by the allowance (D24, D48).
const BOUNDABLE: [&str; 4] = ["text", "thinking", "redacted_thinking", "fallback"];

/// Why `max_cost` would not bound `req` on a paid call (D48): a block whose wire type it
/// cannot bound, or a `max_tokens` above the opaque-block allowance (any opaque block of
/// the reply could later be echoed by a role with a smaller `max_tokens`). `max_cost`
/// itself stays total, since free callers meter through it (D43 e).
fn unbounded(prices: &PriceTable, req: &MessagesRequest) -> Option<BudgetError> {
    let blocks = req.messages.iter().enumerate();
    let mut types = blocks.flat_map(|(i, m)| m.content.iter().map(move |b| (i, b.wire_type())));
    if let Some((message, t)) = types.find(|(_, t)| !t.is_some_and(|t| BOUNDABLE.contains(&t))) {
        let block_type =
            t.map(|t| format!("{:?}", t.chars().take(MAX_TYPE_CHARS).collect::<String>()));
        return Some(BudgetError::Unboundable {
            message,
            block_type,
        });
    }
    let (max_tokens, allowance) = (req.max_tokens.get(), prices.opaque_block_tokens());
    (u64::from(max_tokens) > allowance).then_some(BudgetError::MaxTokensAboveAllowance {
        max_tokens,
        allowance,
    })
}

/// `(year, month)` in UTC.
fn month_of(ts: Timestamp) -> (i16, i8) {
    let d = TimeZone::UTC.to_datetime(ts);
    (d.year(), d.month())
}

/// A held estimate. Settle it with the response, or [`Reservation::release`] it after an
/// unbilled failure. Dropped unsettled, it stays counted at its estimate (conservative).
#[must_use = "an unsettled reservation stays counted at its full estimate"]
#[derive(Debug)]
pub(crate) struct Reservation {
    guard: Arc<Inner>,
    id: String,
    role: Role,
    model: String,
    estimate: MicroUsd,
    /// The live client's API key: a response string containing it is written as
    /// [`INVALID`] (D50 d).
    redact: Option<SecretString>,
}

impl Reservation {
    /// Write any response string that contains `key` to the ledger as [`INVALID`] (still
    /// priced as served, and flagged).
    pub(crate) fn redacting(mut self, key: Option<SecretString>) -> Self {
        self.redact = key;
        self
    }

    /// Ledger id of this reservation (`r<N>`).
    #[cfg(test)]
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// The held maximum cost.
    pub(crate) fn estimate(&self) -> MicroUsd {
        self.estimate
    }

    /// Record the actual cost of an answered call from its served model and usage (D16:
    /// each attempt at the model that ran it). Records first; then returns
    /// [`BudgetError::Flagged`] if the cost has unknown models or non-standard modifiers, or
    /// [`BudgetError::EstimateExceeded`] if it is above the estimate.
    pub(crate) fn settle(self, served: &ServedUsage) -> Result<CallCost, BudgetError> {
        self.settle_usage(&served.usage, &served.model)
    }

    /// [`Reservation::settle`] from a decoded response.
    pub(crate) fn settle_response(self, resp: &MessagesResponse) -> Result<CallCost, BudgetError> {
        self.settle_usage(&resp.usage, &resp.model)
    }

    /// Decode a 2xx reply and settle it. If full decoding fails, the usage is read with
    /// [`wire::usage_from_body`] and settled, and [`BudgetError::Undecodable`] is returned
    /// either way, carrying the decode error and any settle error.
    pub(crate) fn settle_reply(
        self,
        raw: &RawReply,
    ) -> Result<(MessagesResponse, CallCost), BudgetError> {
        let source = match wire::decode_response(raw) {
            Ok(resp) => {
                let cost = self.settle_response(&resp)?;
                return Ok((resp, cost));
            }
            Err(e) => e,
        };
        let (settled, settle_error) = match wire::usage_from_body(&raw.body) {
            None => (false, None),
            Some(served) => match self.settle(&served) {
                Ok(_) => (true, None),
                Err(e) => {
                    let recorded = matches!(
                        e,
                        BudgetError::Flagged { .. } | BudgetError::EstimateExceeded { .. }
                    );
                    (recorded, Some(Box::new(e)))
                }
            },
        };
        Err(BudgetError::Undecodable {
            source,
            settled,
            settle_error,
        })
    }

    /// Release at cost 0: the call provably was not processed
    /// ([`TransportError::is_definitely_unbilled`], or a stop before any billed attempt).
    /// A failure that may have been billed is never released: drop the reservation, and it
    /// stays open at its estimate (D18).
    pub(crate) fn release(self) -> Result<(), BudgetError> {
        let model = self.model.clone();
        self.record(Kind::Release, &model, &CallCost::default())
            .map(drop)
    }

    fn settle_usage(self, usage: &Usage, served_model: &str) -> Result<CallCost, BudgetError> {
        let cost = self.guard.prices.cost(usage, served_model);
        let estimate = self.estimate;
        let line = self.record(Kind::Settle, served_model, &cost)?;
        if !line.unknown_models.is_empty() || !line.nonstandard.is_empty() {
            let (unknown_models, nonstandard) = (line.unknown_models, line.nonstandard);
            return Err(BudgetError::Flagged {
                unknown_models,
                nonstandard,
                cost: cost.total(),
            });
        }
        if cost.total() > estimate {
            return Err(BudgetError::EstimateExceeded {
                estimate,
                cost: cost.total(),
            });
        }
        Ok(cost)
    }

    /// Append a closing line; response strings are cleaned (an invalid one, or one holding
    /// the redacted key, is still priced and flagged). Returns the line written.
    fn record(self, kind: Kind, model: &str, cost: &CallCost) -> Result<Line, BudgetError> {
        // The key becomes a space, which `clean` never passes: that string is `<invalid>`.
        // Case-insensitive: pricing lowercases flag values (`speed=...`) before they get here.
        let key = (self.redact.as_ref())
            .map(|k| SecretString::from(k.expose_secret().to_ascii_lowercase()));
        let scrub = |s: &str| match &key {
            Some(k) if s.to_ascii_lowercase().contains(k.expose_secret()) => {
                s.to_ascii_lowercase().replace(k.expose_secret(), " ")
            }
            _ => s.to_owned(),
        };
        let g = &self.guard;
        let mut line = Line::new(
            kind,
            g.clock.now(),
            &self.id,
            &g.config.run_id,
            self.role,
            clean(&scrub(model)),
        );
        line.cost_micro_usd = Some(cost.total().0);
        let mut by_model = BTreeMap::new();
        for (m, c) in cost.by_model() {
            let sum: &mut u64 = by_model.entry(clean(&scrub(m))).or_default();
            *sum = sum.saturating_add(c.0);
        }
        line.by_model = by_model;
        line.unknown_models = cost
            .unknown_models()
            .iter()
            .map(|m| clean(&scrub(m)))
            .collect();
        // An invalid served model is flagged even when `iterations` priced the call.
        if line.model == INVALID && !line.unknown_models.iter().any(|m| m == INVALID) {
            line.unknown_models.push(INVALID.to_owned());
        }
        line.nonstandard = cost
            .nonstandard()
            .iter()
            .map(|f| clean_flag(&scrub(f)))
            .collect();
        Ledger::exclusive(&g.config.ledger_path, g.config.lock_timeout)?.append(&line)?;
        Ok(line)
    }
}

/// One role's line in a [`RunReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleStats {
    /// The role.
    pub role: Role,
    /// Reservations made (answered, failed or open).
    pub calls: u32,
    /// Calls refused by a cap.
    pub refusals: u32,
    /// Reservations still open (counted at their estimate).
    pub open: u32,
    /// Settled cost plus open estimates.
    pub cost: MicroUsd,
}

/// Cost per role for one run (the paper's Build× / Savings× inputs, §3.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    /// The run.
    pub run_id: String,
    /// One entry per role, in [`Role::ALL`] order.
    pub roles: [RoleStats; 5],
}

impl RunReport {
    /// Stats for `role`.
    pub fn role(&self, role: Role) -> RoleStats {
        self.roles[role.index()]
    }

    /// Cost over all roles.
    pub fn total_cost(&self) -> MicroUsd {
        self.roles.iter().map(|s| s.cost).sum()
    }
}

impl fmt::Display for RunReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "run {}", self.run_id)?;
        writeln!(
            f,
            "{:<5} {:>6} {:>8} {:>5} {:>14}",
            "role", "calls", "refused", "open", "cost"
        )?;
        for s in &self.roles {
            let role = s.role.to_string();
            writeln!(
                f,
                "{role:<5} {:>6} {:>8} {:>5} {:>14}",
                s.calls, s.refusals, s.open, s.cost
            )?;
        }
        write!(f, "{:<5} {:>35}", "total", self.total_cost())
    }
}

#[cfg(test)]
mod tests;

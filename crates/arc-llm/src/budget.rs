//! The budget guard: the single money gate for paid API calls (spec M2/03; D18,
//! `docs/ARCHITECTURE.md#budget-guard-m2`).
//!
//! Before a call, [`BudgetGuard::reserve`] holds the request's maximum cost
//! ([`PriceTable::max_cost`], D14) and refuses it if the per-run or monthly cap would be
//! exceeded. After the call, the [`Reservation`] is settled at the actual cost, released at 0
//! when the request provably was not processed, or left open (counted at its estimate).
//! Every step is appended to a JSONL ledger under an OS file lock before it takes effect,
//! so a crash mid-call still counts and concurrent processes share the caps. Feeds the
//! paper's per-role cost reporting (Build× / Savings×, §3.4) through [`RunReport`].

mod ledger;

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::Role;
use crate::pricing::{CallCost, MicroUsd, PriceTable, PricingError};
use crate::transport::{RawReply, TransportError};
use crate::wire::{self, MessagesRequest, MessagesResponse, ServedUsage, Usage};
use ledger::{Kind, Ledger, Line};

/// Per-run cap in dollars. Required: there is no library default (D18).
pub const BUDGET_ENV: &str = "ARC_BUDGET_USD";
/// Monthly cap in dollars over all runs; default 200.
pub const MONTHLY_ENV: &str = "ARC_MONTHLY_BUDGET_USD";
/// Ledger file; default `runs/ledger.jsonl`.
pub const LEDGER_ENV: &str = "ARC_LEDGER_PATH";
/// Run id; default: UTC timestamp and process id.
pub const RUN_ID_ENV: &str = "ARC_RUN_ID";
const DEFAULT_MONTHLY: MicroUsd = MicroUsd(200_000_000);
const DEFAULT_LEDGER: &str = "runs/ledger.jsonl";

/// Source of the current time (injected so tests can cross a month boundary).
pub trait Clock: Send + Sync + fmt::Debug {
    /// Now.
    fn now(&self) -> Timestamp;
}

/// The system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// Caps, ledger location and run id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetConfig {
    /// Most this run may spend (`ARC_BUDGET_USD`).
    pub run_cap: MicroUsd,
    /// Most all runs together may spend in one UTC calendar month (`ARC_MONTHLY_BUDGET_USD`).
    pub monthly_cap: MicroUsd,
    /// The ledger file (`ARC_LEDGER_PATH`).
    pub ledger_path: PathBuf,
    /// This run's id (`ARC_RUN_ID`).
    pub run_id: String,
}

impl BudgetConfig {
    /// Read the `ARC_*` budget variables through `lookup` (pass `|k| std::env::var(k).ok()`).
    /// Blank values count as unset. Fails without `ARC_BUDGET_USD` or on a malformed amount.
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, BudgetError> {
        let get = |k: &str| lookup(k).filter(|v| !v.trim().is_empty());
        let run_cap = parse_usd(BUDGET_ENV, &get(BUDGET_ENV).ok_or(BudgetError::NoRunCap)?)?;
        let monthly_cap = match get(MONTHLY_ENV) {
            Some(v) => parse_usd(MONTHLY_ENV, &v)?,
            None => DEFAULT_MONTHLY,
        };
        Ok(Self {
            run_cap,
            monthly_cap,
            ledger_path: get(LEDGER_ENV).map_or_else(|| DEFAULT_LEDGER.into(), PathBuf::from),
            run_id: get(RUN_ID_ENV).unwrap_or_else(|| {
                let now = Timestamp::now().strftime("%Y%m%dT%H%M%SZ");
                format!("{now}-{}", std::process::id())
            }),
        })
    }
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
    /// A budget variable is malformed.
    #[error("invalid {var}={value:?}: {reason}")]
    InvalidEnv {
        /// Variable name.
        var: &'static str,
        /// Its value.
        value: String,
        /// What is wrong.
        reason: String,
    },
    /// The request could not be priced (e.g. a model missing from the price table).
    #[error("cannot price the request")]
    Pricing(#[from] PricingError),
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
    /// The ledger could not be read or written.
    #[error("budget ledger {}", path.display())]
    Io {
        /// Ledger file.
        path: PathBuf,
        /// I/O error.
        source: std::io::Error,
    },
    /// Settled (already recorded), but priced with an unknown model or a non-standard
    /// modifier. The run must stop.
    #[error(
        "call cost {cost} is flagged: unknown models {unknown_models:?}, non-standard {nonstandard:?}"
    )]
    Flagged {
        /// Models missing from the price table (priced at the dearest rates).
        unknown_models: Vec<String>,
        /// Non-standard `field=value` modifiers.
        nonstandard: Vec<String>,
        /// The recorded cost.
        cost: MicroUsd,
    },
    /// Settled (already recorded) above its estimate: a bug in the estimate. The run must stop.
    #[error("call cost {cost} exceeded its estimate {estimate}")]
    EstimateExceeded {
        /// The reserved estimate.
        estimate: MicroUsd,
        /// The recorded cost.
        cost: MicroUsd,
    },
    /// A 2xx body could not be decoded. If `settled`, its usage was still read and recorded;
    /// otherwise the reservation stays open at its estimate.
    #[error("undecodable response (cost {})", if *settled { "recorded" } else { "held at estimate" })]
    Undecodable {
        /// The decode error.
        source: TransportError,
        /// Whether the call was settled from its usage.
        settled: bool,
    },
}

#[derive(Debug)]
struct Inner {
    config: BudgetConfig,
    prices: Arc<PriceTable>,
    clock: Arc<dyn Clock>,
    /// In-process refusal counts, by [`Role::ALL`] position (not in the ledger).
    refusals: [AtomicU32; 5],
}

/// The single money gate. Cheap to clone; clones share the refusal counts.
#[derive(Debug, Clone)]
pub struct BudgetGuard {
    inner: Arc<Inner>,
}

impl BudgetGuard {
    /// A guard with explicit configuration, prices and clock.
    pub fn new(config: BudgetConfig, prices: Arc<PriceTable>, clock: Arc<dyn Clock>) -> Self {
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

    /// [`BudgetConfig::from_env`] and [`PriceTable::from_env`] on the system clock. Fails
    /// without `ARC_BUDGET_USD`.
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, BudgetError> {
        let config = BudgetConfig::from_env(&lookup)?;
        let prices = Arc::new(PriceTable::from_env(&lookup)?);
        Ok(Self::new(config, prices, Arc::new(SystemClock)))
    }

    /// The configuration in use.
    pub fn config(&self) -> &BudgetConfig {
        &self.inner.config
    }

    /// Hold `req`'s maximum cost for `role`, or refuse it.
    ///
    /// Under an exclusive lock on the ledger: spend is recomputed from the whole ledger
    /// (open reservations at their estimate, closed ones at their cost); the call is refused
    /// with [`BudgetError::WouldExceed`] if it would push this run's spend past the run cap,
    /// or the spend of the current UTC calendar month (all runs; reservations dated in a
    /// later month count too) past the monthly cap. Otherwise a `reserve` line is written
    /// and synced. Every error, refusals included, writes nothing.
    pub fn reserve(&self, role: Role, req: &MessagesRequest) -> Result<Reservation, BudgetError> {
        let estimate = self.inner.prices.max_cost(req)?;
        let cfg = &self.inner.config;
        let mut ledger = Ledger::exclusive(&cfg.ledger_path)?;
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
                sum(&|e| month_of(e.ts) >= month),
                cfg.monthly_cap,
            ),
        ];
        for (cap, spent, limit) in checks {
            if spent + estimate > limit {
                self.inner.refusals[role_index(role)].fetch_add(1, Ordering::Relaxed);
                return Err(BudgetError::WouldExceed {
                    cap,
                    spent,
                    estimate,
                    limit,
                });
            }
        }
        let id = format!("r{}", entries.len() + 1);
        let mut line = Line::new(Kind::Reserve, now, &id, &cfg.run_id, role, &req.model);
        line.estimate_micro_usd = Some(estimate.0);
        ledger.append(&line)?;
        Ok(Reservation {
            guard: Arc::clone(&self.inner),
            id,
            role,
            model: req.model.clone(),
            estimate,
        })
    }

    /// Calls, refusals, open reservations and cost per role for this run id, from the
    /// ledger (refusals: this guard and its clones only).
    pub fn report(&self) -> Result<RunReport, BudgetError> {
        let cfg = &self.inner.config;
        let entries = match Ledger::shared(&cfg.ledger_path)? {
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
            let s = &mut roles[role_index(e.role)];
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

/// `(year, month)` in UTC.
fn month_of(ts: Timestamp) -> (i16, i8) {
    let d = TimeZone::UTC.to_datetime(ts);
    (d.year(), d.month())
}

fn role_index(role: Role) -> usize {
    Role::ALL.iter().position(|r| *r == role).unwrap_or(0)
}

/// A held estimate. Settle it with the response, or [`Reservation::settle_failed`] on a
/// transport error. Dropped unsettled, it stays counted at its estimate (conservative).
#[must_use = "an unsettled reservation stays counted at its full estimate"]
#[derive(Debug)]
pub struct Reservation {
    guard: Arc<Inner>,
    id: String,
    role: Role,
    model: String,
    estimate: MicroUsd,
}

impl Reservation {
    /// Ledger id of this reservation.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The held maximum cost.
    pub fn estimate(&self) -> MicroUsd {
        self.estimate
    }

    /// Record the actual cost of an answered call from its served model and usage (D16:
    /// each attempt at the model that ran it). Records first; then returns
    /// [`BudgetError::Flagged`] if the cost has unknown models or non-standard modifiers, or
    /// [`BudgetError::EstimateExceeded`] if it is above the estimate.
    pub fn settle(self, served: &ServedUsage) -> Result<CallCost, BudgetError> {
        self.settle_usage(&served.usage, &served.model)
    }

    /// [`Reservation::settle`] from a decoded response.
    pub fn settle_response(self, resp: &MessagesResponse) -> Result<CallCost, BudgetError> {
        self.settle_usage(&resp.usage, &resp.model)
    }

    /// Decode a 2xx reply and settle it. If full decoding fails, the usage is read with
    /// [`wire::usage_from_body`] and settled, and [`BudgetError::Undecodable`] is returned
    /// either way (`settled: false` leaves the reservation open at its estimate).
    pub fn settle_reply(self, raw: &RawReply) -> Result<(MessagesResponse, CallCost), BudgetError> {
        match wire::decode_response(raw) {
            Ok(resp) => {
                let cost = self.settle_response(&resp)?;
                Ok((resp, cost))
            }
            Err(source) => {
                let served = wire::usage_from_body(&raw.body);
                let settled = served.is_some();
                if let Some(served) = served {
                    self.settle(&served)?;
                }
                Err(BudgetError::Undecodable { source, settled })
            }
        }
    }

    /// The call failed. Released at cost 0 only when the request provably was not
    /// processed: an API error status ([`TransportError::Api`]) or a network failure before
    /// sending (`Network { sent: false }`). Anything else (`sent: true`, `Decode`, `Io`, …)
    /// may have been billed, so the reservation stays open at its estimate (D18).
    pub fn settle_failed(self, err: &TransportError) -> Result<(), BudgetError> {
        match err {
            TransportError::Api { .. } | TransportError::Network { sent: false, .. } => {
                let model = self.model.clone();
                self.record(Kind::Release, &model, &CallCost::default())
            }
            _ => Ok(()),
        }
    }

    fn settle_usage(self, usage: &Usage, served_model: &str) -> Result<CallCost, BudgetError> {
        let cost = self.guard.prices.cost(usage, served_model);
        let estimate = self.estimate;
        self.record(Kind::Settle, served_model, &cost)?;
        if !cost.unknown_models().is_empty() || !cost.nonstandard().is_empty() {
            return Err(BudgetError::Flagged {
                unknown_models: cost.unknown_models().to_vec(),
                nonstandard: cost.nonstandard().to_vec(),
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

    fn record(self, kind: Kind, model: &str, cost: &CallCost) -> Result<(), BudgetError> {
        let g = &self.guard;
        let mut line = Line::new(
            kind,
            g.clock.now(),
            &self.id,
            &g.config.run_id,
            self.role,
            model,
        );
        line.cost_micro_usd = Some(cost.total().0);
        line.by_model = cost
            .by_model()
            .iter()
            .map(|(m, c)| (m.clone(), c.0))
            .collect();
        line.unknown_models = cost.unknown_models().to_vec();
        line.nonstandard = cost.nonstandard().to_vec();
        Ledger::exclusive(&g.config.ledger_path)?.append(&line)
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
        self.roles[role_index(role)]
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

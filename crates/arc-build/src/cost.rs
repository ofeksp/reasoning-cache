//! [`BuildBudget`]: one cache build's cap on model spend (D43; PLAN M4's cost cap, which
//! §2.2.1 Phase 5 leaves to us).
//!
//! Every B and J call of a build is metered against one shared budget, on top of (never
//! instead of) the M2 budget guard: before a call its maximum cost at the bundled prices
//! (`PriceTable::max_cost`, D14) is reserved, and the call is not sent if
//! `spent + in flight + estimate` would exceed the cap. After the call the reply's actual cost
//! (`PriceTable::cost`, D16) replaces the reservation; a failed or dropped call keeps its
//! estimate charged. Free (fake, replay) clients are metered the same way.
//!
//! The same budget holds the build's pipeline counters (D52 e): every B, J and T call, its
//! request and reply bytes, and every candidate build are counted against
//! [`BuilderConfig::caps`], checked before the cost reservation, so a cap refusal reserves
//! nothing. After a cap error the budget is closed: every later call, build or primitive call
//! of the build is refused.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use arc_host::{CallMeter, Executor, HostConfig, HostError, LlmPrimitives, MeterTicket};
use arc_llm::transport::TransportError;
use arc_llm::wire::{MessagesRequest, MessagesResponse};
use arc_llm::{BudgetError, LlmError, MicroUsd, PriceTable, PricingError, Role, json_len};

use crate::config::{BuilderConfig, ConfigError, PipelineCaps};

/// The per-build spend cap shared by the [`crate::Builder`] and [`crate::Judge`] of one build
/// (D43 a). Role-agnostic: any model call can be metered against it.
#[derive(Debug)]
pub struct BuildBudget {
    cap: MicroUsd,
    caps: PipelineCaps,
    prices: PriceTable,
    state: Mutex<Spend>,
}

/// Settled spend, the estimates of calls in flight, the pipeline counters, the first cap
/// error, after which everything is refused, and the wall-time deadline (start, cap).
#[derive(Debug, Default, Clone, Copy)]
struct Spend {
    spent: MicroUsd,
    /// What the M2 guard settled for the same calls ([`guard_settled`]): never more than
    /// `spent`, which stays the conservative cap accounting (M5/08f2).
    reported: MicroUsd,
    reserved: MicroUsd,
    usage: PipelineUsage,
    closed: Option<CapExceeded>,
    deadline: Option<(Instant, Duration)>,
    /// A model call (B, J, T or primitive) was reserved, so sent (D66 A4).
    reached: bool,
}

/// One pipeline cap of [`PipelineCaps`] (D52 e).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cap {
    /// `max_builder_calls`.
    BuilderCalls,
    /// `max_judge_calls`.
    JudgeCalls,
    /// `max_target_calls`.
    TargetCalls,
    /// `max_candidate_builds`.
    CandidateBuilds,
    /// `max_prompt_bytes`.
    PromptBytes,
    /// `max_response_bytes`.
    ResponseBytes,
    /// `max_wall_time` (limit and use in milliseconds).
    WallTime,
    /// Not a cap: `build_cache` returned or its future was dropped, so the build is over and
    /// a dispatch still running gets no further model call (limit and use: elapsed ms).
    Ended,
}

impl fmt::Display for Cap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Cap::BuilderCalls => "max_builder_calls",
            Cap::JudgeCalls => "max_judge_calls",
            Cap::TargetCalls => "max_target_calls",
            Cap::CandidateBuilds => "max_candidate_builds",
            Cap::PromptBytes => "max_prompt_bytes",
            Cap::ResponseBytes => "max_response_bytes",
            Cap::WallTime => "max_wall_time (ms)",
            Cap::Ended => "build ended (ms)",
        })
    }
}

/// A pipeline cap ended the build (D52 e): nothing over it was sent or built. `used` is what
/// was used when it refused (a call or build cap: the limit itself; the response bytes: the
/// total received, over the limit; the prompt bytes: the total before the refused request).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("pipeline cap {cap}: limit {limit}, used {used}")]
#[non_exhaustive]
pub struct CapExceeded {
    /// Which cap.
    pub cap: Cap,
    /// Its configured limit.
    pub limit: u64,
    /// The amount used.
    pub used: u64,
}

/// What one build used of its pipeline caps (D52 e): B, J and T calls sent, candidate builds
/// started, request and reply bytes, and (from `build_cache`) the wall time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct PipelineUsage {
    /// B calls sent.
    pub builder_calls: u32,
    /// J calls sent.
    pub judge_calls: u32,
    /// T calls sent.
    pub target_calls: u32,
    /// Candidate builds started.
    pub candidate_builds: u32,
    /// Bytes of the requests as sent.
    pub prompt_bytes: u64,
    /// Bytes of the replies' content blocks as received.
    pub response_bytes: u64,
    /// Wall time of the build (zero from [`BuildBudget::usage`]; `build_cache` measures it).
    pub elapsed: Duration,
}

impl fmt::Display for PipelineUsage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} B, {} J and {} T calls, {} builds, {} prompt and {} response bytes, {:.1} s",
            self.builder_calls,
            self.judge_calls,
            self.target_calls,
            self.candidate_builds,
            self.prompt_bytes,
            self.response_bytes,
            self.elapsed.as_secs_f64()
        )
    }
}

/// Milliseconds, saturating.
pub(crate) fn ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// `used` of `cap` refused at `limit`, latched: everything later is refused with the first
/// refusal.
fn refuse(spend: &mut Spend, cap: Cap, limit: u64, used: u64) -> CapExceeded {
    *spend.closed.get_or_insert(CapExceeded { cap, limit, used })
}

/// A model call the build budget refused; nothing was sent (D43 b).
#[derive(Debug, thiserror::Error)]
pub enum CostCapError {
    /// The call's maximum cost does not fit in what is left of the cap.
    #[error(
        "build cost cap: the call may cost up to {estimate}, but {spent} is spent and \
         {in_flight} is in flight of the cap {cap}"
    )]
    OverCap {
        /// Settled spend so far.
        spent: MicroUsd,
        /// Estimates of the calls in flight.
        in_flight: MicroUsd,
        /// This call's maximum cost.
        estimate: MicroUsd,
        /// The cap ([`BuilderConfig::max_build_cost`]).
        cap: MicroUsd,
    },
    /// The call's maximum cost could not be computed (unknown model, serialisation): refused,
    /// fail closed.
    #[error("build cost cap: cannot bound the call's cost: {0}")]
    Estimate(#[source] PricingError),
    /// A pipeline cap refused the call, or one already ended the build (D52 e).
    #[error("{0}")]
    Pipeline(CapExceeded),
}

/// [`BuildBudget::spent_and_reserved`]: both figures from one lock (D57 j).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendSnapshot {
    /// Settled spend.
    pub spent: MicroUsd,
    /// Estimates of the calls in flight.
    pub reserved: MicroUsd,
}

/// Why a [`BuildBudget`] could not be created.
#[derive(Debug, thiserror::Error)]
pub enum BuildBudgetError {
    /// The config is invalid.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The bundled price table did not load.
    #[error("build budget: {0}")]
    Prices(#[from] PricingError),
}

impl BuildBudget {
    /// A budget with cap [`BuilderConfig::max_build_cost`] at the bundled prices (the guard's,
    /// D14); fails if `config` is invalid.
    pub fn new(config: &BuilderConfig) -> Result<Self, BuildBudgetError> {
        config.validate()?;
        Ok(Self {
            cap: config.max_build_cost,
            caps: config.caps,
            prices: PriceTable::bundled()?,
            state: Mutex::default(),
        })
    }

    /// The cap.
    pub fn cap(&self) -> MicroUsd {
        self.cap
    }

    /// Settled spend: actual costs of replies, estimates of failed or dropped calls (D43 g).
    pub fn spent(&self) -> MicroUsd {
        self.lock().spent
    }

    /// What the M2 guard settled for the settled calls (M5/08f2, the 08e2 addition to F1): a
    /// reply's actual cost, a refusal's settled cost, nothing for a call the guard refused or
    /// that was never billed, and the estimate for any other failure or a dropped call, so the
    /// report is never under the guard's charge. [`Self::spent`], which caps further calls,
    /// still charges the estimate for every failed call.
    pub fn reported(&self) -> MicroUsd {
        self.lock().reported
    }

    /// Estimates of the calls in flight (D43 g).
    pub fn reserved(&self) -> MicroUsd {
        self.lock().reserved
    }

    /// Settled spend and the estimates of the calls in flight, read together under one lock,
    /// so a call settling meanwhile is in exactly one of the two (D57 j).
    pub fn spent_and_reserved(&self) -> SpendSnapshot {
        let spend = self.lock();
        SpendSnapshot {
            spent: spend.spent,
            reserved: spend.reserved,
        }
    }

    /// Tests only: as if a model call had been reserved.
    #[cfg(test)]
    pub(crate) fn mark_reached(&self) {
        self.lock().reached = true;
    }

    /// Whether any model call (B, J, T or a primitive's) was reserved, and so sent (D66 A4).
    pub(crate) fn reached_a_call(&self) -> bool {
        self.lock().reached
    }

    /// The pipeline counters so far (D52 e; `elapsed` is zero).
    pub fn usage(&self) -> PipelineUsage {
        self.lock().usage
    }

    /// Ends the build with `refusal` (the wall-time cap or the build's end, D52 e): every later
    /// call, build and primitive call is refused. A refusal already latched is kept.
    pub(crate) fn close(&self, refusal: CapExceeded) {
        self.lock().closed.get_or_insert(refusal);
    }

    /// Sets the wall-time cap: once `wall` has passed since `start`, every later call, build
    /// and primitive call is refused with the wall-time cap error (D52 e), so no new work
    /// starts after the deadline even before the driver's timer fires (C7, D57 o).
    pub(crate) fn set_deadline(&self, start: Instant, wall: Duration) {
        self.lock().deadline = Some((start, wall));
    }

    /// Refuses everything once a cap ended the build, once the wall-time deadline has passed,
    /// or once the replies' bytes are over their cap (the reply that crossed it was accepted:
    /// it is already paid).
    fn open(&self, spend: &mut Spend) -> Result<(), CapExceeded> {
        if let Some(refusal) = spend.closed {
            return Err(refusal);
        }
        if let Some((start, wall)) = spend.deadline {
            let used = start.elapsed();
            if used >= wall {
                return Err(refuse(spend, Cap::WallTime, ms(wall), ms(used)));
            }
        }
        let (used, limit) = (spend.usage.response_bytes, self.caps.max_response_bytes);
        if used > limit {
            return Err(refuse(spend, Cap::ResponseBytes, limit, used));
        }
        Ok(())
    }

    /// Counts one candidate build, or refuses it (D52 e) before anything starts.
    pub(crate) fn start_build(&self) -> Result<(), CapExceeded> {
        let mut spend = self.lock();
        self.open(&mut spend)?;
        let (used, limit) = (spend.usage.candidate_builds, self.caps.max_candidate_builds);
        if used >= limit {
            let refusal = refuse(&mut spend, Cap::CandidateBuilds, limit.into(), used.into());
            return Err(refusal);
        }
        spend.usage.candidate_builds += 1;
        Ok(())
    }

    /// The call counter of `role` and its cap. Only B, J and T are asked through the build;
    /// any other role would count as B.
    fn calls<'a>(&self, usage: &'a mut PipelineUsage, role: Role) -> (Cap, &'a mut u32, u32) {
        let caps = &self.caps;
        match role {
            Role::Judge => (
                Cap::JudgeCalls,
                &mut usage.judge_calls,
                caps.max_judge_calls,
            ),
            Role::Target => (
                Cap::TargetCalls,
                &mut usage.target_calls,
                caps.max_target_calls,
            ),
            Role::Builder | Role::Source | Role::Generator => (
                Cap::BuilderCalls,
                &mut usage.builder_calls,
                caps.max_builder_calls,
            ),
        }
    }

    /// The counters hold no invariant a panic could break halfway.
    fn lock(&self) -> MutexGuard<'_, Spend> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `config` (validated) with this budget: its `max_build_cost` must be the cap, so a
    /// [`crate::Builder`] or [`crate::Judge`] never runs with a cap other than its config's.
    pub(crate) fn check(&self, config: &BuilderConfig) -> Result<(), ConfigError> {
        config.validate()?;
        if config.caps != self.caps {
            return Err(ConfigError::CapsMismatch);
        }
        if config.max_build_cost != self.cap {
            return Err(ConfigError::BudgetCapMismatch {
                config: config.max_build_cost,
                budget: self.cap,
            });
        }
        Ok(())
    }

    /// Counts `role`'s call and reserves `request`'s maximum cost, or refuses it (D43 b,
    /// D52 e): the pipeline caps first (`role`'s calls; the request's bytes as priced, counted
    /// whatever the pricing outcome and `u64::MAX` if it does not serialise; the replies' bytes
    /// so far), then the pricing error, then the cost, so a cap refusal reserves nothing. The
    /// checks, the count and the reservation are one step under the lock, so concurrent calls
    /// cannot jointly overshoot.
    pub(crate) fn reserve(
        &self,
        role: Role,
        request: &MessagesRequest,
    ) -> Result<Reservation<'_>, CostCapError> {
        let (sent, estimate) = self.prices.max_cost_counted(request);
        Ok(Reservation {
            budget: self,
            estimate: self.reserve_estimate(estimate, Some((role, sent.unwrap_or(u64::MAX))))?,
            actual: None,
            report: None,
        })
    }

    /// [`Self::reserve`]'s checks and reservation of `estimate`: the reserved estimate. A
    /// primitive call (`call: None`) is not counted, but is refused once the build is closed.
    fn reserve_estimate(
        &self,
        estimate: Result<MicroUsd, PricingError>,
        call: Option<(Role, u64)>,
    ) -> Result<MicroUsd, CostCapError> {
        let mut spend = self.lock();
        self.open(&mut spend).map_err(CostCapError::Pipeline)?;
        if let Some((role, sent)) = call {
            let prompt = spend.usage.prompt_bytes;
            let (cap, used, limit) = self.calls(&mut spend.usage, role);
            let refusal = if *used >= limit {
                Some((cap, limit.into(), u64::from(*used)))
            } else if prompt.saturating_add(sent) > self.caps.max_prompt_bytes {
                Some((Cap::PromptBytes, self.caps.max_prompt_bytes, prompt))
            } else {
                None
            };
            if let Some((cap, limit, used)) = refusal {
                let refusal = refuse(&mut spend, cap, limit, used);
                return Err(CostCapError::Pipeline(refusal));
            }
        }
        let estimate = estimate.map_err(CostCapError::Estimate)?;
        let total = spend.spent.saturating_add(spend.reserved);
        if total.saturating_add(estimate) > self.cap {
            return Err(CostCapError::OverCap {
                spent: spend.spent,
                in_flight: spend.reserved,
                estimate,
                cap: self.cap,
            });
        }
        spend.reserved = spend.reserved.saturating_add(estimate);
        spend.reached = true;
        if let Some((role, sent)) = call {
            *self.calls(&mut spend.usage, role).1 += 1;
            spend.usage.prompt_bytes = spend.usage.prompt_bytes.saturating_add(sent);
        }
        Ok(estimate)
    }

    /// Adds a reply's content blocks, as received, to the response bytes (D52 e).
    fn received(&self, reply: &MessagesResponse) {
        let len = json_len(&reply.content).unwrap_or(u64::MAX);
        let mut spend = self.lock();
        spend.usage.response_bytes = spend.usage.response_bytes.saturating_add(len);
    }

    /// `reply`'s actual cost at the bundled prices (D16), or `None` without a reply.
    fn actual(&self, reply: Option<&MessagesResponse>) -> Option<MicroUsd> {
        reply.map(|r| self.prices.cost(&r.usage, &r.model).total())
    }

    /// What one settled call charges and reports, as `(charge, report)` (M5/08f2; the one
    /// rule for phase calls and primitive calls, 08f2 r4 C5): the report is what the guard
    /// settled for `outcome` ([`guard_settled`]); the charge is the reply's cost, else the
    /// estimate, raised to the report when the guard settled more (a reply over its
    /// estimate), so the cap's accounting is never below the report nor below what it
    /// charged before.
    fn settlement(
        &self,
        estimate: MicroUsd,
        outcome: &Result<MessagesResponse, LlmError>,
    ) -> (MicroUsd, MicroUsd) {
        let report = guard_settled(outcome, &self.prices, estimate);
        let charge = self.actual(outcome.as_ref().ok()).unwrap_or(estimate);
        (charge.max(report), report)
    }

    /// Ends one reservation: `estimate` leaves the in-flight sum, `actual` (else `estimate`)
    /// is charged (D43 c) and `report` (else `estimate`) is reported.
    fn release(&self, estimate: MicroUsd, actual: Option<MicroUsd>, report: Option<MicroUsd>) {
        let mut spend = self.lock();
        spend.reserved = spend.reserved.saturating_sub(estimate);
        spend.spent = spend.spent.saturating_add(actual.unwrap_or(estimate));
        spend.reported = (spend.reported).saturating_add(report.unwrap_or(estimate));
    }
}

/// What the M2 guard settled for one call that ended with `outcome`, reserved at `estimate`
/// (M5/08f2, the 08e2 addition to F1), as the client's `complete` settles it: a reply at its
/// usage at `prices` (the guard's, D16); a refusal at the cost it carries (the guard's
/// settlement; zero on a free client, which is never charged); a reply the guard settled over
/// its estimate or flagged at that charge (a reply that did not decode included, when its
/// usage was settled that way); nothing for a call the guard refused before
/// reserving it, or a transport error that was certainly not billed (the guard releases its
/// reservation); the estimate for anything else (a possibly billed failure stays charged at
/// its estimate), so the report is never under the charge. A stopped run is reported at the
/// estimate too: `RunStopped` also comes back when the guard's task failed after it settled a
/// billed reply, and the error does not tell that from a stop before sending (08f2 r3).
pub fn guard_settled(
    outcome: &Result<MessagesResponse, LlmError>,
    prices: &PriceTable,
    estimate: MicroUsd,
) -> MicroUsd {
    match outcome {
        Ok(reply) => prices.cost(&reply.usage, &reply.model).total(),
        Err(LlmError::Refused { cost, .. }) => cost.total(),
        Err(LlmError::Budget(
            BudgetError::EstimateExceeded { cost, .. } | BudgetError::Flagged { cost, .. },
        )) => *cost,
        // A 2xx reply that did not decode, settled from its usage above the estimate or
        // flagged at that charge: the guard recorded `cost`.
        Err(LlmError::Budget(BudgetError::Undecodable {
            settle_error: Some(e),
            ..
        })) => match **e {
            BudgetError::EstimateExceeded { cost, .. } | BudgetError::Flagged { cost, .. } => cost,
            _ => estimate,
        },
        Err(
            LlmError::Budget(
                BudgetError::WouldExceed { .. }
                | BudgetError::Unboundable { .. }
                | BudgetError::MaxTokensAboveAllowance { .. },
            )
            | LlmError::Transport(
                TransportError::Api { .. } | TransportError::Network { sent: false, .. },
            ),
        ) => MicroUsd::ZERO,
        Err(_) => estimate,
    }
}

/// One call's reserved estimate. Dropping it moves the estimate from reserved to spent,
/// unless [`Reservation::settle`] gave the actual cost (D43 c).
#[derive(Debug)]
pub(crate) struct Reservation<'a> {
    budget: &'a BuildBudget,
    estimate: MicroUsd,
    actual: Option<MicroUsd>,
    /// What the guard settled ([`guard_settled`]); `None` reports the estimate.
    report: Option<MicroUsd>,
}

impl Reservation<'_> {
    /// Charges the reply's actual cost at the bundled prices (D16), or the full estimate when
    /// the call failed (`None`), and counts the reply's bytes (D52 e). Tests only: the
    /// pipeline settles with [`Self::settle_outcome`].
    #[cfg(test)]
    pub(crate) fn settle(mut self, reply: Option<&MessagesResponse>) {
        self.actual = self.budget.actual(reply);
        self.report = self.actual;
        if let Some(reply) = reply {
            self.budget.received(reply);
        }
    }

    /// [`Self::settle`] on the call's `outcome`: charged and reported as
    /// [`BuildBudget::settlement`] says.
    pub(crate) fn settle_outcome(mut self, outcome: &Result<MessagesResponse, LlmError>) {
        let (charge, report) = self.budget.settlement(self.estimate, outcome);
        (self.actual, self.report) = (Some(charge), Some(report));
        if let Ok(reply) = outcome {
            self.budget.received(reply);
        }
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        (self.budget).release(self.estimate, self.actual, self.report);
    }
}

/// Meters a build's primitive calls (`lm`, `extract`, the model half of `smart-convert`; §2.1)
/// against its [`BuildBudget`] exactly as B, J and T are metered (D46 f): the `arc_host`
/// [`CallMeter`] on the build's `LlmPrimitives`. A refused call is not sent (the guest gets
/// `llm("budget")`) and is recorded, so the run that made it ends the build with the cost-cap
/// error ([`PrimitiveMeter::take_refusal`]).
#[derive(Debug)]
pub(crate) struct PrimitiveMeter {
    budget: Arc<BuildBudget>,
    /// The first refusal since the last [`PrimitiveMeter::take_refusal`].
    refusal: Mutex<Option<CostCapError>>,
}

impl PrimitiveMeter {
    pub(crate) fn new(budget: Arc<BuildBudget>) -> Self {
        Self {
            budget,
            refusal: Mutex::new(None),
        }
    }

    /// Takes the refusal recorded since the last call, if any. The driver's runs are
    /// sequential: taking it before and after each run scopes a refusal to that run (D46 f).
    pub(crate) fn take_refusal(&self) -> Option<CostCapError> {
        self.lock_refusal().take()
    }

    fn lock_refusal(&self) -> MutexGuard<'_, Option<CostCapError>> {
        self.refusal.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl CallMeter for PrimitiveMeter {
    /// After a refusal, every later call is refused too until the refusal is taken (the rest
    /// of that run, D46 f).
    fn reserve(&self, request: &MessagesRequest) -> Option<Box<dyn MeterTicket>> {
        if self.lock_refusal().is_some() {
            return None;
        }
        let estimate = self.budget.prices.max_cost(request);
        match self.budget.reserve_estimate(estimate, None) {
            Ok(estimate) => Some(Box::new(Ticket {
                budget: Arc::clone(&self.budget),
                estimate,
                actual: None,
                report: None,
            })),
            Err(e) => {
                self.lock_refusal().get_or_insert(e);
                None
            }
        }
    }
}

/// One primitive call's reservation: [`Reservation`] for a call that outlives the borrow (it
/// runs in a spawned task). Dropped unsettled, it charges and reports its estimate (D43 c).
struct Ticket {
    budget: Arc<BuildBudget>,
    estimate: MicroUsd,
    actual: Option<MicroUsd>,
    /// What the guard settled ([`guard_settled`]); `None` reports the estimate.
    report: Option<MicroUsd>,
}

impl MeterTicket for Ticket {
    /// As [`Reservation::settle_outcome`] (M5/08f2 r3, A2): charged and reported as
    /// [`BuildBudget::settlement`] says for the client's `outcome`.
    fn settle(mut self: Box<Self>, outcome: &Result<MessagesResponse, LlmError>) {
        let (charge, report) = self.budget.settlement(self.estimate, outcome);
        (self.actual, self.report) = (Some(charge), Some(report));
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        (self.budget).release(self.estimate, self.actual, self.report);
    }
}

/// A serve session's one [`CallMeter`] for the dispatched roots' primitive calls (§2.2.2
/// IS3; D67 d, E6). The session's executor, whose engine compiled the loaded modules, is
/// built here ([`ServeMeter::executor`]) so its primitives are always metered by this meter;
/// [`crate::EntryRecord::dispatch`] refuses an executor this meter did not build. Each
/// dispatch meters the primitives against its serve's cache-path budget through a lease that
/// lives as long as the guest run, not the awaiting future: a dispatch whose future was
/// dropped keeps the lease until its blocking run ends, so the next serve cannot open one
/// (`MeterBusy`) and is never charged for the dropped run's calls. With no lease open every
/// primitive call is refused and nothing is sent (the guest gets `llm("budget")`).
#[derive(Debug, Default)]
pub struct ServeMeter {
    /// The open lease, if any: alive while its dispatch or its guest run holds it.
    current: Mutex<Weak<ServeLease>>,
    /// The executors built by [`ServeMeter::executor`].
    executors: Mutex<Vec<Weak<Executor>>>,
}

/// A dispatch's metering while another serve's is still open (its dispatch or its guest run):
/// one serve at a time.
#[derive(Debug, thiserror::Error)]
#[error("the serve meter is already metering another serve")]
pub struct MeterBusy;

/// One dispatch's metering of the session's primitives against its serve's budget (the
/// cache-path share, D67 d). Held by the dispatch and moved into its blocking guest run; the
/// meter is free again once every holder dropped it (and every ticket of its calls).
#[derive(Debug)]
pub(crate) struct ServeLease {
    primitive: Arc<PrimitiveMeter>,
    /// A sent primitive call failed in the client (settled with no reply, or dropped unsettled).
    failed: AtomicBool,
}

impl ServeLease {
    /// The lease's meter, whose refusal a dispatch takes after its run (D46 f).
    pub(crate) fn primitive(&self) -> Arc<PrimitiveMeter> {
        Arc::clone(&self.primitive)
    }

    /// Whether a primitive call it reserved failed in the client: a guard refusal, a replay
    /// miss, a transport or API error, a timeout, or a model refusal (the client's error
    /// reaches the meter, or the call never settled; E2: a T failure is an error, and a
    /// primitive is T).
    pub(crate) fn client_failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }
}

impl ServeMeter {
    fn current(&self) -> MutexGuard<'_, Weak<ServeLease>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn executors(&self) -> MutexGuard<'_, Vec<Weak<Executor>>> {
        self.executors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The session's executor (`config`'s limits), its primitives `primitives` metered by this
    /// meter (any meter they had is replaced), or no primitives at all.
    ///
    /// # Errors
    /// As [`Executor::with_primitives`].
    pub fn executor(
        self: &Arc<Self>,
        config: &HostConfig,
        primitives: Option<LlmPrimitives>,
    ) -> Result<Arc<Executor>, HostError> {
        let exec = match primitives {
            Some(llm) => {
                let llm = llm.with_meter(Arc::clone(self) as Arc<dyn CallMeter>);
                Executor::with_primitives(config, Arc::new(llm))?
            }
            None => Executor::new(config)?,
        };
        let exec = Arc::new(exec);
        let mut executors = self.executors();
        executors.retain(|e| e.strong_count() > 0);
        executors.push(Arc::downgrade(&exec));
        Ok(exec)
    }

    /// Whether `exec` was built by [`ServeMeter::executor`] on this meter.
    pub(crate) fn meters(&self, exec: &Arc<Executor>) -> bool {
        (self.executors().iter()).any(|e| std::ptr::eq(e.as_ptr(), Arc::as_ptr(exec)))
    }

    /// Meters primitive calls against `budget` until the lease and every clone of it are
    /// dropped; [`MeterBusy`] while another lease is alive.
    pub(crate) fn lease(&self, budget: &Arc<BuildBudget>) -> Result<Arc<ServeLease>, MeterBusy> {
        let mut current = self.current();
        if current.strong_count() > 0 {
            return Err(MeterBusy);
        }
        let lease = Arc::new(ServeLease {
            primitive: Arc::new(PrimitiveMeter::new(Arc::clone(budget))),
            failed: AtomicBool::new(false),
        });
        *current = Arc::downgrade(&lease);
        Ok(lease)
    }
}

impl CallMeter for ServeMeter {
    fn reserve(&self, request: &MessagesRequest) -> Option<Box<dyn MeterTicket>> {
        let lease = self.current().upgrade()?;
        let inner = lease.primitive.reserve(request)?;
        Some(Box::new(ServeTicket {
            inner: Some(inner),
            lease,
        }))
    }
}

/// One primitive call reserved through a [`ServeLease`]: it records a client failure on the
/// lease, and keeps the lease (the meter busy) while the call is in flight.
struct ServeTicket {
    inner: Option<Box<dyn MeterTicket>>,
    lease: Arc<ServeLease>,
}

impl MeterTicket for ServeTicket {
    fn settle(mut self: Box<Self>, outcome: &Result<MessagesResponse, LlmError>) {
        if outcome.is_err() {
            self.lease.failed.store(true, Ordering::SeqCst);
        }
        if let Some(inner) = self.inner.take() {
            inner.settle(outcome);
        }
    }
}

impl Drop for ServeTicket {
    fn drop(&mut self) {
        // Dropped unsettled: a timed-out or aborted call (the inner ticket keeps its estimate).
        if self.inner.is_some() {
            self.lease.failed.store(true, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests;

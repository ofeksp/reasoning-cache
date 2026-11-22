//! [`BuildBudget`]: one cache build's cap on model spend (D43; PLAN M4's cost cap, which
//! §2.2.1 Phase 5 leaves to us).
//!
//! Every B and J call of a build is metered against one shared budget, on top of (never
//! instead of) the M2 budget guard: before a call its maximum cost at the bundled prices
//! (`PriceTable::max_cost`, D14) is reserved, and the call is not sent if
//! `spent + in flight + estimate` would exceed the cap. After the call the reply's actual cost
//! (`PriceTable::cost`, D16) replaces the reservation; a failed or dropped call keeps its
//! estimate charged. Free (fake, replay) clients are metered the same way.

use std::sync::{Mutex, MutexGuard, PoisonError};

use arc_llm::wire::{MessagesRequest, MessagesResponse};
use arc_llm::{MicroUsd, PriceTable, PricingError};

use crate::config::{BuilderConfig, ConfigError};

/// The per-build spend cap shared by the [`crate::Builder`] and [`crate::Judge`] of one build
/// (D43 a). Role-agnostic: any model call can be metered against it.
#[derive(Debug)]
pub struct BuildBudget {
    cap: MicroUsd,
    prices: PriceTable,
    state: Mutex<Spend>,
}

/// Settled spend and the estimates of calls in flight.
#[derive(Debug, Default, Clone, Copy)]
struct Spend {
    spent: MicroUsd,
    reserved: MicroUsd,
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

    /// Estimates of the calls in flight (D43 g).
    pub fn reserved(&self) -> MicroUsd {
        self.lock().reserved
    }

    /// The counters hold no invariant a panic could break halfway.
    fn lock(&self) -> MutexGuard<'_, Spend> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `config` (validated) with this budget: its `max_build_cost` must be the cap, so a
    /// [`crate::Builder`] or [`crate::Judge`] never runs with a cap other than its config's.
    pub(crate) fn check(&self, config: &BuilderConfig) -> Result<(), ConfigError> {
        config.validate()?;
        if config.max_build_cost != self.cap {
            return Err(ConfigError::BudgetCapMismatch {
                config: config.max_build_cost,
                budget: self.cap,
            });
        }
        Ok(())
    }

    /// Reserves `request`'s maximum cost, or refuses it (D43 b). The check and the
    /// reservation are one step under the lock, so concurrent calls cannot jointly overshoot.
    pub(crate) fn reserve(
        &self,
        request: &MessagesRequest,
    ) -> Result<Reservation<'_>, CostCapError> {
        let estimate = self
            .prices
            .max_cost(request)
            .map_err(CostCapError::Estimate)?;
        let mut spend = self.lock();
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
        Ok(Reservation {
            budget: self,
            estimate,
            actual: None,
        })
    }
}

/// One call's reserved estimate. Dropping it moves the estimate from reserved to spent,
/// unless [`Reservation::settle`] gave the actual cost (D43 c).
#[derive(Debug)]
pub(crate) struct Reservation<'a> {
    budget: &'a BuildBudget,
    estimate: MicroUsd,
    actual: Option<MicroUsd>,
}

impl Reservation<'_> {
    /// Charges the reply's actual cost at the bundled prices (D16), or the full estimate when
    /// the call failed (`None`).
    pub(crate) fn settle(mut self, reply: Option<&MessagesResponse>) {
        self.actual = reply.map(|r| self.budget.prices.cost(&r.usage, &r.model).total());
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut spend = self.budget.lock();
        spend.reserved = spend.reserved.saturating_sub(self.estimate);
        let charge = self.actual.unwrap_or(self.estimate);
        spend.spent = spend.spent.saturating_add(charge);
    }
}

#[cfg(test)]
mod tests;

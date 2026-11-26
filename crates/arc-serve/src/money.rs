//! The per-serve cap (E6; D67 d). The paper's `serve` (§2.2.2, Figure 1) has no budget: the
//! cap, S's reserve and the cache path's share are this project's policy, on top of (never
//! instead of) the M2 guard every call still goes through.

use std::sync::Arc;

use arc_build::{BuildBudget, Builder, BuilderConfig, MeterScope, ServeMeter};
use arc_llm::{LlmClient, MicroUsd, PriceTable};

use crate::error::ServeError;
use crate::model::SourceCall;

/// `max_serve_cost`: what one serve may spend in all, S included (E6). Positive, finite and at
/// least one micro-dollar; default $0.50 (manager, 2026-11-25: configurable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaxServeCost(MicroUsd);

impl MaxServeCost {
    /// `cap`, refused when zero.
    ///
    /// # Errors
    /// [`ServeError::InvalidCap`].
    pub fn new(cap: MicroUsd) -> Result<Self, ServeError> {
        if cap == MicroUsd::ZERO {
            return Err(ServeError::InvalidCap {
                reason: "it must be positive",
            });
        }
        Ok(Self(cap))
    }

    /// `usd` dollars, rounded to the micro-dollar (`--max-serve-cost USD`).
    ///
    /// # Errors
    /// [`ServeError::InvalidCap`] unless finite, positive and at least one micro-dollar.
    pub fn from_usd(usd: f64) -> Result<Self, ServeError> {
        let micro = (usd * 1e6).round();
        if !micro.is_finite() || micro > 1e15 {
            return Err(ServeError::InvalidCap {
                reason: "it must be a finite amount of at most $1,000,000,000",
            });
        }
        if micro < 1.0 {
            return Err(ServeError::InvalidCap {
                reason: "it must be at least one micro-dollar",
            });
        }
        // In 1..=1e15: exact as an integer, no truncation or sign loss.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked range above"
        )]
        Self::new(MicroUsd(micro as u64))
    }

    /// The cap.
    pub fn get(self) -> MicroUsd {
        self.0
    }
}

impl Default for MaxServeCost {
    fn default() -> Self {
        Self(MicroUsd(500_000))
    }
}

/// One serve's money (E6): S's worst case for its question, kept aside first, and the rest of
/// the cap as the cache path's budget, which T's extraction, the equivalence call and the
/// dispatched root's primitives share. A refusal there is `cache-cap`; S can still be paid.
/// S's share is not reserved in the guard (accepted residual, spec 08e).
#[derive(Debug)]
pub struct ServeBudget {
    source_worst: MicroUsd,
    /// The cache path's builder over the serve's client, `None` when nothing is left for it.
    builder: Option<Builder>,
}

impl ServeBudget {
    /// The budget of the serve whose S call is `source`, under the cap `cap`, its cache path
    /// asking with `config` (the build's T role config, so IS2's request is Stage 2's) with no
    /// re-ask and the share as its cost cap. Its pipeline caps stay `config`'s, which are
    /// never below the serve's counts (one extraction, one equivalence call).
    ///
    /// # Errors
    /// [`ServeError::Unpriced`] or [`ServeError::CapTooSmall`] before any call; a config error.
    pub fn new(
        cap: MaxServeCost,
        source: &SourceCall,
        client: &Arc<LlmClient>,
        config: &BuilderConfig,
    ) -> Result<Self, ServeError> {
        let prices = PriceTable::bundled().map_err(ServeError::Unpriced)?;
        let worst = prices
            .max_cost(source.request())
            .map_err(ServeError::Unpriced)?;
        if worst > cap.get() {
            return Err(ServeError::CapTooSmall {
                worst,
                cap: cap.get(),
            });
        }
        let share = cap.get().saturating_sub(worst);
        let builder = if share == MicroUsd::ZERO {
            None
        } else {
            let mut cfg = config.clone();
            cfg.max_build_cost = share;
            cfg.max_format_retries = 0;
            let budget = Arc::new(BuildBudget::new(&cfg)?);
            Some(Builder::new(Arc::clone(client), cfg, budget)?)
        };
        Ok(Self {
            source_worst: worst,
            builder,
        })
    }

    /// S's worst case, kept aside.
    pub fn source_worst(&self) -> MicroUsd {
        self.source_worst
    }

    /// The cache path's share of the cap.
    pub fn cache_share(&self) -> MicroUsd {
        self.builder
            .as_ref()
            .map_or(MicroUsd::ZERO, |b| b.budget().cap())
    }

    /// What the cache path has spent so far (settled calls).
    pub fn cache_spent(&self) -> MicroUsd {
        self.builder
            .as_ref()
            .map_or(MicroUsd::ZERO, |b| b.budget().spent())
    }

    /// Meters the session's primitives against the cache path's share while the scope lives;
    /// `None` when there is no share (every cache call is then `cache-cap` before dispatch).
    ///
    /// # Errors
    /// [`ServeError::MeterBusy`] while another serve's scope is open.
    pub fn meter(&self, meter: &Arc<ServeMeter>) -> Result<Option<MeterScope>, ServeError> {
        let scope = self.builder.as_ref().map(|b| meter.scope(b.budget()));
        Ok(scope.transpose()?)
    }

    /// The cache path's builder, `None` when nothing is left for it.
    pub(crate) fn builder(&self) -> Option<&Builder> {
        self.builder.as_ref()
    }
}

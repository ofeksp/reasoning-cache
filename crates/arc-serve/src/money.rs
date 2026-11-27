//! The per-serve cap (E6; D67 d). The paper's `serve` (§2.2.2, Figure 1) has no budget: the
//! cap, S's reserve and the cache path's share are this project's policy, on top of (never
//! instead of) the M2 guard every call still goes through.

use std::sync::Arc;

use arc_build::{BuildBudget, Builder, BuilderConfig};
use arc_llm::budget::MONTHLY_CEILING;
use arc_llm::wire::MessagesRequest;
use arc_llm::{LlmClient, MicroUsd, PriceTable, PricingError};

use crate::error::{Call, ServeError};
use crate::model::{SourceAnswer, SourceCall};

/// The refusal of a cap above [`MONTHLY_CEILING`].
const OVER_CEILING: &str = "it must be at most the guard's monthly ceiling of $200";
/// [`MONTHLY_CEILING`] in dollars.
const CEILING_USD: f64 = 200.0;

/// `max_serve_cost`: what one serve may spend in all, S included (E6). Positive, finite, at
/// least one micro-dollar and at most the guard's monthly ceiling (lead ruling r3: a cap above
/// it could never be spent in a month; D67 d); default $0.50 (manager, 2026-11-25:
/// configurable).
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
        if cap > MONTHLY_CEILING {
            return Err(ServeError::InvalidCap {
                reason: OVER_CEILING,
            });
        }
        Ok(Self(cap))
    }

    /// `usd` dollars, rounded to the micro-dollar (`--max-serve-cost USD`). The bounds are
    /// checked on `usd` itself, before rounding: `0.00000075` is refused even though it would
    /// round to one micro-dollar.
    ///
    /// # Errors
    /// [`ServeError::InvalidCap`] unless finite, at least one micro-dollar and at most the
    /// guard's monthly ceiling.
    pub fn from_usd(usd: f64) -> Result<Self, ServeError> {
        // NaN fails `is_finite`; negative amounts fail the lower bound.
        if !usd.is_finite() || usd < 1e-6 {
            return Err(ServeError::InvalidCap {
                reason: "it must be a finite amount of at least one micro-dollar",
            });
        }
        if usd > CEILING_USD {
            return Err(ServeError::InvalidCap {
                reason: OVER_CEILING,
            });
        }
        let micro = (usd * 1e6).round();
        // In 1..=2e8: exact as an integer, no truncation or sign loss.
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

/// T calls one serve makes: one extraction and one equivalence call (E2, E4; no re-ask).
const SERVE_TARGET_CALLS: u32 = 2;

/// One serve's money (E6): S's worst case for its question, kept aside first, and the rest of
/// the cap as the cache path's budget, which T's extraction, the equivalence call and the
/// dispatched root's primitives share. A refusal there is `cache-cap`; S can still be paid.
/// S's share is not reserved in the guard (accepted residual, spec 08e).
///
/// The budget owns the priced S call, built from the same client it is sent with:
/// [`ServeBudget::send_source`] is the only way to send it, and it consumes the budget, so S
/// is sent at most once, only after the cap admitted its worst case, and through the client it
/// was priced for. S's call is not public, so it cannot be built or sent on its own:
///
/// ```compile_fail,E0603
/// let _ = arc_serve::model::SourceCall::new;
/// ```
#[derive(Debug)]
pub struct ServeBudget {
    /// S's call, priced at `source_worst`.
    source: SourceCall,
    /// The serve's client: S goes through it (the M2 guard).
    client: Arc<LlmClient>,
    source_worst: MicroUsd,
    /// The cache path's builder over the serve's client, `None` when nothing is left for it.
    builder: Option<Builder>,
}

impl ServeBudget {
    /// The budget of the serve of `question`, whose S call is built here from `client`'s S
    /// config and sent through `client` (the M2 guard), under the cap `cap`, its cache path
    /// asking with `config` (the build's T role config, so IS2's request is Stage 2's) with no
    /// re-ask and the share as its cost cap.
    ///
    /// The cache path's pipeline caps are the serve's own, not `config`'s (spec 08e, Split:
    /// a pipeline cap may not refuse below the serve's counts): exactly two T calls (one
    /// extraction, one equivalence call), one B and one J
    /// call and one candidate build (the serve makes none), and no request or response byte
    /// cap (the share bounds what they cost). The question's own size is checked by IS2
    /// (`max_query_bytes`, an input error).
    ///
    /// # Errors
    /// [`ServeError::Unpriced`] or [`ServeError::CapTooSmall`] before any call; a config error,
    /// or [`ServeError::Model`] if S's role config cannot build a request.
    pub fn new(
        cap: MaxServeCost,
        question: &str,
        client: &Arc<LlmClient>,
        config: &BuilderConfig,
    ) -> Result<Self, ServeError> {
        let source = SourceCall::new(client, question)?;
        let unpriced = |e: PricingError| ServeError::Unpriced {
            call: Call::Source,
            problem: unpriced_problem(&e),
        };
        let prices = PriceTable::bundled().map_err(unpriced)?;
        let worst = prices.max_cost(source.request()).map_err(unpriced)?;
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
            cfg.caps.max_target_calls = SERVE_TARGET_CALLS;
            cfg.caps.max_builder_calls = 1;
            cfg.caps.max_judge_calls = 1;
            cfg.caps.max_candidate_builds = 1;
            cfg.caps.max_prompt_bytes = u64::MAX;
            cfg.caps.max_response_bytes = u64::MAX;
            let budget = Arc::new(BuildBudget::new(&cfg)?);
            Some(Builder::new(Arc::clone(client), cfg, budget)?)
        };
        Ok(Self {
            source,
            client: Arc::clone(client),
            source_worst: worst,
            builder,
        })
    }

    /// S's request as it will be sent (for the log and tests).
    pub fn source_request(&self) -> &MessagesRequest {
        self.source.request()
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

    /// What the cache path has spent so far (settled calls), as its cap counts it: a failed
    /// call at its estimate.
    pub fn cache_spent(&self) -> MicroUsd {
        self.builder
            .as_ref()
            .map_or(MicroUsd::ZERO, |b| b.budget().spent())
    }

    /// What the M2 guard settled for the cache path's calls so far (T's extraction, the
    /// equivalence call, the root's primitives; M5/08f2, the 08e2 addition to F1): a refused
    /// call at its settled cost, a call the guard refused or that was never billed at
    /// nothing, any other failure at its estimate. At most [`Self::cache_spent`] unless the
    /// guard settled a reply above its estimate.
    pub fn cache_settled(&self) -> MicroUsd {
        self.builder
            .as_ref()
            .map_or(MicroUsd::ZERO, |b| b.budget().reported())
    }

    /// Sends the priced S call through the serve's client (the M2 guard) and checks the reply
    /// (E5, Validation rules). Consumes the budget: S is sent once.
    ///
    /// # Errors
    /// [`ServeError::Source`] for a reply that cannot be served, [`ServeError::Budget`] for a
    /// guard refusal, [`ServeError::Model`] for any other client error.
    pub async fn send_source(self) -> Result<SourceAnswer, ServeError> {
        self.source.send(&self.client, self.source_worst).await
    }

    /// [`Self::send_source`], and what the M2 guard settled for S's call whatever its
    /// outcome (the serve record's S cost, M5/08f2), with the model that answered.
    pub(crate) async fn send_source_settled(self) -> SourceSettled {
        self.source
            .send_settled(&self.client, self.source_worst)
            .await
    }

    /// The cache path's builder, `None` when nothing is left for it.
    pub(crate) fn builder(&self) -> Option<&Builder> {
        self.builder.as_ref()
    }
}

/// S's call as the serve record sees it (M5/08f2): its result, what the M2 guard settled for
/// it, and the model that answered whenever a reply came back (a reply then refused by S's
/// checks, or a refusal, included).
#[derive(Debug)]
pub(crate) struct SourceSettled {
    pub(crate) result: Result<SourceAnswer, ServeError>,
    pub(crate) cost: MicroUsd,
    pub(crate) model: Option<String>,
}

/// What [`ServeError::Unpriced`] says about `e`: never the model id, which is configuration
/// text and could be a pasted credential.
pub(crate) fn unpriced_problem(e: &PricingError) -> &'static str {
    match e {
        PricingError::UnknownModel(_) => "its model is not in the guard's price table",
        _ => "the guard's price table cannot be loaded",
    }
}

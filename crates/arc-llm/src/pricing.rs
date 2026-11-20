//! Model prices, the actual cost of a call from its `usage`, and a conservative maximum
//! cost of a request before it is sent (spec M2/02; D14–D16).
//!
//! Feeds the paper's Build× / Savings× cost reporting (§3.4, evaluation) and the budget
//! guard (`docs/ARCHITECTURE.md#budget-guard-m2`). Prices come from `config/prices.toml`,
//! never from code. Money is integer micro-dollars ([`MicroUsd`]); each attempt's cost is
//! rounded **up** to the next micro-dollar.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::wire::{MessagesRequest, Usage, UsageIteration};

/// Environment variable that overrides the price table path.
pub const PRICES_PATH_ENV: &str = "ARC_PRICES_PATH";
/// Default price table path, relative to the working directory.
pub const DEFAULT_PRICES_PATH: &str = "config/prices.toml";

/// Rates are stored per million tokens in micro-dollars, so a token count times a rate is in
/// millionths of a micro-dollar.
const SCALE: u128 = 1_000_000;

/// Where to load the price table from: `ARC_PRICES_PATH` if set and non-blank, else
/// [`DEFAULT_PRICES_PATH`]. Pass `|k| std::env::var(k).ok()` in production.
pub fn prices_path(lookup: impl Fn(&str) -> Option<String>) -> PathBuf {
    lookup(PRICES_PATH_ENV)
        .filter(|p| !p.trim().is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_PRICES_PATH), PathBuf::from)
}

/// An amount of US dollars in integer micro-dollars (1 = $0.000001). Displays as dollars.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MicroUsd(pub u64);

impl MicroUsd {
    /// Zero dollars.
    pub const ZERO: Self = Self(0);

    /// Sum that sticks at `u64::MAX` instead of wrapping (an upper bound stays one).
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    /// Round `scaled` millionths of a micro-dollar up to whole micro-dollars.
    fn ceil_from_scaled(scaled: u128) -> Self {
        Self(u64::try_from(scaled.div_ceil(SCALE)).unwrap_or(u64::MAX))
    }
}

impl fmt::Display for MicroUsd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${}.{:06}", self.0 / 1_000_000, self.0 % 1_000_000)
    }
}

/// The actual cost of one call, with a per-model breakdown (D16).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallCost {
    /// Sum over all attempts.
    pub total: MicroUsd,
    /// Cost per model that ran an attempt; several attempts on one model are summed.
    pub by_model: BTreeMap<String, MicroUsd>,
}

impl CallCost {
    fn add(&mut self, model: &str, cost: MicroUsd) {
        self.total = self.total.saturating_add(cost);
        let entry = self.by_model.entry(model.to_owned()).or_default();
        *entry = entry.saturating_add(cost);
    }
}

/// Why a cost could not be computed or a price table could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum PricingError {
    /// The model is not in the price table. Never priced at zero.
    #[error("no price for model `{0}`")]
    UnknownModel(String),
    /// The usage reports a price-affecting mode this table does not model (batch,
    /// priority, fast). Refused rather than priced at standard rates.
    #[error("usage has `{key}` = {value}; only standard-tier pricing is modelled")]
    UnsupportedUsage {
        /// Field name, e.g. `service_tier`.
        key: &'static str,
        /// Field value as JSON.
        value: String,
    },
    /// The price table file could not be read.
    #[error("cannot read price table {}: {source}", path.display())]
    Read {
        /// Path that was read.
        path: PathBuf,
        /// I/O error.
        source: std::io::Error,
    },
    /// The price table is not valid TOML or does not match the schema.
    #[error("cannot parse price table: {0}")]
    Parse(#[from] toml::de::Error),
    /// The price table parsed but breaks a rule (tier order, `inf` tier, prices).
    #[error("invalid price table: {0}")]
    Invalid(String),
    /// The request could not be serialised to measure its size.
    #[error("cannot serialise request: {0}")]
    Serialize(#[from] serde_json::Error),
}

/// Per-MTok rates of one tier, in micro-dollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rates {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write_5m: u64,
    cache_write_1h: u64,
}

/// Prices of one model: tiers below the top, then the open-ended (`"inf"`) top tier.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelPrices {
    /// `(max_prompt_tokens, rates)`, strictly ascending thresholds.
    bounded: Vec<(u64, Rates)>,
    /// The `"inf"` tier.
    top: Rates,
}

impl ModelPrices {
    /// Tier for a call with `prompt` prompt tokens: the first whose threshold is ≥ it (D15).
    fn tier(&self, prompt: u64) -> &Rates {
        self.bounded
            .iter()
            .find(|(max, _)| prompt <= *max)
            .map_or(&self.top, |(_, r)| r)
    }
}

/// Token counts of one attempt, cache writes already split by TTL.
struct Tokens {
    input: u64,
    output: u64,
    cache_read: u64,
    /// `(5m, 1h)` cache writes.
    cache_write: (u64, u64),
}

impl Tokens {
    fn of_usage(u: &Usage) -> Self {
        Self {
            input: u.input_tokens,
            output: u.output_tokens,
            cache_read: u.cache_read_tokens(),
            cache_write: u.cache_write_split(),
        }
    }

    fn of_iteration(it: &UsageIteration) -> Self {
        Self {
            input: it.input_tokens,
            output: it.output_tokens,
            cache_read: it.cache_read_tokens(),
            cache_write: it.cache_write_split(),
        }
    }

    /// Prompt tokens for tier selection: input + cache writes + cache reads (D15).
    fn prompt(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write.0)
            .saturating_add(self.cache_write.1)
    }
}

/// Price table loaded from `config/prices.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceTable {
    models: BTreeMap<String, ModelPrices>,
}

impl PriceTable {
    /// Read and validate a price table file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, PricingError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| PricingError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::from_toml_str(&text)
    }

    /// Parse and validate a price table: every model has tiers, thresholds strictly
    /// ascend, exactly the last tier is `"inf"`, and prices are finite, non-negative and
    /// whole micro-dollars per million tokens.
    pub fn from_toml_str(text: &str) -> Result<Self, PricingError> {
        let raw: RawTable = toml::from_str(text)?;
        let mut models = BTreeMap::new();
        for (name, model) in raw.models {
            let invalid = |why: &str| PricingError::Invalid(format!("model `{name}`: {why}"));
            let mut tiers = model.tiers.into_iter();
            let mut bounded: Vec<(u64, Rates)> = Vec::new();
            let top = loop {
                let Some(tier) = tiers.next() else {
                    return Err(invalid("no tier with max_prompt_tokens = \"inf\""));
                };
                let rates = tier.rates().map_err(|why| invalid(&why))?;
                match tier.max_prompt_tokens {
                    Threshold::Inf(ref s) if s == "inf" => break rates,
                    Threshold::Inf(s) => return Err(invalid(&format!("bad threshold {s:?}"))),
                    Threshold::Tokens(max) => {
                        if bounded.last().is_some_and(|(prev, _)| *prev >= max) {
                            return Err(invalid("max_prompt_tokens must strictly ascend"));
                        }
                        bounded.push((max, rates));
                    }
                }
            };
            if tiers.next().is_some() {
                return Err(invalid("the \"inf\" tier must be last"));
            }
            models.insert(name, ModelPrices { bounded, top });
        }
        Ok(Self { models })
    }

    fn model(&self, model: &str) -> Result<&ModelPrices, PricingError> {
        self.models
            .get(model)
            .ok_or_else(|| PricingError::UnknownModel(model.to_owned()))
    }

    /// Actual cost of a call from its `usage` (D16).
    ///
    /// With non-empty `usage.iterations`, each attempt is priced at the model that ran it
    /// and the top-level counts are ignored; refused attempts are counted like any other
    /// (conservative, even where the API does not bill them). Otherwise the top-level
    /// usage is priced at `served_model` (the response's `model`). Each attempt is billed
    /// entirely at the tier its own prompt size selects (D15); cache writes use
    /// [`Usage::cache_write_split`]. Usage reporting a non-standard service tier or fast
    /// mode is refused with [`PricingError::UnsupportedUsage`].
    pub fn cost(&self, usage: &Usage, served_model: &str) -> Result<CallCost, PricingError> {
        check_standard(&usage.extra)?;
        let mut cost = CallCost::default();
        match usage.iterations.as_deref() {
            Some(iterations) if !iterations.is_empty() => {
                for it in iterations {
                    check_standard(&it.extra)?;
                    cost.add(
                        &it.model,
                        self.attempt(&it.model, &Tokens::of_iteration(it))?,
                    );
                }
            }
            _ => cost.add(
                served_model,
                self.attempt(served_model, &Tokens::of_usage(usage))?,
            ),
        }
        Ok(cost)
    }

    fn attempt(&self, model: &str, t: &Tokens) -> Result<MicroUsd, PricingError> {
        let r = self.model(model)?.tier(t.prompt());
        Ok(MicroUsd::ceil_from_scaled(
            mul(t.input, r.input)
                + mul(t.output, r.output)
                + mul(t.cache_read, r.cache_read)
                + mul(t.cache_write.0, r.cache_write_5m)
                + mul(t.cache_write.1, r.cache_write_1h),
        ))
    }

    /// Upper bound on what `request` can cost, without a network call (D14).
    ///
    /// Prompt tokens are bounded by the UTF-8 byte length of the serialised request (a
    /// token is never shorter than a byte). Every prompt token is priced at the dearest
    /// prompt rate (input, cache read or either cache write) of the model's top tier, plus
    /// `max_tokens` at the output rate. With `fallbacks`, the bound is summed over the
    /// requested model and every fallback model, since each attempt can be billed.
    pub fn max_cost(&self, request: &MessagesRequest) -> Result<MicroUsd, PricingError> {
        let prompt = u64::try_from(serde_json::to_vec(request)?.len()).unwrap_or(u64::MAX);
        let output = u64::from(request.max_tokens.get());
        let fallbacks = request.fallbacks.iter().flatten().map(|f| f.model.as_str());
        std::iter::once(request.model.as_str())
            .chain(fallbacks)
            .try_fold(MicroUsd::ZERO, |sum, model| {
                let r = self.model(model)?.top;
                let prompt_rate = r
                    .input
                    .max(r.cache_read)
                    .max(r.cache_write_5m)
                    .max(r.cache_write_1h);
                let bound = mul(prompt, prompt_rate) + mul(output, r.output);
                Ok(sum.saturating_add(MicroUsd::ceil_from_scaled(bound)))
            })
    }
}

/// Tokens × per-MTok micro-dollar rate. Cannot overflow: both factors are below 2^64.
fn mul(tokens: u64, rate: u64) -> u128 {
    u128::from(tokens) * u128::from(rate)
}

/// Refuse usage whose unmodelled fields change the price: `service_tier` other than
/// `"standard"` (batch, priority) or `speed: "fast"`. Out of scope for this table.
fn check_standard(extra: &Map<String, Value>) -> Result<(), PricingError> {
    let refuse = |key, value: &Value| {
        Err(PricingError::UnsupportedUsage {
            key,
            value: value.to_string(),
        })
    };
    if let Some(tier) = extra.get("service_tier")
        && tier != "standard"
    {
        return refuse("service_tier", tier);
    }
    if let Some(speed) = extra.get("speed")
        && speed == "fast"
    {
        return refuse("speed", speed);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    models: BTreeMap<String, RawModel>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModel {
    tiers: Vec<RawTier>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTier {
    max_prompt_tokens: Threshold,
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write_5m: f64,
    cache_write_1h: f64,
}

/// A tier threshold: a token count, or the string `"inf"` (checked after parsing).
#[derive(Deserialize)]
#[serde(untagged)]
enum Threshold {
    Tokens(u64),
    Inf(String),
}

impl RawTier {
    fn rates(&self) -> Result<Rates, String> {
        Ok(Rates {
            input: per_mtok("input", self.input)?,
            output: per_mtok("output", self.output)?,
            cache_read: per_mtok("cache_read", self.cache_read)?,
            cache_write_5m: per_mtok("cache_write_5m", self.cache_write_5m)?,
            cache_write_1h: per_mtok("cache_write_1h", self.cache_write_1h)?,
        })
    }
}

/// USD → micro-dollars (both per million tokens), rejecting negative, non-finite, absurdly large
/// (≥ $1M/MTok) and sub-micro-dollar values.
fn per_mtok(field: &str, usd: f64) -> Result<u64, String> {
    let micros = usd * 1e6;
    let rounded = micros.round();
    if !usd.is_finite()
        || usd < 0.0
        || usd >= 1e6
        || (micros - rounded).abs() > 1e-6 * micros.max(1.0)
    {
        return Err(format!(
            "{field} = {usd}: expected a finite price ≥ 0 and < 1e6 with at most 6 decimals"
        ));
    }
    // In range [0, 1e12) and integral after the checks above, so the cast is exact.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(rounded as u64)
}

#[cfg(test)]
mod tests;

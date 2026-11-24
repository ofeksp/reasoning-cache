//! Model prices, the actual cost of a call from its `usage`, and a conservative maximum
//! cost of a request before it is sent (spec M2/02; D14–D16, D24).
//!
//! Feeds the paper's Build× / Savings× cost reporting (§3.4, evaluation) and the budget
//! guard (`docs/ARCHITECTURE.md#budget-guard-m2`). Prices come from `config/prices.toml`,
//! never from code. Money is integer micro-dollars ([`MicroUsd`]); rates are exact integer
//! micro-dollars per million tokens, and each attempt's cost is rounded **up** once.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::iter::Sum;
use std::ops::Add;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Map, Value};
use toml::Spanned;

use crate::wire::{MessagesRequest, TokenUsage, Usage};

/// Environment variable naming a price table file that replaces the bundled one.
pub const PRICES_PATH_ENV: &str = "ARC_PRICES_PATH";
/// `config/prices.toml`, compiled in.
const BUNDLED: &str = include_str!("../../../config/prices.toml");
/// One micro-dollar per million tokens, and the 1.0 of a multiplier, in their own units.
const SCALE: u128 = 1_000_000;
/// Price-affecting `usage` fields and their standard values. Anything else is non-standard.
const MODIFIER_FIELDS: [(&str, &str); 3] = [
    ("service_tier", "standard"),
    ("inference_geo", "global"),
    ("speed", "standard"),
];
/// Smallest allowed fallback multiplier for an unknown non-standard value.
const MIN_FALLBACK: u64 = 2_000_000;
/// Default `server_default_bound`: the US-only inference multiplier (1.1).
const DEFAULT_SERVER_BOUND: u64 = 1_100_000;
/// Default `opaque_block_tokens`: the largest default role `max_tokens` (D19). It must be
/// ≥ every role's `max_tokens` (including `ARC_MAX_TOKENS_<ROLE>` overrides), since a
/// block may come from another role's turn (D24).
const DEFAULT_OPAQUE_BLOCK_TOKENS: u64 = 16_000;
/// Default `structured_output_tokens`: the prompt-token allowance for the system prompt the
/// API injects into a request with `output_config.format` (D61 d). Uncalibrated (its size
/// is undocumented); `live-lite` measures the real overshoot room.
const DEFAULT_STRUCTURED_OUTPUT_TOKENS: u64 = 4096;
/// Largest accepted `structured_output_tokens` (D61 d).
pub const MAX_STRUCTURED_OUTPUT_TOKENS: u64 = 1_000_000;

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

    /// Difference that sticks at zero.
    #[must_use]
    pub const fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }

    /// Difference, or `None` if `other` is larger.
    pub fn checked_sub(self, other: Self) -> Option<Self> {
        self.0.checked_sub(other.0).map(Self)
    }

    /// `num / den` micro-dollars, rounded **up**; saturates at `u64::MAX`.
    fn ceil_div(num: u128, den: u128) -> Self {
        Self(u64::try_from(num.div_ceil(den)).unwrap_or(u64::MAX))
    }
}

/// Saturating, like [`MicroUsd::saturating_add`]: a cost or bound never wraps.
impl Add for MicroUsd {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        self.saturating_add(other)
    }
}

impl Sum for MicroUsd {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::ZERO, Add::add)
    }
}

impl fmt::Display for MicroUsd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&format!(
            "${}.{:06}",
            self.0 / 1_000_000,
            self.0 % 1_000_000
        ))
    }
}

/// The actual cost of one call, with a per-model breakdown (D16).
///
/// Never zero for a billed call and never an error: an unknown model is priced at the
/// table's dearest rates and listed in [`CallCost::unknown_models`]; a non-standard
/// service tier, inference geo or speed is priced with its multiplier and listed in
/// [`CallCost::nonstandard`]. The budget guard records the cost, then stops the run if
/// either list is non-empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallCost {
    total: MicroUsd,
    by_model: BTreeMap<String, MicroUsd>,
    unknown_models: Vec<String>,
    nonstandard: Vec<String>,
}

impl CallCost {
    /// Sum over all attempts.
    pub fn total(&self) -> MicroUsd {
        self.total
    }
    /// Cost per model that ran an attempt; several attempts on one model are summed.
    pub fn by_model(&self) -> &BTreeMap<String, MicroUsd> {
        &self.by_model
    }
    /// Models missing from the price table: an attempt's model is priced at its dearest
    /// rates; a served model next to `iterations` is listed only (D48).
    pub fn unknown_models(&self) -> &[String] {
        &self.unknown_models
    }
    /// Non-standard usage fields that were priced with a multiplier, as `field=value`.
    pub fn nonstandard(&self) -> &[String] {
        &self.nonstandard
    }
}

impl fmt::Display for CallCost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.total.fmt(f)
    }
}

/// Why a cost bound could not be computed or a price table could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum PricingError {
    /// A model in the request is not in the price table. Never priced at zero.
    #[error("no price for model `{0}`")]
    UnknownModel(String),
    /// The price table file could not be read.
    #[error("cannot read price table {}", path.display())]
    Read {
        /// Path that was read.
        path: PathBuf,
        /// I/O error.
        source: io::Error,
    },
    /// The price table is not valid TOML or does not match the schema.
    #[error("cannot parse price table {origin}")]
    Parse {
        /// File path, or where the text came from.
        origin: String,
        /// TOML error.
        source: toml::de::Error,
    },
    /// The price table parsed but breaks a rule (tiers, prices, multipliers).
    #[error("invalid price table {origin}: {reason}")]
    Invalid {
        /// File path, or where the text came from.
        origin: String,
        /// What is wrong.
        reason: String,
    },
    /// The request could not be serialised to measure its size.
    #[error("cannot serialise request")]
    Serialize(#[source] serde_json::Error),
}

/// Rates of one tier, in micro-dollars per million tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Rates {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write_5m: u64,
    cache_write_1h: u64,
}

impl Rates {
    /// Component-wise maximum.
    fn max(self, o: Self) -> Self {
        Self {
            input: self.input.max(o.input),
            output: self.output.max(o.output),
            cache_read: self.cache_read.max(o.cache_read),
            cache_write_5m: self.cache_write_5m.max(o.cache_write_5m),
            cache_write_1h: self.cache_write_1h.max(o.cache_write_1h),
        }
    }
    /// Dearest rate any prompt token can be billed at.
    fn prompt(self) -> u64 {
        self.input
            .max(self.cache_read)
            .max(self.cache_write_5m)
            .max(self.cache_write_1h)
    }
}

/// Prices of one model.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelPrices {
    /// `(max_prompt_tokens, rates)`, strictly ascending thresholds.
    bounded: Vec<(u64, Rates)>,
    /// The `"inf"` tier.
    top: Rates,
    /// Component-wise maximum over every tier (D14).
    ceiling: Rates,
}

impl ModelPrices {
    /// Tier for a call with `prompt` prompt tokens: the first whose threshold is ≥ it (D15).
    fn tier(&self, prompt: u64) -> Rates {
        self.bounded
            .iter()
            .find(|(max, _)| prompt <= *max)
            .map_or(self.top, |(_, r)| *r)
    }
}

/// Token counts of one attempt; cache writes as `(5m, 1h)` from the wire accessors.
struct Tokens {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: (u64, u64),
}

impl Tokens {
    fn of(t: &TokenUsage, cache_write: (u64, u64)) -> Self {
        Self {
            input: t.input_tokens,
            output: t.output_tokens,
            cache_read: t.cache_read_tokens(),
            cache_write,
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
    /// Component-wise maximum over every model and tier: prices unknown models.
    dearest: Rates,
    /// Prompt tokens per opaque thinking block in `max_cost`, at least `max_tokens` (D24).
    opaque_block_tokens: u64,
    /// Prompt tokens added to the estimate of a request with a format (D61 d).
    structured_output_tokens: u64,
    /// `"<field>_<value>"` → multiplier in millionths.
    multipliers: BTreeMap<String, u64>,
    /// Multiplier in millionths for a non-standard value not in `multipliers`.
    fallback_multiplier: u64,
    /// Largest multiplier a workspace default can apply unasked, in millionths (D14).
    server_default_bound: u64,
}

impl PriceTable {
    /// The table compiled in from `config/prices.toml`.
    pub fn bundled() -> Result<Self, PricingError> {
        Self::parse(BUNDLED, "config/prices.toml (bundled)")
    }

    /// The file named by `ARC_PRICES_PATH` if set and non-blank, else [`Self::bundled`].
    /// Pass `|k| std::env::var(k).ok()` in production.
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, PricingError> {
        match lookup(PRICES_PATH_ENV).filter(|p| !p.trim().is_empty()) {
            Some(path) => Self::load(path),
            None => Self::bundled(),
        }
    }

    /// Read and validate a price table file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, PricingError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| PricingError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::parse(&text, &path.display().to_string())
    }

    /// Parse and validate a price table given as text.
    pub fn from_toml_str(text: &str) -> Result<Self, PricingError> {
        Self::parse(text, "<string>")
    }

    /// Validation: at least one model; every model has strictly ascending thresholds and
    /// exactly one `"inf"` tier, last; every price and multiplier is a plain decimal
    /// literal with at most six decimals (checked on the TOML text, not an `f64`);
    /// multipliers ≥ 1, keys `<field>_<value>`; `fallback_multiplier` ≥ 2 and ≥ the rest.
    fn parse(text: &str, origin: &str) -> Result<Self, PricingError> {
        let invalid = |reason: String| PricingError::Invalid {
            origin: origin.to_owned(),
            reason,
        };
        let raw: RawTable = toml::from_str(text).map_err(|source| PricingError::Parse {
            origin: origin.to_owned(),
            source,
        })?;
        let micros = |field: &str, v: &Spanned<IgnoredAny>| {
            let token = text.get(v.span()).unwrap_or_default();
            decimal_micros(token).ok_or_else(|| {
                invalid(format!(
                    "{field} = {token}: expected a plain decimal ≥ 0 (< 1e6, ≤ 6 decimals)"
                ))
            })
        };
        let mut models = BTreeMap::new();
        let mut dearest = Rates::default();
        for (name, model) in &raw.models {
            let bad = |why: &str| invalid(format!("model `{name}`: {why}"));
            let mut bounded: Vec<(u64, Rates)> = Vec::new();
            let mut top = None;
            for tier in &model.tiers {
                if top.is_some() {
                    return Err(bad("the \"inf\" tier must be last"));
                }
                let rates = Rates {
                    input: micros("input", &tier.input)?,
                    output: micros("output", &tier.output)?,
                    cache_read: micros("cache_read", &tier.cache_read)?,
                    cache_write_5m: micros("cache_write_5m", &tier.cache_write_5m)?,
                    cache_write_1h: micros("cache_write_1h", &tier.cache_write_1h)?,
                };
                match &tier.max_prompt_tokens {
                    Threshold::Inf(s) if s == "inf" => top = Some(rates),
                    Threshold::Inf(s) => return Err(bad(&format!("bad threshold {s:?}"))),
                    Threshold::Tokens(max) if bounded.last().is_some_and(|(p, _)| p >= max) => {
                        return Err(bad("max_prompt_tokens must strictly ascend"));
                    }
                    Threshold::Tokens(max) => bounded.push((*max, rates)),
                }
            }
            let top = top.ok_or_else(|| bad("no tier with max_prompt_tokens = \"inf\""))?;
            let ceiling = bounded.iter().fold(top, |c, (_, r)| c.max(*r));
            dearest = dearest.max(ceiling);
            models.insert(
                name.clone(),
                ModelPrices {
                    bounded,
                    top,
                    ceiling,
                },
            );
        }
        if models.is_empty() {
            return Err(invalid("no models".into()));
        }
        let mods = raw
            .modifiers
            .iter()
            .map(|(k, v)| Ok((k.clone(), micros(k, v)?)))
            .collect::<Result<_, PricingError>>()?;
        let (multipliers, fallback_multiplier, server_default_bound) =
            modifiers(mods).map_err(invalid)?;
        let structured_output_tokens = raw
            .structured_output_tokens
            .unwrap_or(DEFAULT_STRUCTURED_OUTPUT_TOKENS);
        if !(1..=MAX_STRUCTURED_OUTPUT_TOKENS).contains(&structured_output_tokens) {
            return Err(invalid(format!(
                "structured_output_tokens = {structured_output_tokens}: expected 1 to \
                 {MAX_STRUCTURED_OUTPUT_TOKENS}"
            )));
        }
        Ok(Self {
            models,
            dearest,
            opaque_block_tokens: raw
                .opaque_block_tokens
                .unwrap_or(DEFAULT_OPAQUE_BLOCK_TOKENS),
            structured_output_tokens,
            multipliers,
            fallback_multiplier,
            server_default_bound,
        })
    }

    fn model(&self, model: &str) -> Result<&ModelPrices, PricingError> {
        self.models
            .get(model)
            .ok_or_else(|| PricingError::UnknownModel(model.to_owned()))
    }

    /// Actual cost of a call from its `usage` (D16). Never fails and never prices at zero.
    ///
    /// With non-empty `usage.iterations`, each attempt is priced at the model that ran it
    /// and the top-level counts are ignored; refused attempts are counted like any other
    /// (conservative, even where the API does not bill them). Otherwise the top-level
    /// usage is priced at `served_model` (the response's `model`). Each attempt is billed
    /// entirely at the tier its own prompt size selects (D15); cache writes use
    /// [`Usage::cache_write_split`]. Then the multipliers for its non-standard
    /// `service_tier` / `inference_geo` / `speed` (the iteration's own value, else the
    /// top-level one) apply to the whole attempt. See [`CallCost`] for what is flagged.
    ///
    /// Model IDs match exactly. Opus 5.5 and Haiku 5.5 IDs carry no date suffix; an
    /// unexpected served ID (e.g. a dated snapshot) is priced at the dearest rates and
    /// flagged, which stops the run after that one call. A served model missing from the
    /// table is listed in [`CallCost::unknown_models`] even when `iterations` priced every
    /// attempt at known models (it is not priced a second time; D48).
    pub fn cost(&self, usage: &Usage, served_model: &str) -> CallCost {
        let mut cost = CallCost::default();
        match usage.iterations.as_deref() {
            Some(iterations) if !iterations.is_empty() => {
                for it in iterations {
                    let t = Tokens::of(&it.tokens, it.cache_write_split());
                    self.attempt(&mut cost, &it.model, &t, [&it.extra, &usage.extra]);
                }
                if !self.models.contains_key(served_model) {
                    push_unique(&mut cost.unknown_models, served_model.to_owned());
                }
            }
            _ => {
                let t = Tokens::of(&usage.tokens, usage.cache_write_split());
                self.attempt(&mut cost, served_model, &t, [&usage.extra, &usage.extra]);
            }
        }
        cost
    }

    /// Price one attempt into `cost`. `extras` is `[own, top-level]` usage fields.
    fn attempt(
        &self,
        cost: &mut CallCost,
        model: &str,
        t: &Tokens,
        extras: [&Map<String, Value>; 2],
    ) {
        let rates = self.models.get(model).map_or_else(
            || {
                push_unique(&mut cost.unknown_models, model.to_owned());
                self.dearest
            },
            |m| m.tier(t.prompt()),
        );
        let mut num = [
            (t.input, rates.input),
            (t.output, rates.output),
            (t.cache_read, rates.cache_read),
            (t.cache_write.0, rates.cache_write_5m),
            (t.cache_write.1, rates.cache_write_1h),
        ]
        .into_iter()
        .fold(0u128, |sum, (n, r)| sum.saturating_add(mul(n, r)));
        let mut den = SCALE;
        for (field, standard) in MODIFIER_FIELDS {
            let Some(value) = extras.iter().find_map(|e| e.get(field)) else {
                continue;
            };
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_ascii_lowercase);
            if value == standard {
                continue;
            }
            let key = format!("{field}_{value}");
            let m = self
                .multipliers
                .get(&key)
                .copied()
                .unwrap_or(self.fallback_multiplier);
            push_unique(&mut cost.nonstandard, format!("{field}={value}"));
            // Saturate to the largest bound instead of wrapping (never under-prices).
            num = num.saturating_mul(u128::from(m));
            den *= SCALE;
        }
        let price = if num == u128::MAX {
            MicroUsd(u64::MAX)
        } else {
            MicroUsd::ceil_div(num, den)
        };
        cost.total = cost.total + price;
        let entry = cost.by_model.entry(model.to_owned()).or_default();
        *entry = *entry + price;
    }

    /// Prompt tokens each opaque block counts for in [`Self::max_cost`] (D24).
    pub(crate) fn opaque_block_tokens(&self) -> u64 {
        self.opaque_block_tokens
    }

    /// Prompt tokens [`Self::max_cost`] adds for a request with a format (D61 d).
    pub fn structured_output_tokens(&self) -> u64 {
        self.structured_output_tokens
    }

    /// Upper bound on what `request` can cost, without a network call (D14, D24, D48).
    ///
    /// Fails with [`PricingError::UnknownModel`] before pricing anything if the requested
    /// model or any fallback is missing. Prompt tokens are bounded by the UTF-8 byte length
    /// of the serialised request (a token is never shorter than a byte), plus, per block
    /// whose **wire** `type` is `thinking` / `redacted_thinking` (typed or raw: equal JSON
    /// gives an equal estimate), `max(max_tokens, opaque_block_tokens)` (default
    /// 16000; D24), since such a block is billed for content it does not carry and may come
    /// from another role's turn. Blocks of other types count by bytes only; paid calls refuse
    /// those the bytes cannot bound (`BudgetGuard`, D48). Every
    /// prompt token is priced at the dearest prompt rate of any of the model's tiers, and
    /// `max_tokens` at its dearest output rate, times `server_default_bound` (default 1.1:
    /// a workspace default can apply US-only inference without the request asking).
    /// Summed over the requested model and every fallback model, since each attempt can be
    /// billed. A request with `output_config.format` (structured outputs, D61 d) also
    /// counts `structured_output_tokens` prompt tokens (default 4096, from
    /// `config/prices.toml`) for the system prompt the API injects, so each model in the
    /// chain is charged that allowance once at its dearest prompt rate, on top of the
    /// request's own bytes (which include the schema); without a format nothing is added.
    /// `MessagesRequest` cannot express `service_tier` / `inference_geo` / `speed`.
    /// `service_tier: "priority"` cannot come back for any model in the table: Priority Tier
    /// is not supported on Opus 5.5 or Haiku 5.5 (a Priority Tier request naming them fails
    /// validation). Any other unexpected non-standard value is priced by [`Self::cost`] with
    /// `fallback_multiplier` and flagged, which stops the run after that one call, so the
    /// overshoot is bounded to one call.
    pub fn max_cost(&self, request: &MessagesRequest) -> Result<MicroUsd, PricingError> {
        self.bound(request, || json_len(request))
    }

    /// [`Self::max_cost`] and the bytes it priced ([`json_len`], `None` if `request` does not
    /// serialise), from one serialisation. Unlike [`Self::max_cost`], it counts before any
    /// model lookup, so the count is there whatever the pricing outcome (a build caps a
    /// request's bytes before it reports a pricing error, D52 e).
    pub fn max_cost_counted(
        &self,
        request: &MessagesRequest,
    ) -> (Option<u64>, Result<MicroUsd, PricingError>) {
        let bytes = json_len(request);
        let count = bytes.as_ref().ok().copied();
        (count, self.bound(request, || bytes))
    }

    /// [`Self::max_cost`] of `request`: every model is looked up first, and only then are the
    /// request's serialised bytes taken from `bytes`.
    fn bound(
        &self,
        request: &MessagesRequest,
        bytes: impl FnOnce() -> Result<u64, serde_json::Error>,
    ) -> Result<MicroUsd, PricingError> {
        let fallbacks = request.fallbacks.iter().flatten().map(|f| f.model.as_str());
        let models = std::iter::once(request.model.as_str())
            .chain(fallbacks)
            .map(|m| self.model(m))
            .collect::<Result<Vec<_>, _>>()?;
        let bytes = bytes().map_err(PricingError::Serialize)?;
        let output = u64::from(request.max_tokens.get());
        let opaque = request
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .filter(|b| OPAQUE_TYPES.contains(&b.wire_type().unwrap_or_default()))
            .count();
        let per_opaque = self.opaque_block_tokens.max(output);
        let structured = if request.format().is_some() {
            self.structured_output_tokens
        } else {
            0
        };
        let prompt = u64::try_from(opaque)
            .unwrap_or(u64::MAX)
            .saturating_mul(per_opaque)
            .saturating_add(bytes)
            .saturating_add(structured);
        Ok(models
            .into_iter()
            .map(|m| {
                let c = m.ceiling;
                let bound = mul(prompt, c.prompt()).saturating_add(mul(output, c.output));
                let bound = bound.saturating_mul(u128::from(self.server_default_bound));
                MicroUsd::ceil_div(bound, SCALE * SCALE)
            })
            .sum())
    }
}

/// Wire types billed for content their bytes do not carry (D24).
const OPAQUE_TYPES: [&str; 2] = ["thinking", "redacted_thinking"];
/// Split validated `[modifiers]` (values in millionths) into `(field multipliers,
/// fallback_multiplier, server_default_bound)`, applying defaults and the ordering rules.
fn modifiers(mods: BTreeMap<String, u64>) -> Result<(BTreeMap<String, u64>, u64, u64), String> {
    let mut multipliers = BTreeMap::new();
    let (mut fallback, mut server_default_bound) = (None, DEFAULT_SERVER_BOUND);
    for (key, m) in mods {
        if m < 1_000_000 {
            return Err(format!("{key}: a multiplier must be ≥ 1"));
        }
        let known = MODIFIER_FIELDS.iter().any(|(f, _)| {
            key.strip_prefix(f)
                .and_then(|r| r.strip_prefix('_'))
                .is_some_and(|v| !v.is_empty())
        });
        match key.as_str() {
            "fallback_multiplier" => fallback = Some(m),
            "server_default_bound" => server_default_bound = m,
            _ if known => drop(multipliers.insert(key, m)),
            _ => return Err(format!("unknown modifier `{key}`")),
        }
    }
    let floor = multipliers
        .values()
        .copied()
        .max()
        .unwrap_or(0)
        .max(MIN_FALLBACK);
    let fallback = fallback.unwrap_or(floor);
    if fallback < floor {
        return Err("fallback_multiplier must be ≥ 2 and ≥ every other multiplier".into());
    }
    if multipliers
        .get("inference_geo_us")
        .is_some_and(|&geo| server_default_bound < geo)
    {
        return Err("server_default_bound must be ≥ inference_geo_us".into());
    }
    Ok((multipliers, fallback, server_default_bound))
}

/// Tokens × rate. Exact: each factor is below 2^64, so the product fits in a `u128`.
fn mul(tokens: u64, rate: u64) -> u128 {
    u128::from(tokens) * u128::from(rate)
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// The length of `value` serialised as JSON, `serde_json::to_vec(value)?.len()`, counted
/// without keeping the bytes (saturating at `u64::MAX`).
pub fn json_len(value: &(impl serde::Serialize + ?Sized)) -> Result<u64, serde_json::Error> {
    let mut bytes = ByteCount(0);
    serde_json::to_writer(&mut bytes, value)?;
    Ok(bytes.0)
}

/// Counts serialised bytes without keeping them.
struct ByteCount(u64);

impl io::Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .saturating_add(u64::try_from(buf.len()).unwrap_or(u64::MAX));
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Exact value of a TOML number literal in millionths: `[0-9_]+(.[0-9_]+)?`, at most six
/// integer digits and six significant decimals. Anything else (sign, exponent, `inf`,
/// `nan`, a string, more decimals) is `None`.
fn decimal_micros(token: &str) -> Option<u64> {
    let digits = token.replace('_', "");
    let (int, frac) = digits.split_once('.').unwrap_or((&digits, ""));
    let frac = frac.trim_end_matches('0');
    let all_digits = int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit());
    if int.is_empty() || int.len() > 6 || frac.len() > 6 || !all_digits {
        return None;
    }
    Some(int.parse::<u64>().ok()? * 1_000_000 + format!("{frac:0<6}").parse::<u64>().ok()?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    #[serde(default)]
    opaque_block_tokens: Option<u64>,
    #[serde(default)]
    structured_output_tokens: Option<u64>,
    #[serde(default)]
    modifiers: BTreeMap<String, Spanned<IgnoredAny>>,
    models: BTreeMap<String, RawModel>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModel {
    tiers: Vec<RawTier>,
}

/// Prices are kept as source spans so they can be read exactly from the TOML text.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTier {
    max_prompt_tokens: Threshold,
    input: Spanned<IgnoredAny>,
    output: Spanned<IgnoredAny>,
    cache_read: Spanned<IgnoredAny>,
    cache_write_5m: Spanned<IgnoredAny>,
    cache_write_1h: Spanned<IgnoredAny>,
}

/// A tier threshold: a token count, or the string `"inf"` (checked after parsing).
#[derive(Deserialize)]
#[serde(untagged)]
enum Threshold {
    Tokens(u64),
    Inf(String),
}

#[cfg(test)]
mod tests;

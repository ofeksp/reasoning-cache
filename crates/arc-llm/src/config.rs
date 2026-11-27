//! Per-role request configuration (model, effort, `max_tokens`, thinking display, cache TTL,
//! fallbacks) and the env overrides for it.

use std::num::NonZeroU32;

use crate::Role;
use crate::schema::JsonSchema;
use crate::wire::{
    CacheTtl, Effort, FallbackEntry, Message, MessagesRequest, OutputConfig, OutputFormat,
    SystemBlock, Thinking, ThinkingDisplay,
};

/// Invalid role configuration. Bad values are errors, never silent defaults.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// An `ARC_EFFORT_<ROLE>` value is not one of `low|medium|high|xhigh|max`.
    #[error("{var}={value:?}: expected one of low, medium, high, xhigh, max")]
    InvalidEffort {
        /// Variable name.
        var: String,
        /// Offending value.
        value: String,
    },
    /// An `ARC_MAX_TOKENS_<ROLE>` value is not a positive `u32`.
    #[error("{var}={value:?}: expected a positive integer that fits in u32")]
    InvalidMaxTokens {
        /// Variable name.
        var: String,
        /// Offending value.
        value: String,
    },
    /// Server-side fallbacks were configured for a model that has none (Haiku, D17).
    #[error("model {model} does not support server-side fallbacks")]
    FallbacksUnsupported {
        /// The primary model.
        model: String,
    },
    /// A structured request names a model, or a D17 fallback model, that is not known to
    /// support structured outputs (D61 c). Refused before any reservation or send.
    #[error("model {model} is not known to support structured outputs (D61 c)")]
    StructuredOutputUnsupported {
        /// The model (primary or fallback) that is not in [`STRUCTURED_OUTPUT_MODELS`].
        model: String,
    },
}

/// Models known to support structured outputs (`output_config.format`, D61 c). Source:
/// platform.claude.com `build-with-claude/structured-outputs`, read 2026-11-24 (Opus 5.5 and
/// Haiku 5.5 listed). Adding a model is one line here, with its docs citation.
pub const STRUCTURED_OUTPUT_MODELS: [&str; 2] = ["claude-opus-5-5", "claude-haiku-5-5"];

/// Refuse a request that carries a format (D61 a) when its model or any fallback model is
/// not in [`STRUCTURED_OUTPUT_MODELS`] (D61 c). A request without a format passes.
/// [`RoleConfig::structured_request`] and [`crate::LlmClient::complete`] (before reserving
/// or sending) both call it.
pub fn check_structured_models(request: &MessagesRequest) -> Result<(), ConfigError> {
    if request.format().is_none() {
        return Ok(());
    }
    let fallbacks = request.fallbacks.iter().flatten().map(|f| f.model.as_str());
    structured_models(std::iter::once(request.model.as_str()).chain(fallbacks))
}

/// The first of `models` outside [`STRUCTURED_OUTPUT_MODELS`], as an error.
fn structured_models<'a>(mut models: impl Iterator<Item = &'a str>) -> Result<(), ConfigError> {
    match models.find(|m| !STRUCTURED_OUTPUT_MODELS.contains(m)) {
        Some(model) => Err(ConfigError::StructuredOutputUnsupported {
            model: model.to_owned(),
        }),
        None => Ok(()),
    }
}

/// How one role calls the API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleConfig {
    /// Model ID (D4).
    pub model: String,
    /// Adaptive-thinking effort; stands in for the paper's thinking budget and T's
    /// temperature 0 (§3.4, D9).
    pub effort: Effort,
    /// Output token cap (D19).
    pub max_tokens: NonZeroU32,
    /// Whether thinking text is returned summarized or omitted (§3.4, D9).
    pub thinking_display: ThinkingDisplay,
    /// Top-level automatic caching TTL; `None` sends no top-level `cache_control`.
    /// Default: 5 minutes for B, `None` for the rest. `arc-build` drops B's top-level setting
    /// and uses this TTL for the one breakpoint on B's Phase 5 system prompt (D70 c).
    pub cache_ttl: Option<CacheTtl>,
    /// Server-side refusal fallback models, empty by default (D17).
    pub fallbacks: Vec<String>,
}

impl RoleConfig {
    /// Defaults per D4/D9/D19: S/B/G/J Opus 5.5 at `high` effort with 16000 tokens;
    /// T Haiku 5.5 at `low` effort with 2048 tokens. Thinking display `omitted`.
    pub fn default_for(role: Role) -> Self {
        let (effort, max_tokens) = match role {
            Role::Target => (Effort::Low, 2048),
            Role::Source | Role::Builder | Role::Generator | Role::Judge => (Effort::High, 16000),
        };
        Self {
            model: role.default_model().to_owned(),
            effort,
            // Panic-free const construction: MIN (1) + (n - 1).
            max_tokens: NonZeroU32::MIN.saturating_add(max_tokens - 1),
            thinking_display: ThinkingDisplay::Omitted,
            // B caches (spec 04); `arc-build` places B's breakpoint itself (D70 c).
            cache_ttl: (role == Role::Builder).then_some(CacheTtl::FiveMinutes),
            fallbacks: Vec::new(),
        }
    }

    /// Defaults plus env overrides `ARC_MODEL_<ROLE>`, `ARC_EFFORT_<ROLE>` and
    /// `ARC_MAX_TOKENS_<ROLE>` read through `lookup` (pass `|k| std::env::var(k).ok()` in
    /// production). Blank values count as unset.
    pub fn resolve(
        role: Role,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let mut cfg = Self::default_for(role);
        cfg.model = role.resolve_model(&lookup);
        let get = |var: &str| lookup(var).filter(|v| !v.trim().is_empty());

        let var = role.env_name("EFFORT");
        if let Some(value) = get(&var) {
            cfg.effort =
                Effort::parse(value.trim()).ok_or(ConfigError::InvalidEffort { var, value })?;
        }
        let var = role.env_name("MAX_TOKENS");
        if let Some(value) = get(&var) {
            cfg.max_tokens = value
                .trim()
                .parse::<NonZeroU32>()
                .map_err(|_| ConfigError::InvalidMaxTokens { var, value })?;
        }
        Ok(cfg)
    }

    /// Build a request with adaptive thinking and this role's effort (§3.4, D9).
    /// An empty `system` is omitted. Fails if fallbacks are set on a `claude-haiku-*`
    /// model, which has no server-side fallback (D17).
    pub fn request(
        &self,
        system: Vec<SystemBlock>,
        messages: Vec<Message>,
    ) -> Result<MessagesRequest, ConfigError> {
        if !self.fallbacks.is_empty() && self.model.starts_with("claude-haiku-") {
            return Err(ConfigError::FallbacksUnsupported {
                model: self.model.clone(),
            });
        }
        Ok(MessagesRequest {
            model: self.model.clone(),
            max_tokens: self.max_tokens,
            messages,
            system: (!system.is_empty()).then_some(system),
            thinking: Some(Thinking::Adaptive {
                display: self.thinking_display,
            }),
            output_config: Some(OutputConfig::effort(self.effort)),
            cache_control: self.cache_ttl.map(Into::into),
            fallbacks: (!self.fallbacks.is_empty()).then(|| {
                self.fallbacks
                    .iter()
                    .map(|m| FallbackEntry { model: m.clone() })
                    .collect()
            }),
        })
    }

    /// [`Self::request`] whose reply must match `schema` (structured outputs, D61): the
    /// request-building path of every structured call. `schema` is a [`JsonSchema`], so it
    /// already passed the offline subset check (D61 b) when the caller built it, which a
    /// caller can do for every schema before its first paid call. It refuses a model or
    /// fallback outside [`STRUCTURED_OUTPUT_MODELS`] (D61 c,
    /// [`ConfigError::StructuredOutputUnsupported`]) and whatever [`Self::request`] refuses;
    /// then it sets `output_config.format` to the schema, its property order kept (D61 a).
    /// Nothing is reserved or sent here, so every refusal precedes the build budget (D43)
    /// and the ledger (D18).
    pub fn structured_request(
        &self,
        system: Vec<SystemBlock>,
        messages: Vec<Message>,
        schema: &JsonSchema,
    ) -> Result<MessagesRequest, ConfigError> {
        let fallbacks = self.fallbacks.iter().map(String::as_str);
        structured_models(std::iter::once(self.model.as_str()).chain(fallbacks))?;
        let schema = schema.clone();
        let mut request = self.request(system, messages)?;
        request.output_config = Some(OutputConfig {
            effort: self.effort,
            format: Some(OutputFormat::JsonSchema { schema }),
        });
        Ok(request)
    }
}

/// One [`RoleConfig`] per [`Role`]: what [`crate::LlmClient`] callers build requests from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleConfigs([RoleConfig; 5]);

impl RoleConfigs {
    /// [`RoleConfig::default_for`] every role.
    pub fn defaults() -> Self {
        Self(Role::ALL.map(RoleConfig::default_for))
    }

    /// [`RoleConfig::resolve`] every role through `lookup`.
    pub fn resolve(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mut roles = Self::defaults();
        for role in Role::ALL {
            roles.0[role.index()] = RoleConfig::resolve(role, &lookup)?;
        }
        Ok(roles)
    }

    /// The configuration of `role`.
    pub fn get(&self, role: Role) -> &RoleConfig {
        &self.0[role.index()]
    }

    /// Mutable configuration of `role`.
    pub fn get_mut(&mut self, role: Role) -> &mut RoleConfig {
        &mut self.0[role.index()]
    }
}

impl Default for RoleConfigs {
    fn default() -> Self {
        Self::defaults()
    }
}

#[cfg(test)]
mod tests;

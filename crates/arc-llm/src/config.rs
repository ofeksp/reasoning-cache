//! Per-role request configuration (model, effort, `max_tokens`, thinking display, cache TTL,
//! fallbacks) and the env overrides for it.

use std::num::NonZeroU32;

use crate::Role;
use crate::wire::{
    CacheTtl, Effort, FallbackEntry, Message, MessagesRequest, OutputConfig, SystemBlock, Thinking,
    ThinkingDisplay,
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
    /// Default: 5 minutes for B, `None` for the rest.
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
            // B re-reads S's long transcript across calls, so it caches (spec 04).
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
            output_config: Some(OutputConfig {
                effort: self.effort,
            }),
            cache_control: self.cache_ttl.map(Into::into),
            fallbacks: (!self.fallbacks.is_empty()).then(|| {
                self.fallbacks
                    .iter()
                    .map(|m| FallbackEntry { model: m.clone() })
                    .collect()
            }),
        })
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

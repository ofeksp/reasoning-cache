//! Per-role request configuration (model, effort, `max_tokens`, thinking display, cache TTL,
//! fallbacks) and the env overrides for it.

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
    pub max_tokens: u32,
    /// Whether thinking text is returned summarized or omitted (§3.4, D9).
    pub thinking_display: ThinkingDisplay,
    /// Top-level automatic caching TTL; `None` sends no top-level `cache_control`.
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
            max_tokens,
            thinking_display: ThinkingDisplay::Omitted,
            cache_ttl: None,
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
        let suffix = role.env_var().trim_start_matches("ARC_MODEL_");
        let get = |var: &str| lookup(var).filter(|v| !v.trim().is_empty());

        let var = format!("ARC_EFFORT_{suffix}");
        if let Some(value) = get(&var) {
            cfg.effort =
                Effort::parse(value.trim()).ok_or(ConfigError::InvalidEffort { var, value })?;
        }
        let var = format!("ARC_MAX_TOKENS_{suffix}");
        if let Some(value) = get(&var) {
            cfg.max_tokens = value
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or(ConfigError::InvalidMaxTokens { var, value })?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Message;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn defaults_follow_d4_d9() {
        for role in Role::ALL {
            let c = RoleConfig::resolve(role, env(&[])).unwrap();
            assert_eq!(c, RoleConfig::default_for(role));
            assert_eq!(c.thinking_display, ThinkingDisplay::Omitted);
            assert_eq!(c.cache_ttl, None);
            assert_eq!(c.fallbacks, Vec::<String>::new());
            if role == Role::Target {
                assert_eq!(c.model, "claude-haiku-5-5");
                assert_eq!(c.effort, Effort::Low);
                assert_eq!(c.max_tokens, 2048);
            } else {
                assert_eq!(c.model, "claude-opus-5-5");
                assert_eq!(c.effort, Effort::High);
                assert_eq!(c.max_tokens, 16000);
            }
        }
    }

    #[test]
    fn env_overrides_and_invalid_values() {
        let c = RoleConfig::resolve(
            Role::Target,
            env(&[
                ("ARC_MODEL_TARGET", "claude-opus-5-5"),
                ("ARC_EFFORT_TARGET", "xhigh"),
                ("ARC_MAX_TOKENS_TARGET", "4096"),
                ("ARC_EFFORT_SOURCE", "max"),
            ]),
        )
        .unwrap();
        assert_eq!(c.model, "claude-opus-5-5");
        assert_eq!(c.effort, Effort::XHigh);
        assert_eq!(c.max_tokens, 4096);

        for (s, e) in [
            ("low", Effort::Low),
            ("medium", Effort::Medium),
            ("high", Effort::High),
            ("xhigh", Effort::XHigh),
            ("max", Effort::Max),
        ] {
            let c = RoleConfig::resolve(Role::Judge, env(&[("ARC_EFFORT_JUDGE", s)])).unwrap();
            assert_eq!(c.effort, e);
        }

        // Blank values are treated as unset, like ARC_MODEL_*.
        let c = RoleConfig::resolve(Role::Judge, env(&[("ARC_EFFORT_JUDGE", " ")])).unwrap();
        assert_eq!(c.effort, Effort::High);

        for bad in ["HIGH", "extreme", "1"] {
            let err =
                RoleConfig::resolve(Role::Source, env(&[("ARC_EFFORT_SOURCE", bad)])).unwrap_err();
            assert!(matches!(err, ConfigError::InvalidEffort { .. }), "{bad}");
            assert!(err.to_string().contains("ARC_EFFORT_SOURCE"));
        }
        for bad in ["0", "-1", "lots", "99999999999"] {
            let err = RoleConfig::resolve(Role::Builder, env(&[("ARC_MAX_TOKENS_BUILDER", bad)]))
                .unwrap_err();
            assert!(matches!(err, ConfigError::InvalidMaxTokens { .. }), "{bad}");
        }
    }

    #[test]
    fn haiku_rejects_fallbacks() {
        let mut t = RoleConfig::default_for(Role::Target);
        assert!(t.request(vec![], vec![Message::user("x")]).is_ok());
        t.fallbacks = vec!["claude-opus-5-5".into()];
        let err = t.request(vec![], vec![Message::user("x")]).unwrap_err();
        assert!(matches!(err, ConfigError::FallbacksUnsupported { .. }));

        let mut s = RoleConfig::default_for(Role::Source);
        s.fallbacks = vec!["claude-sonnet-5".into()];
        assert!(s.request(vec![], vec![]).is_ok());
    }
}

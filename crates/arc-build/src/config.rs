//! [`BuilderConfig`]: B's planning granularity, format retries and the size caps (D8, D37).

use serde::{Deserialize, Serialize};

/// How finely Phase 4 splits the computation into functions (§2.2.1 Phase 4). The paper names
/// the three levels but no default; ours is [`Granularity::Medium`], configurable (D8, D37).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Granularity {
    /// About one function per leaf operation.
    Fine,
    /// Related operations grouped into one function each (default).
    #[default]
    Medium,
    /// As few functions as keep the plan clear.
    Coarse,
}

/// Most format retries a config may ask for: each one is a paid B call.
pub const MAX_FORMAT_RETRIES_CEILING: u32 = 5;

/// Settings of B's analysis phases (D37). Build from [`BuilderConfig::default`] and set
/// fields; [`crate::Builder::new`] rejects an invalid config ([`BuilderConfig::validate`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BuilderConfig {
    /// Phase 4 granularity. Default [`Granularity::Medium`] (D8).
    pub granularity: Granularity,
    /// Re-asks after an invalid reply, per phase; a phase makes at most `1 + this` B calls.
    /// Default 2, at most [`MAX_FORMAT_RETRIES_CEILING`].
    pub max_format_retries: u32,
    /// Largest query in bytes. Default 32 KiB.
    pub max_query_bytes: usize,
    /// Largest transcript (S's visible solution, D20) in bytes. Default 128 KiB.
    pub max_transcript_bytes: usize,
    /// Largest text of one B reply in bytes; also bounds each artifact handed to a later
    /// phase. Default 128 KiB (B's default 16000 output tokens are well below it).
    pub max_reply_bytes: usize,
    /// Most operations in a Phase 2 decomposition, counting nested ones. Default 64.
    pub max_operations: usize,
    /// Deepest nesting of a decomposition (top-level operations are depth 1). Default 6.
    pub max_depth: usize,
    /// Most functions in a Phase 4 plan. Default 32.
    pub max_functions: usize,
    /// Longest description, input or output description, format example or valid-range note
    /// in an artifact, in bytes (ids have their own fixed limit, [`crate::validate::MAX_ID_BYTES`]).
    /// Default 1 KiB.
    pub max_text_bytes: usize,
}

impl Default for BuilderConfig {
    fn default() -> Self {
        Self {
            granularity: Granularity::Medium,
            max_format_retries: 2,
            max_query_bytes: 32 * 1024,
            max_transcript_bytes: 128 * 1024,
            max_reply_bytes: 128 * 1024,
            max_operations: 64,
            max_depth: 6,
            max_functions: 32,
            max_text_bytes: 1024,
        }
    }
}

/// An invalid [`BuilderConfig`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// A cap is zero.
    #[error("builder config: {field} must be at least 1")]
    Zero {
        /// The field.
        field: &'static str,
    },
    /// `max_format_retries` is above [`MAX_FORMAT_RETRIES_CEILING`].
    #[error("builder config: max_format_retries {value} is above {MAX_FORMAT_RETRIES_CEILING}")]
    TooManyRetries {
        /// The configured value.
        value: u32,
    },
}

impl BuilderConfig {
    /// Every cap must be at least 1 and `max_format_retries` at most
    /// [`MAX_FORMAT_RETRIES_CEILING`].
    pub fn validate(&self) -> Result<(), ConfigError> {
        let caps = [
            ("max_query_bytes", self.max_query_bytes),
            ("max_transcript_bytes", self.max_transcript_bytes),
            ("max_reply_bytes", self.max_reply_bytes),
            ("max_operations", self.max_operations),
            ("max_depth", self.max_depth),
            ("max_functions", self.max_functions),
            ("max_text_bytes", self.max_text_bytes),
        ];
        if let Some((field, _)) = caps.into_iter().find(|(_, v)| *v == 0) {
            return Err(ConfigError::Zero { field });
        }
        if self.max_format_retries > MAX_FORMAT_RETRIES_CEILING {
            return Err(ConfigError::TooManyRetries {
                value: self.max_format_retries,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default, clippy::type_complexity)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_documented_values_and_valid() {
        let c = BuilderConfig::default();
        assert_eq!(c.granularity, Granularity::Medium);
        assert_eq!(c.max_format_retries, 2);
        assert_eq!(c.validate(), Ok(()));
    }

    #[test]
    fn invalid_config_rejected() {
        let fields: [(&str, fn(&mut BuilderConfig)); 7] = [
            ("max_query_bytes", |c| c.max_query_bytes = 0),
            ("max_transcript_bytes", |c| c.max_transcript_bytes = 0),
            ("max_reply_bytes", |c| c.max_reply_bytes = 0),
            ("max_operations", |c| c.max_operations = 0),
            ("max_depth", |c| c.max_depth = 0),
            ("max_functions", |c| c.max_functions = 0),
            ("max_text_bytes", |c| c.max_text_bytes = 0),
        ];
        for (field, zero) in fields {
            let mut c = BuilderConfig::default();
            zero(&mut c);
            assert_eq!(c.validate(), Err(ConfigError::Zero { field }));
        }
        let mut c = BuilderConfig::default();
        c.max_format_retries = MAX_FORMAT_RETRIES_CEILING;
        assert_eq!(c.validate(), Ok(()));
        c.max_format_retries = MAX_FORMAT_RETRIES_CEILING + 1;
        assert_eq!(
            c.validate(),
            Err(ConfigError::TooManyRetries {
                value: MAX_FORMAT_RETRIES_CEILING + 1
            })
        );
    }
}

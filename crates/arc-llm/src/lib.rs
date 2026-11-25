//! LLM roles from the CPU-ARC paper and their default model assignments.
//!
//! Every model call goes through [`LlmClient`], the only paid path (budget-guarded).
//! Wire types for the Anthropic Messages API live in [`wire`], per-role request
//! configuration in [`config`], and the sealed [`Transport`] trait in [`transport`].

pub mod budget;
pub mod call_log;
pub mod client;
pub mod config;
pub mod escape;
pub mod fake;
mod http;
pub mod pricing;
pub mod replay;
mod scan;
pub mod schema;
mod trace;
pub mod transport;
pub mod wire;

pub use budget::{BudgetConfig, BudgetError, BudgetGuard, RunReport};
pub use call_log::CallRecord;
pub use client::{LlmClient, LlmError, SetupError, StopReason};
pub use config::{ConfigError, RoleConfig, RoleConfigs};
pub use fake::FakeTransport;
pub use pricing::{CallCost, MicroUsd, PriceTable, PricingError, json_len};
pub use replay::{RecordingTransport, ReplayTransport, has_secret_marker};
pub use schema::{JsonSchema, SchemaError, SchemaValue};
pub use transport::{Transport, TransportError};

use std::fmt;

/// A model role in the ARC pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// S: the expensive model whose reasoning is cached; also serves cache misses.
    Source,
    /// B: reads S's transcript and writes the cache code.
    Builder,
    /// T: small model for invocation-time NLP (extraction, classification, conversion).
    Target,
    /// G: generates perturbed problems during evaluation.
    Generator,
    /// J: judges construction and evaluation.
    Judge,
}

impl Role {
    /// All roles, in pipeline order.
    pub const ALL: [Role; 5] = [
        Role::Source,
        Role::Builder,
        Role::Target,
        Role::Generator,
        Role::Judge,
    ];

    /// Position of this role in [`Role::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Role::Source => 0,
            Role::Builder => 1,
            Role::Target => 2,
            Role::Generator => 3,
            Role::Judge => 4,
        }
    }

    /// Default Anthropic model ID for this role. Override per role with
    /// `ARC_MODEL_<ROLE>` (e.g. `ARC_MODEL_TARGET`).
    pub const fn default_model(self) -> &'static str {
        match self {
            Role::Target => "claude-haiku-5-5",
            Role::Source | Role::Builder | Role::Generator | Role::Judge => "claude-opus-5-5",
        }
    }

    /// Suffix of this role's `ARC_*_<ROLE>` environment variables.
    pub const fn env_suffix(self) -> &'static str {
        match self {
            Role::Source => "SOURCE",
            Role::Builder => "BUILDER",
            Role::Target => "TARGET",
            Role::Generator => "GENERATOR",
            Role::Judge => "JUDGE",
        }
    }

    /// `ARC_<setting>_<ROLE>`, e.g. `env_name("EFFORT")` → `ARC_EFFORT_TARGET`.
    pub fn env_name(self, setting: &str) -> String {
        format!("ARC_{setting}_{}", self.env_suffix())
    }

    /// Name of the environment variable that overrides this role's model.
    pub fn env_var(self) -> String {
        self.env_name("MODEL")
    }

    /// Resolve the model for this role, using `lookup` for overrides
    /// (pass `|k| std::env::var(k).ok()` in production).
    pub fn resolve_model(self, lookup: impl Fn(&str) -> Option<String>) -> String {
        lookup(&self.env_var())
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| self.default_model().to_owned())
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let letter = match self {
            Role::Source => "S",
            Role::Builder => "B",
            Role::Target => "T",
            Role::Generator => "G",
            Role::Judge => "J",
        };
        f.write_str(letter)
    }
}

/// Shared test helpers.
#[cfg(test)]
pub(crate) mod test_util {
    /// A temp dir created 0700, whatever the umask: the ledger refuses a group- or
    /// world-writable directory (D32), so test dirs must not depend on `umask`.
    pub(crate) fn private_tempdir() -> tempfile::TempDir {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        builder.tempdir().unwrap()
    }

    /// `std::fs::create_dir_all`, but every new directory is 0700 whatever the umask.
    pub(crate) fn create_private_dir_all(path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(path)
    }

    /// `std::fs::write`, but a new file is created 0600 whatever the umask (a ledger must
    /// not be group- or world-writable, D32).
    pub(crate) fn write_private(
        path: impl AsRef<std::path::Path>,
        contents: impl AsRef<[u8]>,
    ) -> std::io::Result<()> {
        use std::io::Write as _;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        options.open(path)?.write_all(contents.as_ref())
    }

    /// A clock stopped at one instant.
    #[derive(Debug)]
    pub(crate) struct Fixed(pub(crate) jiff::Timestamp);

    impl crate::budget::Clock for Fixed {
        fn now(&self) -> jiff::Timestamp {
            self.0
        }
    }

    /// The JSON lines of the ledger at `path`; none if it does not exist.
    pub(crate) fn lines(path: &std::path::Path) -> Vec<serde_json::Value> {
        match std::fs::read_to_string(path) {
            Ok(s) => s
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => panic!("{e}"),
        }
    }

    /// The `kind` of every ledger line at `path`.
    pub(crate) fn kinds(path: &std::path::Path) -> Vec<String> {
        lines(path)
            .iter()
            .map(|l| l["kind"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_project_choice() {
        assert_eq!(Role::Target.default_model(), "claude-haiku-5-5");
        assert_eq!(Role::Source.default_model(), "claude-opus-5-5");
        assert_eq!(Role::Builder.default_model(), "claude-opus-5-5");
    }

    #[test]
    fn env_override_wins_and_blank_is_ignored() {
        let set = |k: &str| (k == "ARC_MODEL_TARGET").then(|| "my-model".to_owned());
        assert_eq!(Role::Target.resolve_model(set), "my-model");
        assert_eq!(Role::Source.resolve_model(set), "claude-opus-5-5");

        let blank = |_: &str| Some("  ".to_owned());
        assert_eq!(Role::Target.resolve_model(blank), "claude-haiku-5-5");
    }

    #[test]
    fn index_is_the_position_in_all() {
        for (i, role) in Role::ALL.into_iter().enumerate() {
            assert_eq!(role.index(), i);
        }
    }

    #[test]
    fn env_vars_are_unique() {
        let mut vars: Vec<_> = Role::ALL.iter().map(|r| r.env_var()).collect();
        vars.sort_unstable();
        vars.dedup();
        assert_eq!(vars.len(), Role::ALL.len());
    }

    #[test]
    fn env_names_are_built_from_the_suffix() {
        assert_eq!(Role::Source.env_var(), "ARC_MODEL_SOURCE");
        assert_eq!(Role::Target.env_name("EFFORT"), "ARC_EFFORT_TARGET");
        assert_eq!(
            Role::Generator.env_name("MAX_TOKENS"),
            "ARC_MAX_TOKENS_GENERATOR"
        );
        let suffixes: Vec<_> = Role::ALL.iter().map(|r| r.env_suffix()).collect();
        assert_eq!(
            suffixes,
            ["SOURCE", "BUILDER", "TARGET", "GENERATOR", "JUDGE"]
        );
    }
}

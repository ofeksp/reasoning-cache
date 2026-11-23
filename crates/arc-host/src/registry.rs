//! The function registry `do` resolves callees in (§2, §2.1; D13).
//!
//! §2: functions are addressed by natural-language descriptions, not names; §2.1: `do`
//! "dispatches to the callee found by semantic search over the function registry".

use std::sync::Arc;

use arc_core::{DescriptionRegistry, RegistryError};
use arc_embed::Embedder;

use crate::{CacheModule, HostConfig};

/// Descriptions → compiled cache functions, searched by meaning (§2.1 `do`; D13).
///
/// Many descriptions may map to one module (D13; register the same `Arc` twice); exact
/// duplicate descriptions are rejected. Build an empty one with
/// [`HostConfig::function_registry`]. The executor shares it by `Arc` with every nested `do`
/// of an invocation. `Clone` shares the stored embeddings (no re-embedding), so a caller can
/// register on a copy and swap it in.
pub type FunctionRegistry = DescriptionRegistry<Arc<CacheModule>>;

impl HostConfig {
    /// An empty [`FunctionRegistry`] that embeds descriptions and `do` queries with `embedder`
    /// and resolves at [`HostConfig::do_min_score`] (D29, uncalibrated). That config value is
    /// the single source of truth for the `do` threshold: the executor refuses a registry
    /// whose `min_score` differs from its own config (`ExecError::RegistryThreshold`).
    ///
    /// # Errors
    /// [`RegistryError::InvalidThreshold`] if `do_min_score` is NaN or outside `[-1, 1]`.
    pub fn function_registry(
        &self,
        embedder: Arc<dyn Embedder>,
    ) -> Result<FunctionRegistry, RegistryError> {
        DescriptionRegistry::new(embedder, self.do_min_score)
    }
}

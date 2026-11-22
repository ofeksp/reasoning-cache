//! The function registry `do` resolves callees in (§2, §2.1; D13).
//!
//! §2: functions are addressed by natural-language descriptions, not names; §2.1: `do`
//! "dispatches to the callee found by semantic search over the function registry".

use std::sync::Arc;

use arc_core::{DescriptionRegistry, RegistryError, Resolved};
use arc_embed::Embedder;

use crate::{CacheModule, HostConfig};

/// Descriptions → compiled cache functions, searched by meaning (§2.1 `do`; D13).
///
/// A thin wrapper over [`DescriptionRegistry`] whose `min_score` is
/// [`HostConfig::do_min_score`] (D29, uncalibrated). Many descriptions may map to one module
/// (D13; register the same `Arc` twice). Exact duplicate descriptions are rejected.
///
/// The executor shares it by `Arc` with every nested `do` of an invocation. `Clone` keeps the
/// stored embeddings (no re-embedding), so a caller can register on a copy and swap it in.
#[derive(Debug, Clone)]
pub struct FunctionRegistry {
    inner: DescriptionRegistry<Arc<CacheModule>>,
}

impl FunctionRegistry {
    /// An empty registry that embeds descriptions and `do` queries with `embedder`.
    ///
    /// # Errors
    /// [`RegistryError::InvalidThreshold`] if `config.do_min_score` is outside `[-1, 1]`.
    pub fn new(embedder: Arc<dyn Embedder>, config: &HostConfig) -> Result<Self, RegistryError> {
        Ok(Self {
            inner: DescriptionRegistry::new(embedder, config.do_min_score)?,
        })
    }

    /// Registers `module` under `description`, embedding the description once (D13).
    ///
    /// # Errors
    /// As [`DescriptionRegistry::register`]: a duplicate description or an embedding failure.
    pub fn register(
        &mut self,
        description: impl Into<String>,
        module: Arc<CacheModule>,
    ) -> Result<(), RegistryError> {
        self.inner.register(description, module)
    }

    /// The best match for `query` scoring at least [`HostConfig::do_min_score`] within
    /// `arc_core::SCORE_TOLERANCE` (D49), else `None`
    /// (§2.1; D13). Embeds `query` once unless the registry is empty.
    ///
    /// # Errors
    /// [`RegistryError::Embed`] if embedding fails.
    pub fn resolve(
        &self,
        query: &str,
    ) -> Result<Option<Resolved<'_, Arc<CacheModule>>>, RegistryError> {
        self.inner.resolve(query)
    }

    /// The `min(k, len)` closest registered descriptions to `query` by descending score,
    /// **ignoring** [`HostConfig::do_min_score`] (D13: for B's reuse check, §2.2.1 Phase 5;
    /// D41). Embeds `query` once unless the registry is empty or `k` is 0.
    ///
    /// # Errors
    /// [`RegistryError::Embed`] if embedding fails.
    pub fn search(
        &self,
        query: &str,
        k: usize,
    ) -> Result<Vec<Resolved<'_, Arc<CacheModule>>>, RegistryError> {
        self.inner.search(query, k)
    }

    /// The module registered under exactly `description`, without embedding anything.
    pub fn get_exact(&self, description: &str) -> Option<&Arc<CacheModule>> {
        self.inner.get_exact(description)
    }

    /// The inclusive threshold [`FunctionRegistry::resolve`] applies: the
    /// [`HostConfig::do_min_score`] it was created with. The executor refuses a registry
    /// whose threshold differs from its own config (`ExecError::RegistryThreshold`), so the
    /// config is the single source of truth.
    pub fn min_score(&self) -> f32 {
        self.inner.min_score()
    }

    /// The number of registered descriptions.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Whether nothing is registered.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

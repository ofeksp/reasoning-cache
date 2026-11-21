//! [`FunctionLibrary`]: the functions accepted in one build, paired with what B's reuse
//! search needs (§2.2.1 Phase 5, D41 a).
//!
//! The paper: for each function B "first searches the existing registry for semantically
//! equivalent functions" and inspects their source; an accepted function "is registered in
//! the cache". `arc-host`'s [`FunctionRegistry`] maps descriptions to compiled modules; the
//! library adds, per description, the source and the planned input and output descriptions.
//! Only [`crate::Builder::implement`]'s accept path adds to it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use arc_core::RegistryError;
use arc_embed::Embedder;
use arc_host::{CacheModule, FunctionRegistry, HostConfig};

use crate::HostFault;

/// What the library keeps about one registered description (D41 a).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LibraryEntry {
    /// The function's Rust source (for a reused function, the original's).
    pub source: String,
    /// Its planned input descriptions.
    pub inputs: Vec<String>,
    /// Its planned output descriptions.
    pub outputs: Vec<String>,
    /// The built component the module was compiled from.
    pub component: PathBuf,
}

/// The library cannot be updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LibraryError {
    /// A registration was interrupted (its task panicked, or the `implement` future was
    /// dropped while it ran) and took the registry with it.
    #[error("the function library lost its registry in an interrupted registration")]
    Lost,
    /// The registry is shared, so it cannot be changed (not expected: the library never
    /// hands out its `Arc`).
    #[error("the function library's registry is shared and cannot be changed")]
    Shared,
}

/// The registry `implement` dispatches in and registers into, with each description's source
/// and planned I/O for later reuse searches (D41 a, e).
#[derive(Debug)]
pub struct FunctionLibrary {
    /// `None` only after an interrupted registration ([`LibraryError::Lost`]).
    registry: Option<Arc<FunctionRegistry>>,
    entries: BTreeMap<String, LibraryEntry>,
}

/// A registered function a reuse search found (D41 b).
#[derive(Debug, Clone)]
pub(crate) struct ReuseHit {
    pub(crate) description: String,
    pub(crate) module: Arc<CacheModule>,
    pub(crate) entry: LibraryEntry,
}

impl FunctionLibrary {
    /// An empty library whose registry embeds with `embedder` and resolves at
    /// `config.do_min_score` (it must be the executor's, D39 b).
    ///
    /// # Errors
    /// As [`FunctionRegistry::new`].
    pub fn new(embedder: Arc<dyn Embedder>, config: &HostConfig) -> Result<Self, RegistryError> {
        Ok(Self {
            registry: Some(Arc::new(FunctionRegistry::new(embedder, config)?)),
            entries: BTreeMap::new(),
        })
    }

    /// The registry, for resolving; `None` after an interrupted registration.
    pub fn registry(&self) -> Option<&FunctionRegistry> {
        self.registry.as_deref()
    }

    /// What the library keeps about `description` (exact match).
    pub fn entry(&self, description: &str) -> Option<&LibraryEntry> {
        self.entries.get(description)
    }

    /// The number of registered descriptions.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The shared registry, for dispatch and search off the async runtime.
    pub(crate) fn shared(&self) -> Result<&Arc<FunctionRegistry>, LibraryError> {
        self.registry.as_ref().ok_or(LibraryError::Lost)
    }

    /// The registered functions closest to `query`, at most `k`, ignoring the `do` threshold
    /// (D13, D41 b). The embedding runs in a blocking task.
    pub(crate) async fn search(&self, query: &str, k: usize) -> Result<Vec<ReuseHit>, HostFault> {
        if k == 0 || self.entries.is_empty() {
            return Ok(Vec::new());
        }
        let (registry, query) = (Arc::clone(self.shared()?), query.to_owned());
        let found = tokio::task::spawn_blocking(move || {
            let hits = registry.search(&query, k)?;
            Ok::<_, RegistryError>(
                hits.into_iter()
                    .map(|hit| (hit.description.to_owned(), Arc::clone(hit.item)))
                    .collect::<Vec<_>>(),
            )
        })
        .await??;
        Ok(found
            .into_iter()
            .filter_map(|(description, module)| {
                let entry = self.entries.get(&description)?.clone();
                Some(ReuseHit {
                    description,
                    module,
                    entry,
                })
            })
            .collect())
    }

    /// Registers `module` under `description` with `entry` (D41 e). The embedding runs in a
    /// blocking task, which owns the registry meanwhile; if that task fails or this future is
    /// dropped, the registry is lost ([`LibraryError::Lost`]).
    pub(crate) async fn register(
        &mut self,
        description: String,
        module: Arc<CacheModule>,
        entry: LibraryEntry,
    ) -> Result<(), HostFault> {
        let mut registry = self.registry.take().ok_or(LibraryError::Lost)?;
        let key = description.clone();
        let (registry, registered) = tokio::task::spawn_blocking(move || {
            let registered = match Arc::get_mut(&mut registry) {
                Some(owned) => owned.register(key, module).map_err(HostFault::from),
                None => Err(LibraryError::Shared.into()),
            };
            (registry, registered)
        })
        .await?;
        self.registry = Some(registry);
        registered?;
        self.entries.insert(description, entry);
        Ok(())
    }

    /// Test fixtures: adds an already-accepted function without B or J.
    #[cfg(test)]
    pub(crate) fn insert(
        &mut self,
        description: &str,
        module: Arc<CacheModule>,
        entry: LibraryEntry,
    ) {
        if let Some(owned) = self.registry.as_mut().and_then(Arc::get_mut) {
            owned.register(description, module).unwrap();
            self.entries.insert(description.to_owned(), entry);
        }
    }
}

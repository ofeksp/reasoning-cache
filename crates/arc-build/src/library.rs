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
use arc_host::{CacheModule, ComponentDigest, FunctionRegistry, HostConfig};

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
    /// The SHA-256 of the component bytes the build returned and the module was compiled
    /// from (D45 e), which a store pins (D45).
    pub digest: ComponentDigest,
}

/// The registry `implement` dispatches in and registers into, with each description's source
/// and planned I/O for later reuse searches (D41 a, e).
///
/// Registration is copy-on-write: the shared registry is never changed; a copy with the new
/// description replaces it only once that copy is complete. A clone of [`Self::registry`]
/// held elsewhere keeps seeing the registry as it was.
#[derive(Debug)]
pub struct FunctionLibrary {
    registry: Arc<FunctionRegistry>,
    entries: BTreeMap<String, LibraryEntry>,
    /// The descriptions in registration order, each once: the order D13 breaks ties by, which
    /// the store keeps (D52).
    order: Vec<String>,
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
            registry: Arc::new(FunctionRegistry::new(embedder, config)?),
            entries: BTreeMap::new(),
            order: Vec::new(),
        })
    }

    /// The current registry, for resolving and dispatch.
    pub fn registry(&self) -> &Arc<FunctionRegistry> {
        &self.registry
    }

    /// What the library keeps about `description` (exact match).
    pub fn entry(&self, description: &str) -> Option<&LibraryEntry> {
        self.entries.get(description)
    }

    /// A library from re-registered parts (the store's loader, D45 d): `entries` in the order
    /// `registry` registered their descriptions (D52), each description once.
    pub(crate) fn from_parts(
        registry: FunctionRegistry,
        entries: Vec<(String, LibraryEntry)>,
    ) -> Self {
        let order = entries.iter().map(|(d, _)| d.clone()).collect();
        Self {
            registry: Arc::new(registry),
            entries: entries.into_iter().collect(),
            order,
        }
    }

    /// Every description with its entry, in registration order (the store, D45 b, D52).
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, &LibraryEntry)> {
        (self.order.iter())
            .filter_map(|d| self.entries.get_key_value(d))
            .map(|(d, e)| (d.as_str(), e))
    }

    /// Every entry's component path (D43 h: never removed by cleanup).
    pub(crate) fn components(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.entries.values().map(|e| e.component.clone())
    }

    /// The number of registered descriptions.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The registered functions closest to `query`, at most `k`, ignoring the `do` threshold
    /// (D13, D41 b). The embedding runs in a blocking task.
    pub(crate) async fn search(&self, query: &str, k: usize) -> Result<Vec<ReuseHit>, HostFault> {
        if k == 0 || self.entries.is_empty() {
            return Ok(Vec::new());
        }
        let (registry, query) = (Arc::clone(&self.registry), query.to_owned());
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

    /// Registers `module` under `description` with `entry` (D41 e), copy-on-write: a copy of
    /// the registry (its embeddings reused) gets the description in a blocking task, and only
    /// a complete copy replaces the library's registry, together with the entry. On an error,
    /// a panicked task or a dropped future the library is unchanged.
    pub(crate) async fn register(
        &mut self,
        description: String,
        module: Arc<CacheModule>,
        entry: LibraryEntry,
    ) -> Result<(), HostFault> {
        let (current, key) = (Arc::clone(&self.registry), description.clone());
        let next = tokio::task::spawn_blocking(move || {
            let mut next = FunctionRegistry::clone(&current);
            next.register(key, module).map(|()| next)
        })
        .await??;
        self.registry = Arc::new(next);
        self.order.push(description.clone());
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
        let mut next = FunctionRegistry::clone(&self.registry);
        next.register(description, module).unwrap();
        self.registry = Arc::new(next);
        self.order.push(description.to_owned());
        self.entries.insert(description.to_owned(), entry);
    }
}

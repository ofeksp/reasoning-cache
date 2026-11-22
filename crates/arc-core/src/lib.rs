//! Core abstractions of Agentic Reasoning Caching (CPU-ARC, arXiv:2611.09891).
//!
//! Planned contents (see `docs/ARCHITECTURE.md`):
//! - **Semantic functions**: `Context -> map of outputs`, addressed by
//!   natural-language descriptions rather than names.
//! - **Context**: a stack of memory layers, each a small vector store;
//!   `load` searches top-down from the most local layer.
//! - **Runtime primitives**: `load`, `do`, `narrate`, `lm`, `extract`,
//!   `convert`/`smart_convert`, `invoke_tool`.
//! - **Cache**: semantic functions plus vector-indexed registries of entry
//!   points and function descriptions.
//!
//! Implemented so far: the value types [`Value`] / [`Outputs`] (D6), a single
//! memory [`Layer`] (§2.1; D11), the [`Context`] layer stack (§2.1; D12), and the
//! [`DescriptionRegistry`] for function and entry-point descriptions (§2.1,
//! §2.2.2; D13), which share one score-threshold rule, [`meets_threshold`] (D49).

mod context;
mod error;
mod layer;
mod registry;
mod score;
mod value;

pub use context::{Context, ContextConfig, Frame, Loaded};
pub use error::ContextError;
pub use layer::{Layer, LoadHit, MAX_EMBED_BATCH};
pub use registry::{DescriptionRegistry, RegistryError, Resolved};
pub use score::{SCORE_TOLERANCE, meets_threshold};
pub use value::{Outputs, Value};

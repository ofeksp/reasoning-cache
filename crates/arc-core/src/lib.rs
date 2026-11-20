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
//! Intentionally empty in the initial setup.

mod error;
pub mod layer;
mod registry;
mod value;

pub use error::ContextError;
pub use layer::{Layer, LoadHit};
pub use registry::{DescriptionRegistry, RegistryError, Resolved};
pub use value::{Outputs, Value};

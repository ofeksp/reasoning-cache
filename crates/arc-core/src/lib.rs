//! Core abstractions of Agentic Reasoning Caching (CPU-ARC, arXiv:2611.09891).
//!
//! Pure data structures (see `docs/ARCHITECTURE.md`): the value types [`Value`] /
//! [`Outputs`] (D6), a memory [`Layer`] (§2.1; D11), the [`Context`] layer stack (§2.1;
//! D12, D23), and the [`DescriptionRegistry`] for function and entry-point descriptions
//! (§2.1, §2.2.2; D13), which share one score-threshold rule, [`meets_threshold`] (D49).
//! The runtime primitives (`load`, `do`, `narrate`, ...) live in `arc-host` (D25).

mod context;
mod error;
mod layer;
mod registry;
mod score;
mod value;

#[cfg(test)]
mod test_support;

pub use context::{Context, ContextConfig, Frame, Loaded};
pub use error::ContextError;
pub use layer::{EmbedMeter, Layer, LoadHit, MAX_EMBED_BATCH};
pub use registry::{DescriptionRegistry, RegistryError, Resolved};
pub use score::{SCORE_TOLERANCE, meets_threshold};
pub use value::{Outputs, Value};

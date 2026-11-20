//! Errors raised by the Context and its memory layers (§2.1).

/// Errors from Context and memory-layer operations.
///
/// Messages never echo stored values or descriptions (they may be user data).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ContextError {
    /// Embedding a description or comparing embeddings failed, including an
    /// embedder or query whose dimension differs from the layer's.
    #[error(transparent)]
    Embed(#[from] arc_embed::EmbedError),
}

//! Errors raised by the Context and its memory layers (§2.1).

/// Errors from Context and memory-layer operations.
///
/// Messages never echo stored values or descriptions (they may be user data). The
/// one exception is [`ContextError::NotFound`], which names the query: a description
/// written by the model (role B), not user data.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ContextError {
    /// Embedding a description or comparing embeddings failed, including an
    /// embedder or query whose dimension differs from the layer's.
    #[error(transparent)]
    Embed(#[from] arc_embed::EmbedError),
    /// [`Context::load_required`](crate::Context::load_required) found no entry
    /// scoring at least the threshold in any layer (D12).
    #[error("nothing in the context matches {query:?}")]
    NotFound {
        /// The description that was searched for.
        query: String,
    },
    /// [`Context::exit`](crate::Context::exit) was given a frame whose layer is no
    /// longer on the stack: an enclosing frame was exited first (D23).
    #[error("frame's layer is no longer on the context stack")]
    FrameGone,
    /// [`Context::exit`](crate::Context::exit) was given a frame from a different
    /// context (D23). The frame is handed back so the context that owns it can still
    /// exit it (D49 d).
    #[error("frame belongs to a different context")]
    ForeignFrame(crate::Frame),
    /// `ContextConfig::load_min_score` was NaN or outside `[-1, 1]` (D12).
    #[error("load_min_score {min_score} is not a cosine score in [-1, 1]")]
    InvalidThreshold {
        /// The rejected threshold.
        min_score: f32,
    },
    /// A broken internal invariant (a bug), with a fixed description of which one.
    #[error("internal error: {0}")]
    Internal(&'static str),
}

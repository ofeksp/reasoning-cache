//! Test fixtures shared by the context, layer and registry tests.

use std::sync::atomic::{AtomicUsize, Ordering};

use arc_embed::{EmbedError, Embedder, Embedding, FakeEmbedder};

use crate::{Outputs, Value};

/// The embedding dimension of the tests.
pub(crate) const DIM: usize = 256;

/// Wraps [`FakeEmbedder`]: counts `embed` calls and the texts they embed, and fails every call
/// once its successful calls are used up (unlimited unless set).
#[derive(Debug)]
pub(crate) struct CountingEmbedder {
    pub(crate) inner: FakeEmbedder,
    calls: AtomicUsize,
    texts: AtomicUsize,
    ok_calls: AtomicUsize,
}

impl CountingEmbedder {
    /// Embeds at `dim`, never failing.
    pub(crate) fn new(dim: usize) -> Self {
        Self {
            inner: FakeEmbedder::new(dim).unwrap(),
            calls: AtomicUsize::new(0),
            texts: AtomicUsize::new(0),
            ok_calls: AtomicUsize::new(usize::MAX),
        }
    }

    /// Embeds at [`DIM`]; every call after the first `ok_calls` fails.
    pub(crate) fn failing_after(ok_calls: usize) -> Self {
        let embedder = Self::new(DIM);
        embedder.set_ok_calls(ok_calls);
        embedder
    }

    /// From now on, `ok_calls` calls succeed and every later one fails (`0`: all fail).
    pub(crate) fn set_ok_calls(&self, ok_calls: usize) {
        self.ok_calls.store(ok_calls, Ordering::SeqCst);
    }

    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// `(calls, texts embedded)`.
    pub(crate) fn counts(&self) -> (usize, usize) {
        (self.calls(), self.texts.load(Ordering::SeqCst))
    }
}

impl Embedder for CountingEmbedder {
    fn dim(&self) -> usize {
        self.inner.dim()
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.texts.fetch_add(texts.len(), Ordering::SeqCst);
        let left = self
            .ok_calls
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        if left.is_err() {
            return Err(EmbedError::backend("boom"));
        }
        self.inner.embed(texts)
    }
}

pub(crate) fn outputs(pairs: &[(&str, Value)]) -> Outputs {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

//! Embeddings and vector search for ARC.
//!
//! The paper uses EmbeddingGemma (768-dim) with a FAISS flat index on CPU.
//! This crate hosts the [`Embedder`] trait and unit-length [`Embedding`] type
//! (§2.1, §3.4; Decision D10), a deterministic [`FakeEmbedder`] for tests, and the
//! [`FlatIndex`] exact cosine index (§3.4; D10). It will also host an
//! EmbeddingGemma 2 backend running in-process via ONNX Runtime (M2).

mod embedder;
mod fake;
mod index;

pub use embedder::{EmbedError, Embedder, Embedding};
pub use fake::FakeEmbedder;
pub use index::{FlatIndex, Hit};

/// Full output dimension of EmbeddingGemma 2. It supports Matryoshka
/// truncation to 512/256/128 as well.
pub const EMBEDDING_DIM: usize = 768;

/// Cosine similarity of two equal-length vectors.
///
/// Returns `None` if the lengths differ, either vector is empty, or either
/// vector has zero norm.
///
/// This is for raw slices. Code that works with indexed or embedded vectors
/// should use [`Embedding::dot`], which relies on the unit-norm invariant and
/// checks dimensions.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let (mut dot, mut na, mut nb) = (0.0_f32, 0.0_f32, 0.0_f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    (denom > 0.0).then(|| dot / denom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_vectors_have_similarity_one() {
        let v = [0.3, -1.2, 4.0];
        let s = cosine_similarity(&v, &v).unwrap();
        assert!((s - 1.0).abs() < 1e-6);
    }

    #[test]
    fn orthogonal_vectors_have_similarity_zero() {
        let s = cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]).unwrap();
        assert!(s.abs() < 1e-6);
    }

    #[test]
    fn rejects_mismatched_empty_or_zero_vectors() {
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 2.0]), None);
        assert_eq!(cosine_similarity(&[], &[]), None);
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 1.0]), None);
    }
}

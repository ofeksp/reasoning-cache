//! Embeddings and vector search for ARC.
//!
//! The paper uses EmbeddingGemma (768-dim) with a FAISS flat index on CPU.
//! This crate hosts the [`Embedder`] trait and unit-length [`Embedding`] type
//! (§2.1, §3.4; Decision D10), a deterministic [`FakeEmbedder`] for tests, the
//! [`FlatIndex`] exact cosine index (§3.4; D10), and, behind the `gemma` cargo feature,
//! `GemmaEmbedder`: EmbeddingGemma v1 (`google/embeddinggemma-300m`) running in-process on
//! the CPU with candle (D33, D59), from pinned and verified model files.
//!
//! Outside the feature (D63): the compiled-in pins of those files, the [`EmbeddingProfile`] that
//! names every setting that changes a vector, and the [`RecordedEmbedder`] /
//! [`RecordingEmbedder`] that replay and record real vectors, so a replayed build needs no
//! weights.

mod capped;
mod embedder;
mod fake;
#[cfg(feature = "gemma")]
mod gemma;
mod index;
mod pins;
mod profile;
mod recorded;

pub use capped::{OverCap, read_capped};
pub use embedder::{EmbedError, Embedder, Embedding, ModelFileProblem, UNIT_TOLERANCE};
pub use fake::FakeEmbedder;
#[cfg(feature = "gemma")]
pub use gemma::{CHECKSUM_FILE_MAX_BYTES, GemmaConfig, GemmaEmbedder, MAX_MODEL_DIR_ENTRIES};
pub use index::{FlatIndex, Hit};
pub use pins::{
    CONFIG_FILE, DENSE1_CONFIG_FILE, DENSE1_WEIGHTS_FILE, DENSE2_CONFIG_FILE, DENSE2_WEIGHTS_FILE,
    MODEL_FILES, MODEL_ID, MODEL_REVISION, POOLING_FILE, TOKENIZER_FILE, WEIGHTS_FILE,
    pinned_sha256,
};
pub use profile::{
    BACKEND_VERSION, EmbedPurpose, EmbeddingProfile, MATRYOSHKA_DIMS, PINNED_MAX_TOKENS, ProfileId,
};
pub use recorded::{
    DirProblem, MAX_UNBOUND_SCAN_ENTRIES, PROFILE_MARKER, RECORD_FORMAT, RECORD_MAX_BYTES,
    RECORD_VERSION, RecordError, RecordProblem, RecordedEmbedder, RecordingEmbedder,
    record_file_name, record_key,
};

/// Full output dimension of EmbeddingGemma (v1, §3.4). It supports Matryoshka
/// truncation to 512/256/128 as well.
pub const EMBEDDING_DIM: usize = 768;

/// Cosine similarity of two equal-length vectors.
///
/// Returns `None` if the lengths differ, either vector is empty, any component is
/// NaN or infinite, either vector has zero norm, or the result is not finite.
/// Accumulates in f64, so no finite f32 component (subnormals up to `f32::MAX`)
/// underflows or overflows (D49 c); the result lies in `[-1, 1]`.
///
/// This is for raw slices. Code that works with indexed or embedded vectors
/// should use [`Embedding::dot`], which relies on the unit-norm invariant and
/// checks dimensions.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> Option<f32> {
    if a.len() != b.len() || a.is_empty() {
        return None;
    }
    let (mut dot, mut na, mut nb) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    // A NaN or infinite component makes `dot` non-finite and a norm infinite or NaN,
    // and a zero norm gives 0/0, so each of those ends as a non-finite `cosine`.
    let cosine = dot / (na.sqrt() * nb.sqrt());
    #[allow(clippy::cast_possible_truncation)] // clamped to [-1, 1] first
    cosine.is_finite().then(|| cosine.clamp(-1.0, 1.0) as f32)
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

    #[test]
    fn extreme_magnitudes_do_not_overflow_or_underflow() {
        // f32 accumulation gave Some(NaN) (inf / inf) and None (the squares underflow
        // to 0), M1-triage m3.
        assert_eq!(cosine_similarity(&[1e20], &[1e20]), Some(1.0));
        assert_eq!(cosine_similarity(&[1e-30], &[1e-30]), Some(1.0));
        assert_eq!(cosine_similarity(&[1e20], &[-1e20]), Some(-1.0));
        let s = cosine_similarity(&[f32::MAX, f32::MAX], &[f32::MAX, 0.0]).unwrap();
        assert!((s - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6, "{s}");
        // Mixed scales: the tiny component does not vanish relative to the norm.
        let s = cosine_similarity(&[1e-30, 1e-30], &[1e-30, 0.0]).unwrap();
        assert!((s - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6, "{s}");
    }

    #[test]
    fn non_finite_components_give_none() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(cosine_similarity(&[bad, 1.0], &[1.0, 1.0]), None, "{bad}");
            assert_eq!(cosine_similarity(&[1.0, 1.0], &[1.0, bad]), None, "{bad}");
        }
    }

    #[test]
    fn result_stays_in_cosine_range() {
        for (a, b) in [
            (vec![0.1_f32, 0.2, 0.3], vec![0.1_f32, 0.2, 0.3]),
            (vec![0.1, 0.2, 0.3], vec![-0.1, -0.2, -0.3]),
            (vec![3.0, 4.0], vec![6.0, 8.0]),
            (vec![1e20, 1e-20], vec![1e20, 1e-20]),
        ] {
            let s = cosine_similarity(&a, &b).unwrap();
            assert!((-1.0..=1.0).contains(&s), "{s}");
        }
    }
}

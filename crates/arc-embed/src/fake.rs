//! A deterministic feature-hashing [`Embedder`] for tests (D10).
//!
//! Stands in for EmbeddingGemma (paper §3.4) wherever a real model is unnecessary.
//! It has no notion of meaning: similarity comes only from shared tokens.

use crate::embedder::{EmbedError, Embedder, Embedding};

/// Deterministic bag-of-words embedder using feature hashing.
///
/// Text is lowercased and split on non-alphanumeric characters; each token is hashed
/// with FNV-1a 64 (stable across Rust releases, unlike `DefaultHasher`) to a bucket
/// (`hash % dim`) and a sign (the hash's top bit: set means −1), and ±1 is added there.
/// The result is L2-normalised. Text with no tokens (or whose token contributions
/// cancel exactly) maps to the unit vector on bucket 0, so `embed` never fails.
///
/// ```
/// use arc_embed::{Embedder, FakeEmbedder};
///
/// let e = FakeEmbedder::new(256)?;
/// let q = e.embed_one("the length of the side")?;
/// let near = q.dot(&e.embed_one("side length")?)?;
/// let far = q.dot(&e.embed_one("number of apples")?)?;
/// assert!(near > far);
/// # Ok::<(), arc_embed::EmbedError>(())
/// ```
#[derive(Debug, Clone)]
pub struct FakeEmbedder {
    dim: usize,
}

impl FakeEmbedder {
    /// Creates a fake embedder producing `dim`-component vectors.
    ///
    /// # Errors
    /// [`EmbedError::InvalidDimension`] if `dim` is 0.
    pub fn new(dim: usize) -> Result<Self, EmbedError> {
        if dim == 0 {
            return Err(EmbedError::InvalidDimension(dim));
        }
        Ok(Self { dim })
    }

    fn embed_text(&self, text: &str) -> Result<Embedding, EmbedError> {
        let mut v = vec![0.0_f32; self.dim];
        // `dim` fits in u64 on every supported target; the bucket is < dim, so it fits
        // back into usize.
        let dim = u64::try_from(self.dim).unwrap_or(u64::MAX);
        let lower = text.to_lowercase();
        for token in lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
        {
            let h = fnv1a_64(token.as_bytes());
            let bucket = usize::try_from(h % dim).unwrap_or(0);
            let sign = if h >> 63 == 1 { -1.0 } else { 1.0 };
            if let Some(slot) = v.get_mut(bucket) {
                *slot += sign;
            }
        }
        if v.iter().all(|&x| x == 0.0) {
            // No tokens, or every token cancelled out: use the fixed fallback vector.
            v.fill(0.0);
            if let Some(first) = v.first_mut() {
                *first = 1.0;
            }
        }
        Embedding::new(v)
    }
}

impl Embedder for FakeEmbedder {
    fn dim(&self) -> usize {
        self.dim
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        texts.iter().map(|t| self.embed_text(t)).collect()
    }
}

/// FNV-1a 64-bit hash.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    bytes
        .iter()
        .fold(OFFSET_BASIS, |h, &b| (h ^ u64::from(b)).wrapping_mul(PRIME))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(dim: usize) -> FakeEmbedder {
        FakeEmbedder::new(dim).unwrap()
    }

    fn sim(e: &FakeEmbedder, a: &str, b: &str) -> f32 {
        e.embed_one(a)
            .unwrap()
            .dot(&e.embed_one(b).unwrap())
            .unwrap()
    }

    #[test]
    fn rejects_zero_dim() {
        assert!(matches!(
            FakeEmbedder::new(0),
            Err(EmbedError::InvalidDimension(0))
        ));
        assert_eq!(fake(1).embed_one("anything at all").unwrap().dim(), 1);
    }

    #[test]
    fn deterministic_across_instances() {
        let text = "Compute the area of a rectangle";
        let a = fake(64).embed_one(text).unwrap();
        let b = fake(64).embed_one(text).unwrap();
        let again = fake(64).embed_one(text).unwrap();
        assert_eq!(a, b);
        assert_eq!(a, again);
        assert_eq!(a.dim(), 64);
        assert_ne!(a, fake(64).embed_one("something else").unwrap());
    }

    #[test]
    fn order_and_case_insensitive() {
        let e = fake(128);
        let base = e.embed_one("side length of the square").unwrap();
        assert_eq!(base, e.embed_one("Square THE of length Side").unwrap());
        assert_eq!(
            base,
            e.embed_one("  side, length; of the... square!").unwrap()
        );
    }

    #[test]
    fn shared_tokens_increase_similarity() {
        let e = fake(256);
        let query = "the length of the side";
        let close = sim(&e, query, "side length");
        let far = sim(&e, query, "number of apples");
        assert!(close > far, "close={close} far={far}");
        assert!((sim(&e, query, query) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn empty_and_punctuation_input_ok() {
        let e = fake(16);
        let empty = e.embed_one("").unwrap();
        let punct = e.embed_one("?!... ,;").unwrap();
        assert_eq!(empty, punct);
        assert_eq!(empty.dim(), 16);
        let n: f32 = empty.as_slice().iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((n - 1.0).abs() < 1e-4);
        assert!((empty.as_slice()[0] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn cancelling_tokens_fall_back_to_unit_vector() {
        // At dim 8, "hello" (bucket 3, -) and "world" (bucket 3, +) cancel exactly.
        let e = fake(8);
        assert_eq!(
            e.embed_one("hello world").unwrap(),
            e.embed_one("").unwrap()
        );
    }

    #[test]
    fn fnv1a_matches_reference_vectors() {
        // Published FNV-1a 64 test vectors.
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn golden_vector_is_stable() {
        // Pinned from an independent (Python) implementation of the scheme above.
        // "hello" -> bucket 3, sign -; "world" -> bucket 3, sign +; "again" -> bucket 7,
        // sign -. Two "hello"s and one "world" leave -1 at 3; "again" leaves -1 at 7.
        let v = fake(8).embed_one("Hello, world! Hello again.").unwrap();
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let expected = [0.0, 0.0, 0.0, -h, 0.0, 0.0, 0.0, -h];
        assert_eq!(v.dim(), expected.len());
        for (i, (got, want)) in v.as_slice().iter().zip(expected).enumerate() {
            assert!((got - want).abs() < 1e-6, "component {i}: {got} != {want}");
        }
    }

    #[test]
    fn embed_preserves_order_and_count() {
        let e = fake(32);
        let texts = ["alpha", "beta gamma", "", "delta", "alpha"];
        let out = e.embed(&texts).unwrap();
        assert_eq!(out.len(), texts.len());
        for (t, v) in texts.iter().zip(&out) {
            assert_eq!(v, &e.embed_one(t).unwrap());
            assert_eq!(v.dim(), 32);
        }
        assert_eq!(out[0], out[4]);
        assert_eq!(e.embed(&[]).unwrap().len(), 0);
    }
}

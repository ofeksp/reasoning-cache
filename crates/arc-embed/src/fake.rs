//! A deterministic feature-hashing [`Embedder`] for tests (D10).
//!
//! Stands in for EmbeddingGemma (paper §3.4) wherever a real model is unnecessary.
//! It has no notion of meaning: similarity comes only from shared tokens.

use crate::embedder::{EmbedError, Embedder, Embedding};

/// Deterministic bag-of-words embedder using feature hashing.
///
/// Text is lowercased and split on non-alphanumeric characters; each token is hashed
/// with FNV-1a 64 (stable across Rust releases, unlike `DefaultHasher`) to a bucket
/// (`hash % dim`) and a sign (the hash's top bit: set means −1), and ±1 is counted there
/// (exact integer counts, converted to f32 once, so token order never matters).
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
    /// Largest supported dimension. It keeps allocations bounded and lets the bucket
    /// math use plain integer casts.
    pub const MAX_DIM: usize = 65_536;

    /// Creates a fake embedder producing `dim`-component vectors.
    ///
    /// # Errors
    /// [`EmbedError::InvalidDimension`] if `dim` is 0 or greater than
    /// [`FakeEmbedder::MAX_DIM`].
    pub fn new(dim: usize) -> Result<Self, EmbedError> {
        if dim == 0 || dim > Self::MAX_DIM {
            return Err(EmbedError::InvalidDimension(dim));
        }
        Ok(Self { dim })
    }

    fn embed_text(&self, text: &str) -> Result<Embedding, EmbedError> {
        let mut counts = vec![0_i64; self.dim];
        let lower = text.to_lowercase();
        for token in lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
        {
            self.add_token(&mut counts, token, 1);
        }
        let mut v = counts_to_vector(&counts);
        if v.iter().all(|&x| x == 0.0) {
            // No tokens, or every token cancelled out: use the fixed fallback vector
            // (v is all zeros and dim >= 1 here).
            v[0] = 1.0;
        }
        Embedding::new(v)
    }

    /// Adds `times` × the ±1 of `token` to its bucket in `counts` (`dim` long).
    ///
    /// Counts are exact integers, so the result does not depend on token order
    /// (an f32 accumulator stops counting at 2^24; M1-triage m6).
    fn add_token(&self, counts: &mut [i64], token: &str, times: i64) {
        let dim = self.dim as u64; // 1..=MAX_DIM, lossless
        let h = fnv1a_64(token.as_bytes());
        #[allow(clippy::cast_possible_truncation)] // h % dim < dim <= MAX_DIM
        let bucket = (h % dim) as usize;
        let delta = if h >> 63 == 1 {
            times.saturating_neg()
        } else {
            times
        };
        if let Some(slot) = counts.get_mut(bucket) {
            *slot = slot.saturating_add(delta);
        }
    }
}

/// Converts exact bucket counts to f32 components, once, at the end.
fn counts_to_vector(counts: &[i64]) -> Vec<f32> {
    #[allow(clippy::cast_precision_loss)] // rounding happens once, order-independently
    counts.iter().map(|&c| c as f32).collect()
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
    fn rejects_dim_above_max() {
        for dim in [FakeEmbedder::MAX_DIM + 1, usize::MAX] {
            assert!(
                matches!(FakeEmbedder::new(dim), Err(EmbedError::InvalidDimension(d)) if d == dim)
            );
        }
        let max = fake(FakeEmbedder::MAX_DIM);
        assert_eq!(
            max.embed_one("side length").unwrap().dim(),
            FakeEmbedder::MAX_DIM
        );
    }

    #[test]
    fn unicode_tokens() {
        let e = fake(64);
        // Unicode case folding: É lowercases to é.
        assert_eq!(e.embed_one("ÉCOLE").unwrap(), e.embed_one("école").unwrap());
        // CJK characters are alphanumeric, so "数学" is a real token, not empty text.
        assert_ne!(e.embed_one("数学").unwrap(), e.embed_one("").unwrap());
        // Word order does not matter for CJK tokens either. Without separators a CJK
        // run is a single token, so "数学物理" differs from "数学 物理".
        assert_eq!(
            e.embed_one("数学 物理").unwrap(),
            e.embed_one("物理、数学").unwrap()
        );
        assert_ne!(
            e.embed_one("数学物理").unwrap(),
            e.embed_one("数学 物理").unwrap()
        );
        // Current behaviour, documented rather than changed: `str::to_lowercase` maps
        // "İ" (U+0130) to "i" + U+0307 COMBINING DOT ABOVE. U+0307 is not
        // alphanumeric, so "İstanbul" splits into the tokens "i" and "stanbul" and does
        // not match "istanbul".
        assert_eq!(
            e.embed_one("İstanbul").unwrap(),
            e.embed_one("i stanbul").unwrap()
        );
        assert_ne!(
            e.embed_one("İstanbul").unwrap(),
            e.embed_one("istanbul").unwrap()
        );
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
    fn golden_vector_non_power_of_two_dims() {
        // Pinned from an independent (Python) implementation. A non-power-of-two dim
        // catches `h & (dim - 1)`-style mutations of `h % dim`.
        //
        // dim 7, five tokens in distinct buckets:
        //   rectangle -> 0 (-), of -> 2 (+), side -> 3 (+), number -> 4 (-), length -> 6 (-)
        let v = fake(7)
            .embed_one("side number of length rectangle")
            .unwrap();
        let c = 1.0 / 5.0_f32.sqrt();
        let expected = [-c, 0.0, c, c, -c, 0.0, -c];
        assert_eq!(v.dim(), 7);
        for (i, (got, want)) in v.as_slice().iter().zip(expected).enumerate() {
            assert!(
                (got - want).abs() < 1e-6,
                "dim 7 component {i}: {got} != {want}"
            );
        }

        // dim 768, single tokens outside any collision: bucket and sign.
        let e = fake(768);
        for (token, bucket, sign) in [("side", 62, 1.0), ("length", 693, -1.0)] {
            let v = e.embed_one(token).unwrap();
            for (i, &x) in v.as_slice().iter().enumerate() {
                let want = if i == bucket { sign } else { 0.0 };
                assert!((x - want).abs() < 1e-6, "{token} component {i}: {x}");
            }
        }

        // dim 768, three tokens in distinct buckets.
        let v = e.embed_one("side length apples").unwrap();
        let c = 1.0 / 3.0_f32.sqrt();
        for (bucket, want) in [(62, c), (693, -c), (164, -c)] {
            assert!(
                (v.as_slice()[bucket] - want).abs() < 1e-6,
                "bucket {bucket}"
            );
        }
        let nonzero = v.as_slice().iter().filter(|&&x| x != 0.0).count();
        assert_eq!(nonzero, 3);
    }

    /// Bucket and sign of `token` at `e`'s dimension.
    fn slot(e: &FakeEmbedder, token: &str) -> (usize, i64) {
        let mut counts = vec![0_i64; e.dim];
        e.add_token(&mut counts, token, 1);
        let bucket = counts.iter().position(|&c| c != 0).unwrap();
        (bucket, counts[bucket])
    }

    fn words() -> Vec<String> {
        (0..2000).map(|i| format!("word{i}x")).collect()
    }

    #[test]
    fn counts_are_exact_and_order_invariant() {
        // Counts an f32 accumulator cannot represent: 2^24 + 1 rounds back to 2^24, so
        // with f32 counts the order below would matter (M1-triage m6).
        let e = fake(2);
        let words = words();
        let plus = words.iter().find(|w| slot(&e, w) == (0, 1)).unwrap();
        let minus = words.iter().find(|w| slot(&e, w) == (0, -1)).unwrap();
        let big = 1_i64 << 24;

        let mut forward = vec![0_i64; 2];
        e.add_token(&mut forward, plus, big);
        e.add_token(&mut forward, plus, 1);
        e.add_token(&mut forward, minus, 1);
        let mut backward = vec![0_i64; 2];
        e.add_token(&mut backward, plus, 1);
        e.add_token(&mut backward, minus, 1);
        e.add_token(&mut backward, plus, big);
        assert_eq!(forward, [big, 0]);
        assert_eq!(backward, forward);
        assert_eq!(counts_to_vector(&forward), counts_to_vector(&backward));
        // The f32 conversion happens once, at the end.
        assert_eq!(counts_to_vector(&[big + 1, -3]), [16_777_216.0, -3.0]);
    }

    #[test]
    fn embed_counts_signs_per_bucket() {
        // Through the real `embed` path: two tokens of opposite sign in one bucket
        // cancel whatever their order, and a repeated token counts each time.
        let e = fake(4);
        let words = words();
        let plus = words.iter().find(|w| slot(&e, w) == (1, 1)).unwrap();
        let minus = words.iter().find(|w| slot(&e, w) == (1, -1)).unwrap();
        let other = words.iter().find(|w| slot(&e, w).0 == 2).unwrap();
        let alone = e.embed_one(other).unwrap();
        for text in [
            format!("{plus} {minus} {other}"),
            format!("{minus} {other} {plus}"),
        ] {
            assert_eq!(e.embed_one(&text).unwrap(), alone, "{text}");
        }
        let text = format!("{plus} {plus} {minus} {plus} {other}");
        let v = e.embed(&[text.as_str()]).unwrap();
        let c = 1.0 / 5.0_f32.sqrt();
        let sign = if slot(&e, other).1 > 0 { 1.0 } else { -1.0 };
        assert_eq!(v[0].as_slice()[0], 0.0);
        assert!((v[0].as_slice()[1] - 2.0 * c).abs() < 1e-6, "{:?}", v[0]);
        assert!((v[0].as_slice()[2] - sign * c).abs() < 1e-6, "{:?}", v[0]);
        // Everything cancelling falls back to the empty-text vector.
        assert_eq!(
            e.embed_one(&format!("{minus} {plus}")).unwrap(),
            e.embed_one("").unwrap()
        );
    }

    #[test]
    fn embed_counts_past_f32_integer_range() {
        // Through `embed`, more than 2^24 hits on one bucket: an f32 accumulator
        // stops at 2^24, exact counts reach 2^24 + 2^20 (M1-triage m6). Single-char
        // tokens keep the text at about 36 MB.
        let e = fake(2);
        let chars: Vec<String> = ('a'..='z').chain('0'..='9').map(String::from).collect();
        let many = chars.iter().find(|w| slot(&e, w).0 == 0).unwrap();
        let once = chars.iter().find(|w| slot(&e, w).0 == 1).unwrap();
        let n = (1_usize << 24) + (1 << 20);
        let mut text = format!("{many} ").repeat(n);
        text.push_str(once);
        let got = e.embed(&[text.as_str()]).unwrap();
        let sign = |w: &str| if slot(&e, w).1 > 0 { 1.0 } else { -1.0 };
        let big = sign(many) * (16_777_216.0 + 1_048_576.0);
        let want = Embedding::new(vec![big, sign(once)]).unwrap();
        assert_eq!(got[0], want);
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

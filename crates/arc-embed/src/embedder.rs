//! The [`Embedder`] trait and the unit-length [`Embedding`] vector type.
//!
//! Paper §2.1: each memory layer is "backed by a CPU-powered vector store using a
//! small semantic embedding model"; §3.4 names EmbeddingGemma (768-d). The paper does
//! not fix normalisation or the index metric. Decision D10 (`docs/ARCHITECTURE.md`):
//! embedders return L2-normalised vectors, so similarity is cosine = inner product.

use std::sync::Arc;

/// Errors produced while building embeddings or running an embedder.
///
/// Messages never include the embedded text (it may be user data); only lengths
/// and counts.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EmbedError {
    /// The input vector had no components.
    #[error("embedding vector is empty")]
    EmptyVector,
    /// The input vector contained NaN or an infinity.
    #[error("embedding vector contains a non-finite component")]
    NonFinite,
    /// The input vector had zero L2 norm and cannot be normalised.
    #[error("embedding vector has zero norm")]
    ZeroNorm,
    /// A vector that must already be unit length ([`Embedding::from_unit`]) is not: its self-dot
    /// is outside `1 ± `[`UNIT_TOLERANCE`] (D49, D63 e).
    #[error("embedding vector is not unit length (self-dot {self_dot})")]
    NotUnit {
        /// The self-dot (sum of squares, accumulated in f64).
        self_dot: f64,
    },
    /// Two vectors (or a vector and an embedder) disagree on dimension.
    #[error("dimension mismatch: expected {expected}, got {got}")]
    DimensionMismatch {
        /// The dimension that was required.
        expected: usize,
        /// The dimension that was supplied.
        got: usize,
    },
    /// An embedder was configured with an unsupported dimension.
    #[error("invalid embedding dimension {0}")]
    InvalidDimension(usize),
    /// An embedder returned a different number of outputs than it was given inputs.
    #[error("embedder returned {got} outputs for {expected} inputs")]
    BadOutputCount {
        /// The number of inputs, which is the required number of outputs.
        expected: usize,
        /// The number of outputs actually returned.
        got: usize,
    },
    /// The embedding backend (e.g. the candle forward pass) failed.
    ///
    /// The display message is fixed; the cause is kept as the error [`source`].
    /// Implementors must not put input text (which may be user data) into the source
    /// error or its message; lengths and counts are fine.
    ///
    /// [`source`]: std::error::Error::source
    #[error("embedding backend error")]
    Backend(#[source] Box<dyn std::error::Error + Send + Sync + 'static>),
    /// A file of a model directory was refused before anything in it was parsed (D3 notes,
    /// D33 notes, D59): not pinned, not matching its pin, missing, not a regular file, too
    /// large, or an entry that does not belong in the directory.
    #[error("model file {file:?}: {problem}")]
    ModelFile {
        /// The file (or directory entry) name inside the model directory.
        file: String,
        /// What is wrong with it.
        problem: ModelFileProblem,
    },
    /// A verified model file describes something the backend does not implement (an
    /// architecture value, tensor name, shape or dtype it does not support), D59.
    #[error("model file {file:?} is not supported: {reason}")]
    UnsupportedModel {
        /// The file inside the model directory.
        file: String,
        /// What is not supported.
        reason: String,
    },
    /// A recorded embedding could not be replayed or recorded (D63 e, f).
    #[error(transparent)]
    Record(#[from] crate::recorded::RecordError),
}

/// Why a model-directory file was refused ([`EmbedError::ModelFile`]).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ModelFileProblem {
    /// The configuration pins no SHA-256 for a file the backend reads.
    #[error("no pinned SHA-256")]
    MissingPin,
    /// The file's SHA-256 is not the pinned one.
    #[error("checksum mismatch: expected {expected}, got {got}")]
    DigestMismatch {
        /// The pinned digest.
        expected: String,
        /// The digest of the bytes read.
        got: String,
    },
    /// A regular file in the directory that is not pinned (`*.part` files are ignored).
    #[error("unpinned file: pin it or remove it")]
    Unpinned,
    /// A subdirectory, symlink, FIFO, socket or device in the directory under a name the
    /// backend does not read.
    #[error("unexpected directory entry (not a regular file)")]
    UnexpectedEntry,
    /// The file does not exist.
    #[error("missing")]
    Missing,
    /// The file is a symlink (model files are opened with `O_NOFOLLOW`).
    #[error("is a symlink")]
    Symlink,
    /// The file is not a regular file (FIFO, directory, device), seen through the open handle.
    #[error("not a regular file")]
    NotRegular,
    /// The file has more than one hard link (record files only, D63 e: a hard link could make
    /// a record name read some other file of the same file system).
    #[error("has {links} hard links, expected 1")]
    HardLinked {
        /// The link count seen through the open handle.
        links: u64,
    },
    /// The file is larger than the cap.
    #[error("{size} bytes exceeds the cap of {max} bytes")]
    TooLarge {
        /// The size seen (declared length, or the bytes read up to the cap + 1).
        size: u64,
        /// The cap.
        max: u64,
    },
    /// Opening, inspecting or reading the file failed.
    #[error("cannot read: {0}")]
    Io(String),
}

impl EmbedError {
    /// An [`EmbedError::Backend`] whose source is a plain message.
    ///
    /// The message must not contain input text.
    pub fn backend(message: impl Into<String>) -> Self {
        Self::Backend(message.into().into())
    }
}

/// How far a vector's self-dot may be from 1 for [`Embedding::from_unit`]: D49's score tolerance,
/// `4 × f32::EPSILON`. Every vector [`Embedding::new`] returns meets it (normalised in f64, then
/// each component rounded once to f32).
pub const UNIT_TOLERANCE: f64 = 4.0 * f32::EPSILON as f64;

/// A non-empty, finite, L2-normalised embedding vector (D10).
///
/// Because every `Embedding` has unit length, [`Embedding::dot`] is the cosine
/// similarity.
///
/// The components are immutable and shared: a clone (and so a clone of an index or registry
/// holding it) copies a pointer, not the vector.
#[derive(Debug, Clone, PartialEq)]
pub struct Embedding(Arc<[f32]>);

impl Embedding {
    /// Normalises `values` to unit L2 length.
    ///
    /// # Errors
    /// [`EmbedError::EmptyVector`] if `values` is empty, [`EmbedError::NonFinite`] if
    /// any component is NaN or infinite, [`EmbedError::ZeroNorm`] if the norm is zero.
    pub fn new(values: Vec<f32>) -> Result<Self, EmbedError> {
        if values.is_empty() {
            return Err(EmbedError::EmptyVector);
        }
        if values.iter().any(|x| !x.is_finite()) {
            return Err(EmbedError::NonFinite);
        }
        // Accumulate in f64 so very large or very small components neither overflow
        // nor underflow before normalisation.
        let norm = values
            .iter()
            .map(|&x| f64::from(x) * f64::from(x))
            .sum::<f64>()
            .sqrt();
        if norm == 0.0 || !norm.is_finite() {
            return Err(EmbedError::ZeroNorm);
        }
        // `vec::IntoIter` + `map` is `TrustedLen`, so the shared buffer is allocated once, at its
        // final size.
        #[allow(clippy::cast_possible_truncation)] // unit-range values fit in f32
        let unit: Arc<[f32]> = values
            .into_iter()
            .map(|x| (f64::from(x) / norm) as f32)
            .collect();
        Ok(Self(unit))
    }

    /// Takes `values` as they are, bit for bit, if they already form a unit vector: non-empty,
    /// every component finite, and the self-dot (accumulated in f64) within [`UNIT_TOLERANCE`] of
    /// one. No second normalisation, so a recorded vector replays with exactly its recorded bits
    /// (D63 e).
    ///
    /// # Errors
    /// [`EmbedError::EmptyVector`], [`EmbedError::NonFinite`], or [`EmbedError::NotUnit`].
    pub fn from_unit(values: Vec<f32>) -> Result<Self, EmbedError> {
        if values.is_empty() {
            return Err(EmbedError::EmptyVector);
        }
        if values.iter().any(|x| !x.is_finite()) {
            return Err(EmbedError::NonFinite);
        }
        let self_dot: f64 = values.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
        if (self_dot - 1.0).abs() > UNIT_TOLERANCE {
            return Err(EmbedError::NotUnit { self_dot });
        }
        Ok(Self(values.into()))
    }

    /// The components of the vector.
    pub fn as_slice(&self) -> &[f32] {
        &self.0
    }

    /// The number of components.
    pub fn dim(&self) -> usize {
        self.0.len()
    }

    /// Cosine similarity with `other` (the inner product, since both are unit length).
    ///
    /// The result is clamped to `[-1, 1]` to absorb f32 rounding (without it,
    /// `a.dot(&a)` can come out as `1.0000001`).
    ///
    /// # Errors
    /// [`EmbedError::DimensionMismatch`] if the dimensions differ.
    pub fn dot(&self, other: &Embedding) -> Result<f32, EmbedError> {
        if self.dim() != other.dim() {
            return Err(EmbedError::DimensionMismatch {
                expected: self.dim(),
                got: other.dim(),
            });
        }
        // Eight independent accumulators over fixed-size chunks so the loop vectorises.
        let (lhs, lhs_tail) = self.0.as_chunks::<8>();
        let (rhs, rhs_tail) = other.0.as_chunks::<8>();
        let tail: f32 = lhs_tail.iter().zip(rhs_tail).map(|(x, y)| x * y).sum();
        let mut acc = [0.0_f32; 8];
        for (chunk_l, chunk_r) in lhs.iter().zip(rhs) {
            for ((slot, x), y) in acc.iter_mut().zip(chunk_l).zip(chunk_r) {
                *slot += x * y;
            }
        }
        Ok((acc.iter().sum::<f32>() + tail).clamp(-1.0, 1.0))
    }
}

/// Maps texts to [`Embedding`]s (paper §2.1, §3.4; D10).
///
/// Object-safe: higher layers hold it as `Arc<dyn Embedder>`.
///
/// `embed` is synchronous and CPU-bound (D10). Async callers (M2/M5) must not call it
/// directly on an async executor thread; run it via `tokio::task::spawn_blocking` (or
/// an equivalent blocking-pool hand-off).
pub trait Embedder: Send + Sync + std::fmt::Debug {
    /// Dimension of every embedding this embedder returns.
    fn dim(&self) -> usize;

    /// Embeds a batch of texts: one output per input, in the same order.
    ///
    /// Empty input gives empty output. Every output must have length
    /// [`Embedder::dim`]; the vector index re-checks this on insert.
    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError>;

    /// Embeds a single text.
    ///
    /// # Errors
    /// Whatever [`Embedder::embed`] returns, or [`EmbedError::BadOutputCount`] if it
    /// did not return exactly one output.
    fn embed_one(&self, text: &str) -> Result<Embedding, EmbedError> {
        let mut out = self.embed(&[text])?;
        let got = out.len();
        match out.pop() {
            Some(e) if got == 1 => Ok(e),
            _ => Err(EmbedError::BadOutputCount { expected: 1, got }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Tolerance of the unit-norm invariant.
    const NORM_TOLERANCE: f32 = 1e-4;

    fn norm(v: &[f32]) -> f32 {
        v.iter().map(|x| x * x).sum::<f32>().sqrt()
    }

    #[test]
    fn new_normalises_to_unit_length() {
        let e = Embedding::new(vec![3.0, 4.0]).unwrap();
        assert_eq!(e.dim(), 2);
        assert!((norm(e.as_slice()) - 1.0).abs() < NORM_TOLERANCE);
        assert!((e.as_slice()[0] - 0.6).abs() < 1e-6);
        assert!((e.as_slice()[1] - 0.8).abs() < 1e-6);

        // Already-unit and tiny-magnitude inputs also end up unit length.
        let tiny = Embedding::new(vec![1e-20, -2e-20, 3e-20]).unwrap();
        assert!((norm(tiny.as_slice()) - 1.0).abs() < NORM_TOLERANCE);
        let big = Embedding::new(vec![1e20, 1e20]).unwrap();
        assert!((norm(big.as_slice()) - 1.0).abs() < NORM_TOLERANCE);
        assert!(big.as_slice().iter().all(|x| x.is_finite()));
    }

    #[test]
    fn clone_shares_components() {
        let e = Embedding::new(vec![3.0, 4.0, 12.0]).unwrap();
        let copy = e.clone();
        assert_eq!(copy, e);
        assert!(
            std::ptr::eq(copy.as_slice().as_ptr(), e.as_slice().as_ptr()),
            "a clone must share the component buffer"
        );
        // Equal contents built separately compare equal but are not shared.
        let other = Embedding::new(vec![3.0, 4.0, 12.0]).unwrap();
        assert_eq!(other, e);
        assert!(!std::ptr::eq(
            other.as_slice().as_ptr(),
            e.as_slice().as_ptr()
        ));
    }

    #[test]
    fn new_rejects_empty_nonfinite_and_zero() {
        assert!(matches!(
            Embedding::new(vec![]),
            Err(EmbedError::EmptyVector)
        ));
        assert!(matches!(
            Embedding::new(vec![1.0, f32::NAN]),
            Err(EmbedError::NonFinite)
        ));
        assert!(matches!(
            Embedding::new(vec![f32::INFINITY, 1.0]),
            Err(EmbedError::NonFinite)
        ));
        assert!(matches!(
            Embedding::new(vec![1.0, f32::NAN, 1.0]),
            Err(EmbedError::NonFinite)
        ));
        assert!(matches!(
            Embedding::new(vec![f32::NEG_INFINITY]),
            Err(EmbedError::NonFinite)
        ));
        assert!(matches!(
            Embedding::new(vec![0.0, 0.0, -0.0]),
            Err(EmbedError::ZeroNorm)
        ));
    }

    #[test]
    fn dot_is_cosine_and_checks_dims() {
        let a = Embedding::new(vec![1.0, 0.0]).unwrap();
        let b = Embedding::new(vec![0.0, 2.0]).unwrap();
        let c = Embedding::new(vec![5.0, 5.0]).unwrap();
        assert!((a.dot(&a).unwrap() - 1.0).abs() < 1e-6);
        assert!(a.dot(&b).unwrap().abs() < 1e-6);
        assert!((a.dot(&c).unwrap() - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        let neg = Embedding::new(vec![-1.0, 0.0]).unwrap();
        assert!((a.dot(&neg).unwrap() + 1.0).abs() < 1e-6);
        // Agrees with the crate-level cosine helper on unnormalised inputs.
        let (raw_x, raw_y) = (vec![0.3, -1.2, 4.0], vec![2.0, 0.5, -1.0]);
        let expected = crate::cosine_similarity(&raw_x, &raw_y).unwrap();
        let got = Embedding::new(raw_x)
            .unwrap()
            .dot(&Embedding::new(raw_y).unwrap());
        assert!((got.unwrap() - expected).abs() < 1e-5);

        let d3 = Embedding::new(vec![1.0, 1.0, 1.0]).unwrap();
        assert!(matches!(
            a.dot(&d3),
            Err(EmbedError::DimensionMismatch {
                expected: 2,
                got: 3
            })
        ));
    }

    #[derive(Debug)]
    struct Constant;

    impl Embedder for Constant {
        fn dim(&self) -> usize {
            2
        }
        fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            texts
                .iter()
                .map(|t| Embedding::new(vec![1.0, f32::from(u16::try_from(t.len()).unwrap())]))
                .collect()
        }
    }

    #[test]
    fn dyn_embedder_is_send_sync() {
        fn assert_send_sync<T: Send + Sync + ?Sized>() {}
        assert_send_sync::<dyn Embedder>();
        assert_send_sync::<Arc<dyn Embedder>>();

        let e: Arc<dyn Embedder> = Arc::new(Constant);
        let one = e.embed_one("abc").unwrap();
        assert_eq!(one, e.embed(&["abc"]).unwrap().remove(0));
        assert_eq!(one.dim(), e.dim());
    }

    #[test]
    fn dot_never_exceeds_one_and_matches_scalar_reference() {
        let vectors: [Vec<f32>; 5] = [
            vec![0.1; 3],
            vec![1.0 / 3.0; 9],
            (1..=19_u8).map(|i| f32::from(i).sin()).collect(),
            (1..=768_u16).map(|i| f32::from(i % 97) - 48.5).collect(),
            vec![1e-3, 7.0, -2.5, 0.25, 1e3, -9.75, 0.1, 3.3, 8.0, -0.01],
        ];
        for raw in &vectors {
            let e = Embedding::new(raw.clone()).unwrap();
            let self_dot = e.dot(&e).unwrap();
            assert!(self_dot <= 1.0, "dim {}: {self_dot}", e.dim());
            assert!(self_dot > 1.0 - 1e-5, "dim {}: {self_dot}", e.dim());

            // The chunked loop, including the non-multiple-of-8 tail, agrees with a
            // plain f64 dot product.
            let reversed: Vec<f32> = raw.iter().rev().copied().collect();
            let other = Embedding::new(reversed).unwrap();
            let reference: f64 = e
                .as_slice()
                .iter()
                .zip(other.as_slice())
                .map(|(x, y)| f64::from(*x) * f64::from(*y))
                .sum();
            let got = f64::from(e.dot(&other).unwrap());
            assert!((got - reference).abs() < 1e-5, "{got} vs {reference}");
        }
    }

    #[derive(Debug)]
    struct BadCount(usize);

    impl Embedder for BadCount {
        fn dim(&self) -> usize {
            1
        }
        fn embed(&self, _texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            (0..self.0).map(|_| Embedding::new(vec![1.0])).collect()
        }
    }

    #[test]
    fn embed_one_rejects_wrong_output_count() {
        for count in [0, 2] {
            let err = BadCount(count).embed_one("secret user text").unwrap_err();
            assert!(
                matches!(err, EmbedError::BadOutputCount { expected: 1, got } if got == count),
                "{err:?}"
            );
            assert!(!err.to_string().contains("secret"));
        }
        assert!(BadCount(1).embed_one("x").is_ok());
    }

    #[test]
    fn backend_error_keeps_source_with_fixed_message() {
        use std::error::Error as _;
        let err = EmbedError::backend("forward pass failed: 3 inputs");
        assert_eq!(err.to_string(), "embedding backend error");
        assert_eq!(
            err.source().unwrap().to_string(),
            "forward pass failed: 3 inputs"
        );

        let wrapped = EmbedError::Backend(Box::new(std::io::Error::other("model missing")));
        assert_eq!(wrapped.source().unwrap().to_string(), "model missing");
    }

    /// D63 e: `from_unit` keeps the bits of every vector `new` returns (many dims and shapes),
    /// so every genuine output meets the self-dot bound.
    #[test]
    fn from_unit_keeps_bits_of_genuine_outputs() {
        let mut seed = 0x9e37_79b9_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            f32::from(u16::try_from(seed >> 16).unwrap()) / 65_536.0 - 0.5
        };
        for dim in [1, 2, 3, 128, 256, 512, 768, 1000] {
            for scale in [1e-20_f32, 1e-3, 1.0, 7.5, 1e20] {
                let raw: Vec<f32> = (0..dim).map(|_| next() * scale).collect();
                let Ok(e) = Embedding::new(raw) else { continue };
                let kept = Embedding::from_unit(e.as_slice().to_vec()).unwrap();
                let bits =
                    |v: &Embedding| v.as_slice().iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                assert_eq!(bits(&kept), bits(&e), "dim {dim}");
            }
        }
    }

    /// D63 e: the self-dot bound is `1 ± 4 × f32::EPSILON`, both sides, exactly.
    #[test]
    fn from_unit_bound_is_four_epsilon() {
        let eps = f32::EPSILON;
        let half = eps / 2.0; // the f32 spacing just below 1
        let accepted = [1.0, 1.0 + eps, 1.0 - 2.0 * half, 1.0 - 4.0 * half];
        for a in accepted {
            assert!(Embedding::from_unit(vec![a]).is_ok(), "{a:e}");
        }
        // A self-dot of exactly 1 + 4ε (exact in f64) is inside.
        let c = 2.0_f32.powi(-11); // c² = 2⁻²² = ε/2
        assert!(Embedding::from_unit(vec![1.0, c, c]).is_ok());
        // (1 + 2ε)² = 1 + 4ε + 4ε² and (1 - 5ε/2)² ≈ 1 - 5ε: just outside on each side.
        for a in [1.0 + 2.0 * eps, 1.0 - 5.0 * half, 1.0 - 8.0 * half] {
            assert!(
                matches!(
                    Embedding::from_unit(vec![a]),
                    Err(EmbedError::NotUnit { .. })
                ),
                "{a:e}"
            );
        }
        // A 128-d unit vector scaled to norm 0.9995 (self-dot ≈ 0.999).
        let unit = Embedding::new((1..=128_u8).map(f32::from).collect()).unwrap();
        let scaled: Vec<f32> = unit.as_slice().iter().map(|x| x * 0.9995).collect();
        assert!(matches!(
            Embedding::from_unit(scaled),
            Err(EmbedError::NotUnit { self_dot }) if (self_dot - 0.999).abs() < 1e-4
        ));
        assert!(matches!(
            Embedding::from_unit(vec![]),
            Err(EmbedError::EmptyVector)
        ));
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(matches!(
                Embedding::from_unit(vec![bad, 0.0]),
                Err(EmbedError::NonFinite)
            ));
        }
        // Bits are kept: a unit vector whose components `new` would round differently.
        let v = vec![0.6_f32, 0.8];
        assert_eq!(Embedding::from_unit(v.clone()).unwrap().as_slice(), &v[..]);
    }
}

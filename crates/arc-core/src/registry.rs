//! Vector-indexed registries from natural-language descriptions to items.
//!
//! Paper §2: an ARC is "a set of semantic functions combined with a many-to-one map of
//! problem instances to the natural language descriptions". §2.1: `do` dispatches to
//! the callee found by semantic search over the function registry. §2.2.1 Phase 5: the
//! builder searches the registry for semantically equivalent functions (top-k).
//! §2.2.2 IS1: the best entry-point match must exceed a configurable threshold.
//!
//! The paper leaves duplicates, ties and the threshold value unspecified; Decision D13
//! (`docs/ARCHITECTURE.md`) fixes them: exact duplicate descriptions are rejected,
//! many descriptions may map to one item, `resolve` returns the best match scoring
//! at least a per-registry `min_score` (by the shared rule [`crate::meets_threshold`],
//! inclusive with a small f32 tolerance, D49 b), ties go to the earlier registration, and
//! top-k `search` ignores the threshold.

use std::fmt;
use std::sync::Arc;

use arc_embed::{EmbedError, Embedder, FlatIndex, Hit};

/// Errors from [`DescriptionRegistry`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RegistryError {
    /// The exact description is already registered (D13: no silent overwrite).
    #[error("description already registered: {description:?}")]
    Duplicate {
        /// The rejected description.
        description: String,
    },
    /// `min_score` is NaN or outside the cosine range `[-1, 1]`.
    #[error("registry min_score must be a cosine score in [-1, 1], got {min_score}")]
    InvalidThreshold {
        /// The rejected threshold.
        min_score: f32,
    },
    /// The embedder or the vector index failed.
    #[error(transparent)]
    Embed(#[from] EmbedError),
}

/// One registry match: the matched description, its item and the cosine score.
#[derive(Debug)]
pub struct Resolved<'a, T> {
    /// The registered description that matched.
    pub description: &'a str,
    /// The item registered under `description`.
    pub item: &'a T,
    /// Cosine similarity between the query and `description`, in `[-1, 1]` (D10).
    pub score: f32,
}

// Manual impls: `Resolved` only holds references, so it is `Copy` for every `T`, which
// `#[derive]` would restrict to `T: Copy`.
impl<T> Clone for Resolved<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Resolved<'_, T> {}

/// A map from natural-language descriptions to items, searchable by meaning.
///
/// Backs the function registry (§2.1 `do`; §2.2.1 Phase 5 reuse check) and, later,
/// the entry-point registry (§2.2.2 IS1). Semantics follow D13:
///
/// - [`register`](Self::register) rejects an exact duplicate description; distinct
///   descriptions may map to equal items (the many-to-one map of §2).
/// - [`resolve`](Self::resolve) returns the best match whose score is at least
///   [`min_score`](Self::min_score); equal scores go to the earlier registration.
/// - [`search`](Self::search) returns the top `k` matches with no threshold.
///
/// Only descriptions are embedded, once each at registration, with the shared
/// embedder (held as `Arc<dyn Embedder>`, as `Context` does).
///
/// ```
/// use std::sync::Arc;
/// use arc_core::DescriptionRegistry;
/// use arc_embed::FakeEmbedder;
///
/// let mut functions = DescriptionRegistry::new(Arc::new(FakeEmbedder::new(256)?), 0.3)?;
/// functions.register("compute the area of a rectangle", "area_fn")?;
/// functions.register("count the apples in a basket", "apples_fn")?;
///
/// let hit = functions.resolve("rectangle area")?.expect("close enough");
/// assert_eq!(*hit.item, "area_fn");
/// assert!(functions.resolve("zebra xylophone")?.is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
/// `Clone` shares the stored embeddings: a clone re-embeds nothing, and registering on it
/// leaves the original unchanged (copy-on-write registration, D41 e).
#[derive(Clone)]
pub struct DescriptionRegistry<T> {
    embedder: Arc<dyn Embedder>,
    min_score: f32,
    /// The single source of truth: each key is a `(description, item)` entry, kept in
    /// registration order.
    index: FlatIndex<(String, T)>,
}

impl<T> fmt::Debug for DescriptionRegistry<T> {
    /// Shows the descriptions but not the items, so `T` need not be `Debug`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DescriptionRegistry")
            .field("embedder", &self.embedder)
            .field("min_score", &self.min_score)
            .field(
                "descriptions",
                &self.iter().map(|(d, _)| d).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl<T> DescriptionRegistry<T> {
    /// Creates an empty registry.
    ///
    /// `min_score` is the inclusive cosine threshold for [`resolve`](Self::resolve)
    /// (§2.2.2 IS1; D13), applied with [`meets_threshold`](crate::meets_threshold)
    /// (D49 b). It is per registry because the function and entry-point
    /// registries may need different calibration.
    ///
    /// # Errors
    /// [`RegistryError::InvalidThreshold`] if `min_score` is NaN or outside `[-1, 1]`
    /// (such a threshold would make every `resolve` miss, or always match).
    pub fn new(embedder: Arc<dyn Embedder>, min_score: f32) -> Result<Self, RegistryError> {
        if !(-1.0..=1.0).contains(&min_score) {
            return Err(RegistryError::InvalidThreshold { min_score });
        }
        let index = FlatIndex::new(embedder.dim());
        Ok(Self {
            embedder,
            min_score,
            index,
        })
    }

    /// Registers `item` under `description`, embedding the description once.
    ///
    /// Distinct descriptions may map to equal items (§2's many-to-one map).
    ///
    /// # Errors
    /// - [`RegistryError::Duplicate`] if `description` is already registered, checked
    ///   by exact string equality before embedding (D13).
    /// - [`RegistryError::Embed`] if embedding fails or returns the wrong dimension.
    ///
    /// On error the registry is unchanged.
    ///
    /// # Blocking
    /// Calls the synchronous, CPU-bound embedder (D10). Async callers should run it
    /// via `tokio::task::spawn_blocking`.
    pub fn register(
        &mut self,
        description: impl Into<String>,
        item: T,
    ) -> Result<(), RegistryError> {
        let description = description.into();
        if self.get_exact(&description).is_some() {
            return Err(RegistryError::Duplicate { description });
        }
        let embedding = self.embedder.embed_one(&description)?;
        self.index.insert((description, item), embedding)?;
        Ok(())
    }

    /// The best match for `query` if its score meets
    /// [`min_score`](Self::min_score) by [`meets_threshold`](crate::meets_threshold)
    /// (inclusive, within [`SCORE_TOLERANCE`](crate::SCORE_TOLERANCE); D49 b), else
    /// `None` (§2.1 `do` dispatch; §2.2.2 IS1;
    /// D13).
    ///
    /// Equal scores resolve to the earlier registration. Embeds `query` once; an empty
    /// registry returns `None` without embedding.
    ///
    /// # Errors
    /// [`RegistryError::Embed`] if embedding the query fails.
    ///
    /// # Blocking
    /// Calls the synchronous, CPU-bound embedder (D10). Async callers should run it
    /// via `tokio::task::spawn_blocking`.
    pub fn resolve(&self, query: &str) -> Result<Option<Resolved<'_, T>>, RegistryError> {
        if self.is_empty() {
            return Ok(None);
        }
        let query = self.embedder.embed_one(query)?;
        Ok(self
            .index
            .best(&query)?
            .filter(|hit| crate::score::meets_threshold(hit.score, self.min_score))
            .map(Self::resolved))
    }

    /// The `min(k, len)` closest matches for `query` by descending score, ignoring
    /// the threshold (§2.2.1 Phase 5 reuse check; D13).
    ///
    /// Equal scores are ordered by registration. Embeds `query` once; an empty
    /// registry or `k == 0` returns an empty list without embedding.
    ///
    /// # Errors
    /// [`RegistryError::Embed`] if embedding the query fails.
    ///
    /// # Blocking
    /// Calls the synchronous, CPU-bound embedder (D10). Async callers should run it
    /// via `tokio::task::spawn_blocking`.
    pub fn search(&self, query: &str, k: usize) -> Result<Vec<Resolved<'_, T>>, RegistryError> {
        if k == 0 || self.is_empty() {
            return Ok(Vec::new());
        }
        let query = self.embedder.embed_one(query)?;
        Ok(self
            .index
            .search(&query, k)?
            .into_iter()
            .map(Self::resolved)
            .collect())
    }

    /// The item registered under exactly `description`, without embedding anything.
    ///
    /// An O(n) scan; embedding a description costs far more than this below ~10^4
    /// entries.
    pub fn get_exact(&self, description: &str) -> Option<&T> {
        self.iter()
            .find_map(|(d, item)| (d == description).then_some(item))
    }

    /// The number of registered descriptions.
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Whether nothing is registered.
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// The `(description, item)` pairs in registration order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &T)> {
        self.index.iter().map(|((d, item), _)| (d.as_str(), item))
    }

    /// The inclusive score threshold [`resolve`](Self::resolve) applies (D13), within
    /// [`SCORE_TOLERANCE`](crate::SCORE_TOLERANCE) (D49 b).
    pub fn min_score(&self) -> f32 {
        self.min_score
    }

    fn resolved(hit: Hit<'_, (String, T)>) -> Resolved<'_, T> {
        let (description, item) = hit.key;
        Resolved {
            description,
            item,
            score: hit.score,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use arc_embed::{EmbedError, Embedder, Embedding, FakeEmbedder};

    use super::*;

    const DIM: usize = 256;

    fn fake() -> Arc<dyn Embedder> {
        Arc::new(FakeEmbedder::new(DIM).unwrap())
    }

    fn registry<T>(embedder: Arc<dyn Embedder>, min_score: f32) -> DescriptionRegistry<T> {
        DescriptionRegistry::new(embedder, min_score).unwrap()
    }

    /// Wraps `FakeEmbedder`, counts `embed` calls and embedded texts, and fails every
    /// call after the first `ok_calls`.
    #[derive(Debug)]
    struct Counting {
        inner: FakeEmbedder,
        calls: AtomicUsize,
        texts: AtomicUsize,
        ok_calls: usize,
    }

    impl Counting {
        fn new() -> Arc<Self> {
            Self::failing_after(usize::MAX)
        }

        fn failing_after(ok_calls: usize) -> Arc<Self> {
            Arc::new(Self {
                inner: FakeEmbedder::new(DIM).unwrap(),
                calls: AtomicUsize::new(0),
                texts: AtomicUsize::new(0),
                ok_calls,
            })
        }

        fn counts(&self) -> (usize, usize) {
            (
                self.calls.load(Ordering::SeqCst),
                self.texts.load(Ordering::SeqCst),
            )
        }
    }

    impl Embedder for Counting {
        fn dim(&self) -> usize {
            self.inner.dim()
        }

        fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            let before = self.calls.fetch_add(1, Ordering::SeqCst);
            self.texts.fetch_add(texts.len(), Ordering::SeqCst);
            if before >= self.ok_calls {
                return Err(EmbedError::backend("boom"));
            }
            self.inner.embed(texts)
        }
    }

    /// Always fails, to check that a failed `register` leaves the registry unchanged.
    #[derive(Debug)]
    struct Failing;

    impl Embedder for Failing {
        fn dim(&self) -> usize {
            DIM
        }

        fn embed(&self, _texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            Err(EmbedError::backend("boom"))
        }
    }

    /// Claims `DIM` but returns 3-d vectors, so the index rejects every insert.
    #[derive(Debug)]
    struct BadDim;

    impl Embedder for BadDim {
        fn dim(&self) -> usize {
            DIM
        }

        fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            texts
                .iter()
                .map(|_| Embedding::new(vec![1.0, 0.0, 0.0]))
                .collect()
        }
    }

    fn sample(min_score: f32) -> DescriptionRegistry<&'static str> {
        let mut r = registry(fake(), min_score);
        r.register("compute the area of a rectangle", "area")
            .unwrap();
        r.register("count the apples in a basket", "apples")
            .unwrap();
        r.register("convert celsius temperature to fahrenheit", "temp")
            .unwrap();
        r
    }

    /// A clone shares the embeddings (nothing re-embedded or copied) and is independent of the
    /// original.
    #[test]
    fn clone_reuses_embeddings_and_is_independent() {
        let embedder = Counting::new();
        let mut original = registry(embedder.clone(), 0.0);
        original
            .register("compute the area of a rectangle", 1)
            .unwrap();
        let before = embedder.counts();
        let mut copy = original.clone();
        assert_eq!(embedder.counts(), before, "cloning embeds nothing");
        let buffers = |r: &DescriptionRegistry<i32>| -> Vec<*const f32> {
            r.index.iter().map(|(_, e)| e.as_slice().as_ptr()).collect()
        };
        assert_eq!(buffers(&copy), buffers(&original), "vectors are shared");
        copy.register("count the apples in a basket", 2).unwrap();
        assert_eq!((original.len(), copy.len()), (1, 2));
        assert!(original.get_exact("count the apples in a basket").is_none());
        assert_eq!(copy.get_exact("compute the area of a rectangle"), Some(&1));
        let hit = copy.resolve("rectangle area").unwrap().unwrap();
        assert_eq!(*hit.item, 1);
    }

    #[test]
    fn resolve_finds_closest_above_threshold() {
        let r = sample(0.3);
        let hit = r.resolve("rectangle area").unwrap().expect("a match");
        assert_eq!(*hit.item, "area");
        assert_eq!(hit.description, "compute the area of a rectangle");
        assert!(hit.score >= 0.3 && hit.score <= 1.0 + 1e-6);

        let hit = r
            .resolve("count apples in basket")
            .unwrap()
            .expect("a match");
        assert_eq!(*hit.item, "apples");

        let hit = r
            .resolve("fahrenheit from celsius")
            .unwrap()
            .expect("a match");
        assert_eq!(*hit.item, "temp");
    }

    #[test]
    fn resolve_below_threshold_or_empty_is_none() {
        let empty: DescriptionRegistry<u8> = registry(fake(), 0.0);
        assert!(empty.resolve("anything").unwrap().is_none());

        // No shared tokens: the best score is far below 0.5.
        let r = sample(0.5);
        assert!(r.resolve("zebra xylophone quantum").unwrap().is_none());

        // The threshold is inclusive: exactly the best score matches, a threshold
        // 1e-4 above it does not (D49 tolerance is far smaller).
        let query = "rectangle area";
        let best = sample(0.0).search(query, 1).unwrap()[0].score;
        assert!(best > 0.0 && best < 1.0);
        assert_eq!(*sample(best).resolve(query).unwrap().unwrap().item, "area");
        assert!(sample(best + 1e-4).resolve(query).unwrap().is_none());
    }

    #[test]
    fn resolve_scores_a_few_ulps_below_threshold_hit() {
        // M1-triage M2: f32 rounding puts these exact-rational scores one ULP low.
        let e: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(768).unwrap());
        let at = |min_score: f32| {
            let mut r = registry(Arc::clone(&e), min_score);
            r.register("side length", "side").unwrap();
            r
        };
        let score = at(-1.0).search("length apples", 1).unwrap()[0].score;
        assert_eq!(score.to_bits(), 0x3eff_ffff, "{score}"); // 0.49999997
        assert_eq!(
            *at(0.5).resolve("length apples").unwrap().unwrap().item,
            "side"
        );
        // At least 1e-4 below the threshold is still a miss.
        assert!(at(0.5001).resolve("length apples").unwrap().is_none());

        // A two-token self-match is 0.99999994, yet "exact only" (1.0) must find it.
        let score = at(-1.0).search("side length", 1).unwrap()[0].score;
        assert!(score < 1.0, "{score}");
        assert_eq!(
            *at(1.0).resolve("side length").unwrap().unwrap().item,
            "side"
        );
    }

    #[test]
    fn invalid_threshold_rejected() {
        for bad in [f32::NAN, 1.0_f32.next_up(), -1.5, f32::INFINITY] {
            let err = DescriptionRegistry::<u8>::new(fake(), bad).unwrap_err();
            assert!(
                matches!(err, RegistryError::InvalidThreshold { min_score }
                    if min_score.to_bits() == bad.to_bits()),
                "{bad}: {err:?}"
            );
        }
        for ok in [-1.0, 0.0, 1.0] {
            assert!(DescriptionRegistry::<u8>::new(fake(), ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn duplicate_description_rejected() {
        let mut r = sample(0.3);
        let err = r
            .register("count the apples in a basket", "other")
            .unwrap_err();
        assert!(
            matches!(&err, RegistryError::Duplicate { description }
                if description == "count the apples in a basket"),
            "{err:?}"
        );
        // Registry unchanged: same size, original item kept, and the rejected item
        // never resolves.
        assert_eq!(r.len(), 3);
        assert_eq!(r.get_exact("count the apples in a basket"), Some(&"apples"));
        assert_eq!(r.search("apples basket", 10).unwrap().len(), 3);
        assert_eq!(
            *r.resolve("apples in a basket").unwrap().unwrap().item,
            "apples"
        );

        // Only the exact string is a duplicate.
        r.register("Count the apples in a basket", "other").unwrap();
        assert_eq!(r.len(), 4);
    }

    #[test]
    fn failed_embed_leaves_registry_unchanged() {
        let mut r: DescriptionRegistry<u8> = registry(Arc::new(Failing), 0.0);
        assert!(matches!(r.register("x", 1), Err(RegistryError::Embed(_))));
        assert!(r.is_empty());
        assert_eq!(r.get_exact("x"), None);
        assert!(matches!(r.resolve("x"), Ok(None)));
    }

    #[test]
    fn index_reject_leaves_registry_in_sync() {
        let mut r: DescriptionRegistry<u8> = registry(Arc::new(BadDim), 0.0);
        let err = r.register("x", 1).unwrap_err();
        assert!(
            matches!(
                err,
                RegistryError::Embed(EmbedError::DimensionMismatch { .. })
            ),
            "{err:?}"
        );
        assert_eq!(r.len(), 0);
        assert_eq!(r.get_exact("x"), None);
        // Not recorded as registered: retrying is not a duplicate.
        assert!(matches!(r.register("x", 1), Err(RegistryError::Embed(_))));
    }

    #[test]
    fn many_to_one_mapping() {
        let mut r = registry(fake(), 0.4);
        r.register("compute the area of a rectangle", 7_u32)
            .unwrap();
        r.register("multiply width by height", 7_u32).unwrap();
        r.register("count the apples in a basket", 9_u32).unwrap();

        let a = r.resolve("area of rectangle").unwrap().unwrap();
        assert_eq!(
            (a.description, *a.item),
            ("compute the area of a rectangle", 7)
        );
        let b = r.resolve("width times height").unwrap().unwrap();
        assert_eq!((b.description, *b.item), ("multiply width by height", 7));
        assert_eq!(r.get_exact("multiply width by height"), Some(&7));
    }

    #[test]
    fn ties_prefer_earlier_registration() {
        // Same token bag, so identical embeddings and identical scores for any query.
        let mut r = registry(fake(), 0.1);
        r.register("add two numbers", "first").unwrap();
        r.register("two numbers add", "second").unwrap();
        r.register("Add Two Numbers", "third").unwrap();

        let hit = r.resolve("add numbers").unwrap().unwrap();
        assert_eq!(*hit.item, "first");

        let hits = r.search("add numbers", 3).unwrap();
        let items: Vec<_> = hits.iter().map(|h| *h.item).collect();
        assert_eq!(items, ["first", "second", "third"]);
        // A genuine tie: bit-identical scores.
        assert!(
            hits.windows(2)
                .all(|w| w[0].score.to_bits() == w[1].score.to_bits())
        );

        // Registered in the other order, the other entry wins.
        let mut r = registry(fake(), 0.1);
        r.register("two numbers add", "second").unwrap();
        r.register("add two numbers", "first").unwrap();
        assert_eq!(*r.resolve("add numbers").unwrap().unwrap().item, "second");
    }

    #[test]
    fn resolve_tie_best_is_earliest_with_distinct_better_later() {
        let mut r = registry(fake(), 0.5);
        r.register("zebra", 0_u8).unwrap();
        r.register("apple banana", 1).unwrap();
        r.register("banana apple", 2).unwrap();
        let hit = r.resolve("apple banana").unwrap().unwrap();
        assert_eq!((hit.description, *hit.item), ("apple banana", 1));
    }

    #[test]
    fn search_top_k_ignores_threshold() {
        // The strictest valid threshold; the query's best score is below it.
        let r = sample(1.0);
        assert!(r.resolve("rectangle area").unwrap().is_none());

        let hits = r.search("rectangle area", 2).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(*hits[0].item, "area");
        assert!(hits[0].score < 1.0);
        assert!(hits[0].score >= hits[1].score);

        let all = r.search("rectangle area", 10).unwrap();
        assert_eq!(all.len(), 3);
        assert!(all.windows(2).all(|w| w[0].score >= w[1].score));
        // Each result pairs its own description and item.
        for h in &all {
            assert_eq!(r.get_exact(h.description), Some(h.item));
        }

        assert!(r.search("rectangle area", 0).unwrap().is_empty());
        let empty: DescriptionRegistry<u8> = registry(fake(), 0.0);
        assert!(empty.search("x", 5).unwrap().is_empty());
    }

    #[test]
    fn embed_call_counts() {
        let counter = Counting::new();
        let mut r = registry(counter.clone(), 0.3);

        r.register("compute the area of a rectangle", 1).unwrap();
        assert_eq!(counter.counts(), (1, 1));
        r.register("count the apples in a basket", 2).unwrap();
        assert_eq!(counter.counts(), (2, 2));

        r.resolve("rectangle area").unwrap();
        assert_eq!(counter.counts(), (3, 3));
        r.search("rectangle area", 2).unwrap();
        assert_eq!(counter.counts(), (4, 4));

        // A rejected duplicate is detected before embedding.
        r.register("count the apples in a basket", 3).unwrap_err();
        assert_eq!(counter.counts(), (4, 4));
        // Lookups that need no embedding do none.
        assert_eq!(r.get_exact("count the apples in a basket"), Some(&2));
        assert_eq!(r.len(), 2);
        assert_eq!(counter.counts(), (4, 4));
    }

    #[test]
    fn zero_k_and_empty_do_not_embed() {
        let counter = Counting::new();
        let mut r = registry(counter.clone(), 0.0);
        assert!(r.resolve("q").unwrap().is_none());
        assert!(r.search("q", 3).unwrap().is_empty());
        assert_eq!(counter.counts(), (0, 0));

        r.register("something", 1).unwrap();
        assert_eq!(counter.counts(), (1, 1));
        assert!(r.search("q", 0).unwrap().is_empty());
        assert_eq!(counter.counts(), (1, 1));
    }

    #[test]
    fn query_embed_error_propagates() {
        let counter = Counting::failing_after(1);
        let mut r = registry(counter.clone(), 0.0);
        r.register("compute the area of a rectangle", 1).unwrap();
        assert!(matches!(
            r.resolve("rectangle area"),
            Err(RegistryError::Embed(_))
        ));
        assert!(matches!(
            r.search("rectangle area", 1),
            Err(RegistryError::Embed(_))
        ));
        assert_eq!(counter.counts(), (3, 3));
    }

    #[test]
    fn accessors_and_iteration_order() {
        let r = sample(0.25);
        assert_eq!(r.min_score().to_bits(), 0.25_f32.to_bits());
        assert_eq!(r.len(), 3);
        assert!(!r.is_empty());
        let got: Vec<_> = r.iter().collect();
        assert_eq!(
            got,
            [
                ("compute the area of a rectangle", &"area"),
                ("count the apples in a basket", &"apples"),
                ("convert celsius temperature to fahrenheit", &"temp"),
            ]
        );
        assert_eq!(r.get_exact("rectangle area"), None);

        let debug = format!("{r:?}");
        assert!(debug.contains("DescriptionRegistry") && debug.contains("min_score"));
        assert!(debug.contains("count the apples in a basket"));
    }
}

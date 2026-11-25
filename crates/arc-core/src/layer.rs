//! A single memory layer of the Context (paper §2.1; D11).
//!
//! §2.1: each memory layer is "backed by a CPU-powered vector store"; `do` pushes a
//! layer "pre-populated with the given payloads" and the callee "stores its outputs
//! into the same layer". The paper does not say what a layer stores; Decision D11
//! (`docs/ARCHITECTURE.md`): entries are `description → Value` (D6) and only the
//! description is embedded. Slice 04 stacks layers into a `Context`.

use arc_embed::{EmbedError, Embedder, Embedding, FlatIndex};

use crate::error::ContextError;
use crate::value::{Outputs, Value};

/// Most texts [`Layer::from_map`] hands the embedder in one call (D51), well under
/// EmbeddingGemma's default `max_batch` of 256, so a large `do` payload is never refused for
/// its batch size.
pub const MAX_EMBED_BATCH: usize = 64;

/// Called around each embedder call [`crate::Context::enter_metered`] makes, so a caller can
/// bound the time a payload's keys take (arc-host's embedding budget, D60 e). An `Err` stops
/// the embedding: no further call is made and nothing is pushed.
pub trait EmbedMeter {
    /// Before each call.
    ///
    /// # Errors
    /// Any error stops the embedding before this call.
    fn before(&self) -> Result<(), EmbedError>;

    /// After each call that returned, with its wall time. Not called after a call that
    /// failed: that error is returned as it is.
    ///
    /// # Errors
    /// Any error stops the embedding after this call.
    fn after(&self, elapsed: std::time::Duration) -> Result<(), EmbedError>;
}

/// One memory layer (§2.1; D11): `description → value` entries plus a flat cosine
/// index (D10) over the descriptions' embeddings.
///
/// ```
/// use arc_core::{Layer, Outputs, Value};
/// use arc_embed::{Embedder, FakeEmbedder};
///
/// let e = FakeEmbedder::new(256)?;
/// let mut payload = Outputs::new();
/// payload.insert("the width of the rectangle".into(), Value::from(3));
/// let mut layer = Layer::from_map(&e, payload)?;
/// layer.store(&e, "the area of the rectangle", Value::from(12))?;
///
/// let hit = layer.load(&e.embed_one("rectangle area")?, 0.5)?.expect("a match");
/// assert_eq!(hit.value, &Value::from(12));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct Layer {
    /// Each entry lives in its own index row, beside its description's embedding, in
    /// insertion order.
    index: FlatIndex<Entry>,
}

/// Prints only the shape: values and embeddings may be large or sensitive.
impl std::fmt::Debug for Layer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Layer")
            .field("dim", &self.dim())
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

/// Private, so only `Layer` reaches its row through [`FlatIndex::keys_mut`], and it changes
/// only `value` there: `description` always matches its row's embedding.
#[derive(Debug, Clone)]
struct Entry {
    description: String,
    value: Value,
}

/// The result of [`Layer::load`].
#[derive(Debug, Clone, Copy)]
pub struct LoadHit<'a> {
    /// The stored description that matched.
    pub description: &'a str,
    /// The value stored under it.
    pub value: &'a Value,
    /// Cosine similarity between the query and the description.
    pub score: f32,
}

impl Layer {
    /// Creates an empty layer for `dim`-component embeddings.
    pub fn new(dim: usize) -> Self {
        Self {
            index: FlatIndex::new(dim),
        }
    }

    /// A layer pre-populated with `map`'s entries, as `do` builds the callee's layer
    /// from its payload (§2.1; D11). Also lets a returned output dict be searched
    /// with [`Layer::load`], as in the paper's Figure 2.
    ///
    /// The layer takes the embedder's dimension and `map`'s keys and values, moved, not
    /// copied (a caller that keeps its map passes a clone). The keys are embedded in batched
    /// [`Embedder::embed`] calls of at most [`MAX_EMBED_BATCH`] texts each (none for an
    /// empty map; D51), and entries are inserted in `map`'s iteration order (see
    /// [`Outputs`]). Atomic: if any batch fails, no layer is returned.
    ///
    /// # Errors
    /// [`ContextError::Embed`] if the embedder reports dimension 0 (checked before
    /// embedding), fails, returns the wrong number of embeddings, or returns
    /// embeddings of a dimension other than the one it reports.
    pub fn from_map(embedder: &dyn Embedder, map: Outputs) -> Result<Self, ContextError> {
        Self::from_map_metered(embedder, map, MAX_EMBED_BATCH, None)
    }

    /// [`Layer::from_map`] with calls of at most `max_batch` texts (clamped to
    /// `1..=MAX_EMBED_BATCH`) and `meter` around each call.
    pub(crate) fn from_map_metered(
        embedder: &dyn Embedder,
        map: Outputs,
        max_batch: usize,
        meter: Option<&dyn EmbedMeter>,
    ) -> Result<Self, ContextError> {
        let max_batch = max_batch.clamp(1, MAX_EMBED_BATCH);
        let mut layer = Self::new(embedder.dim());
        // A 0-dim layer accepts no entries; fail before a (possibly paid) call.
        if layer.dim() == 0 && !map.is_empty() {
            return Err(EmbedError::InvalidDimension(0).into());
        }
        let mut entries = map.into_iter();
        // Each batch is checked and inserted before the next is requested, so a bad batch
        // costs no further embedder call.
        loop {
            let chunk: Vec<(String, Value)> = entries.by_ref().take(max_batch).collect();
            if chunk.is_empty() {
                return Ok(layer);
            }
            let keys: Vec<&str> = chunk.iter().map(|(k, _)| k.as_str()).collect();
            if let Some(meter) = meter {
                meter.before()?;
            }
            let start = std::time::Instant::now();
            let batch = embedder.embed(&keys)?;
            if let Some(meter) = meter {
                meter.after(start.elapsed())?;
            }
            if batch.len() != chunk.len() {
                return Err(EmbedError::BadOutputCount {
                    expected: chunk.len(),
                    got: batch.len(),
                }
                .into());
            }
            for ((description, value), embedding) in chunk.into_iter().zip(batch) {
                layer
                    .index
                    .insert(Entry { description, value }, embedding)?;
            }
        }
    }

    /// Stores `value` under `description` (§2.1 `store`; D11).
    ///
    /// If an entry with exactly this description exists, its value is replaced in
    /// place: no embedding is computed and its position is unchanged. Otherwise the
    /// description is embedded and the entry appended.
    ///
    /// # Errors
    /// [`ContextError::Embed`] if embedding fails or the embedder's dimension differs
    /// from the layer's. A reported dimension mismatch is rejected before any embed
    /// call, also on the overwrite path; vectors whose actual dimension differs from
    /// the reported one are rejected after embedding. The layer is unchanged on error.
    pub fn store(
        &mut self,
        embedder: &dyn Embedder,
        description: &str,
        value: Value,
    ) -> Result<(), ContextError> {
        if embedder.dim() != self.dim() {
            return Err(EmbedError::DimensionMismatch {
                expected: self.dim(),
                got: embedder.dim(),
            }
            .into());
        }
        if let Some(entry) = self.index.keys_mut().find(|e| e.description == description) {
            entry.value = value;
            return Ok(());
        }
        let embedding = embedder.embed_one(description)?;
        let description = description.to_owned();
        Ok(self.index.insert(Entry { description, value }, embedding)?)
    }

    /// The value stored under exactly `description`, without similarity search.
    pub fn get_exact(&self, description: &str) -> Option<&Value> {
        self.iter().find(|(d, _)| *d == description).map(|(_, v)| v)
    }

    /// The entry whose description is most similar to `query` (§2.1 `load` within one
    /// layer), if its cosine score meets `min_score` by [`meets_threshold`]: inclusive,
    /// with [`SCORE_TOLERANCE`] for f32 rounding (D12, D49 b); a NaN threshold matches
    /// nothing. Equal scores resolve to the earlier entry.
    ///
    /// [`meets_threshold`]: crate::meets_threshold
    /// [`SCORE_TOLERANCE`]: crate::SCORE_TOLERANCE
    ///
    /// # Errors
    /// [`ContextError::Embed`] with [`EmbedError::DimensionMismatch`] if
    /// `query.dim() != self.dim()`, even when the layer is empty.
    pub fn load(
        &self,
        query: &Embedding,
        min_score: f32,
    ) -> Result<Option<LoadHit<'_>>, ContextError> {
        let hit = self.index.best(query)?;
        Ok(hit
            .filter(|hit| crate::score::meets_threshold(hit.score, min_score))
            .map(|hit| LoadHit {
                description: &hit.key.description,
                value: &hit.key.value,
                score: hit.score,
            }))
    }

    /// The embedding dimension this layer accepts.
    pub fn dim(&self) -> usize {
        self.index.dim()
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Whether the layer has no entries.
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// `(description, value)` pairs in insertion order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &Value)> {
        self.index
            .iter()
            .map(|(e, _)| (e.description.as_str(), &e.value))
    }

    /// Keeps only the entries whose description satisfies `keep`, in their order, with
    /// their embeddings (no embedder call). `keep` is called once per entry, in order;
    /// a panic in `keep` may leave the layer partly filtered.
    ///
    /// The host uses it to cut a popped callee layer down to its written set before
    /// returning it as outputs (D27), so the caller can `load` from them without
    /// re-embedding (§2.1, Figure 2).
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.index.remove_where(|e| !keep(&e.description));
    }

    /// Consumes the layer and returns its entries as an output dict (§2.1), e.g. the
    /// callee's outputs when its layer is popped (D11).
    pub fn into_outputs(self) -> Outputs {
        self.index
            .into_keys()
            .map(|e| (e.description, e.value))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use arc_embed::{EmbedError, FakeEmbedder};
    use serde_json::json;

    use super::*;
    use crate::test_support::{CountingEmbedder, DIM, outputs};

    fn fake() -> FakeEmbedder {
        FakeEmbedder::new(DIM).unwrap()
    }

    fn descriptions(layer: &Layer) -> Vec<&str> {
        layer.iter().map(|(d, _)| d).collect()
    }

    #[test]
    fn from_map_batches_and_preserves_order() {
        let e = CountingEmbedder::new(DIM);
        let map = outputs(&[
            ("the width of the rectangle", json!(3)),
            ("the height of the rectangle", json!(4.5)),
            ("a list of apple colours", json!(["red", "green"])),
            ("whether the basket is full", json!(true)),
        ]);

        let layer = Layer::from_map(&e, map.clone()).unwrap();

        assert_eq!(e.calls(), 1, "all keys must be embedded in one batch");
        assert_eq!(layer.len(), map.len());
        assert!(!layer.is_empty());
        let got: Vec<(&str, &Value)> = layer.iter().collect();
        let want: Vec<(&str, &Value)> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
        assert_eq!(got, want, "entries follow map iteration order");

        // Each embedding is attached to its own description.
        for (key, value) in &map {
            let hit = layer.load(&e.inner.embed_one(key).unwrap(), 0.0).unwrap();
            let hit = hit.unwrap();
            assert_eq!(hit.description, key);
            assert_eq!(hit.value, value);
            assert!((hit.score - 1.0).abs() < 1e-5);
        }

        // An empty map gives an empty layer of the embedder's dimension, no call.
        let empty = Layer::from_map(&e, Outputs::new()).unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
        assert_eq!(empty.dim(), DIM);
        assert_eq!(e.calls(), 1);
    }

    #[test]
    fn from_map_moves_values() {
        let big = "x".repeat(4096);
        let key = "a long description of the payload input".to_owned();
        let (value_ptr, key_ptr) = (big.as_ptr(), key.as_ptr());
        let mut map = Outputs::new();
        map.insert(key, Value::String(big));
        let layer = Layer::from_map(&fake(), map).unwrap();
        let (description, value) = layer.iter().next().unwrap();
        assert!(std::ptr::eq(description.as_ptr(), key_ptr), "key copied");
        let Value::String(s) = value else {
            panic!("not a string: {value:?}")
        };
        assert!(std::ptr::eq(s.as_ptr(), value_ptr), "value copied");
        // And out again without a copy.
        let out = layer.into_outputs();
        let (k, v) = out.iter().next().unwrap();
        assert!(std::ptr::eq(k.as_ptr(), key_ptr));
        assert!(matches!(v, Value::String(s) if std::ptr::eq(s.as_ptr(), value_ptr)));
    }

    #[test]
    fn store_overwrites_exact_description() {
        let e = CountingEmbedder::new(DIM);
        let mut layer = Layer::new(DIM);
        assert!(layer.is_empty());
        layer.store(&e, "the side length", json!(2)).unwrap();
        layer.store(&e, "the number of apples", json!(7)).unwrap();
        assert_eq!(e.calls(), 2);
        let q = e.inner.embed_one("the side length").unwrap();
        let score = layer.load(&q, 0.9).unwrap().unwrap().score;

        layer.store(&e, "the side length", json!(5)).unwrap();

        assert_eq!(e.calls(), 2, "overwrite must not re-embed");
        assert_eq!(layer.len(), 2);
        assert_eq!(
            descriptions(&layer),
            ["the side length", "the number of apples"],
            "position unchanged"
        );
        assert_eq!(layer.get_exact("the side length"), Some(&json!(5)));
        assert_eq!(layer.get_exact("the number of apples"), Some(&json!(7)));
        // The description and its embedding are untouched: the same hit, same score.
        let hit = layer.load(&q, 0.9).unwrap().unwrap();
        assert_eq!(
            (hit.description, hit.value, hit.score.to_bits()),
            ("the side length", &json!(5), score.to_bits())
        );

        // Exact means exact: a case variant is a new entry.
        layer.store(&e, "The side length", json!(9)).unwrap();
        assert_eq!(layer.len(), 3);
        assert_eq!(e.calls(), 3);
        assert_eq!(layer.get_exact("the side length"), Some(&json!(5)));
        assert_eq!(layer.get_exact("The side length"), Some(&json!(9)));
        assert_eq!(layer.get_exact("side length"), None);
    }

    #[test]
    fn load_returns_best_match_above_threshold() {
        let e = fake();
        let map = outputs(&[
            ("the number of apples in the basket", json!(12)),
            ("the area of the rectangle", json!(20)),
            ("the length of the side", json!(4)),
        ]);
        let layer = Layer::from_map(&e, map).unwrap();
        let q = e.embed_one("rectangle area").unwrap();
        let expected = q
            .dot(&e.embed_one("the area of the rectangle").unwrap())
            .unwrap();
        for other in [
            "the number of apples in the basket",
            "the length of the side",
        ] {
            assert!(q.dot(&e.embed_one(other).unwrap()).unwrap() < expected);
        }

        let hit = layer.load(&q, 0.1).unwrap().unwrap();
        assert_eq!(hit.description, "the area of the rectangle");
        assert_eq!(hit.value, &json!(20));
        assert!((hit.score - expected).abs() < 1e-6);

        // The threshold is inclusive.
        let at = layer.load(&q, hit.score).unwrap().unwrap();
        assert_eq!(at.description, "the area of the rectangle");

        // A threshold above every score except the best still finds the best.
        let hit = layer.load(&q, expected - 1e-4).unwrap().unwrap();
        assert_eq!(hit.description, "the area of the rectangle");
    }

    #[test]
    fn load_below_threshold_or_empty_is_none() {
        let e = fake();
        let q = e.embed_one("rectangle area").unwrap();

        let empty = Layer::new(DIM);
        assert!(empty.load(&q, -1.0).unwrap().is_none());

        let mut layer = Layer::new(DIM);
        layer
            .store(&e, "the area of the rectangle", json!(20))
            .unwrap();
        layer.store(&e, "the number of apples", json!(7)).unwrap();
        let best = layer.load(&q, -1.0).unwrap().unwrap().score;
        assert!(best > 0.0 && best < 1.0);

        assert!(layer.load(&q, best + 1e-4).unwrap().is_none());
        assert!(layer.load(&q, 1.5).unwrap().is_none());
        assert!(layer.load(&q, f32::NAN).unwrap().is_none());
    }

    #[test]
    fn scores_a_few_ulps_below_threshold_hit() {
        // M1-triage M2: f32 rounding puts these exact-rational scores one ULP low.
        let e = FakeEmbedder::new(768).unwrap();
        let mut layer = Layer::new(768);
        layer.store(&e, "side length", json!(5)).unwrap();

        let q = e.embed_one("length apples").unwrap();
        let score = layer.load(&q, -1.0).unwrap().unwrap().score;
        assert_eq!(score.to_bits(), 0x3eff_ffff, "{score}"); // 0.49999997
        let hit = layer.load(&q, 0.5).unwrap().unwrap();
        assert_eq!(hit.value, &json!(5));

        // A two-token self-match is 0.99999994, yet "exact only" (1.0) must find it.
        let q = e.embed_one("side length").unwrap();
        let score = layer.load(&q, -1.0).unwrap().unwrap().score;
        assert!(score < 1.0, "{score}");
        assert_eq!(layer.load(&q, 1.0).unwrap().unwrap().value, &json!(5));

        // At least 1e-4 below the threshold is still a miss.
        let q = e.embed_one("length apples").unwrap();
        assert!(layer.load(&q, 0.5001).unwrap().is_none());
    }

    #[test]
    fn ties_prefer_earlier_entry() {
        // The fake embedder ignores case and word order, so these embed identically.
        let e = fake();
        let (a, b) = ("side length", "Length Side");
        assert!(
            (e.embed_one(a)
                .unwrap()
                .dot(&e.embed_one(b).unwrap())
                .unwrap()
                - 1.0)
                .abs()
                < 1e-6
        );
        let q = e.embed_one("length of the side").unwrap();

        for (first, second) in [(a, b), (b, a)] {
            let mut layer = Layer::new(DIM);
            layer.store(&e, first, json!("first")).unwrap();
            layer.store(&e, second, json!("second")).unwrap();
            let hit = layer.load(&q, 0.0).unwrap().unwrap();
            assert_eq!(hit.description, first);
            assert_eq!(hit.value, &json!("first"));
        }
    }

    #[test]
    fn dimension_mismatch_is_error() {
        let small = FakeEmbedder::new(32).unwrap();
        let mut layer = Layer::new(64);

        let err = layer
            .store(&small, "secret description", json!("secret value"))
            .unwrap_err();
        assert!(matches!(
            err,
            ContextError::Embed(EmbedError::DimensionMismatch {
                expected: 64,
                got: 32
            })
        ));
        let msg = err.to_string();
        assert!(!msg.contains("secret"), "message leaks data: {msg}");
        assert!(layer.is_empty(), "failed store must not add an entry");

        // A query of the wrong dimension, on an empty and a non-empty layer.
        let q = small.embed_one("anything").unwrap();
        for layer in [Layer::new(64), {
            let mut l = Layer::new(64);
            l.store(&FakeEmbedder::new(64).unwrap(), "x", json!(1))
                .unwrap();
            l
        }] {
            assert!(matches!(
                layer.load(&q, 0.0),
                Err(ContextError::Embed(EmbedError::DimensionMismatch {
                    expected: 64,
                    got: 32
                }))
            ));
        }
    }

    #[test]
    fn from_map_rejects_wrong_output_count() {
        #[derive(Debug)]
        struct Short(FakeEmbedder);
        impl Embedder for Short {
            fn dim(&self) -> usize {
                self.0.dim()
            }
            fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
                self.0.embed(&texts[1..])
            }
        }
        let map = outputs(&[("a", json!(1)), ("b", json!(2))]);
        let err = Layer::from_map(&Short(fake()), map).unwrap_err();
        assert!(matches!(
            err,
            ContextError::Embed(EmbedError::BadOutputCount {
                expected: 2,
                got: 1
            })
        ));
    }

    /// Loads `description` back with its own embedding and returns the hit's
    /// description and value.
    fn load_own(layer: &Layer, e: &dyn Embedder, description: &str) -> (String, Value) {
        let hit = layer
            .load(&e.embed_one(description).unwrap(), 0.99)
            .unwrap()
            .unwrap();
        (hit.description.to_owned(), hit.value.clone())
    }

    #[test]
    fn store_built_entries_load_by_own_description() {
        let e = fake();
        let entries = [
            ("the area of the rectangle", json!(20)),
            ("the number of apples in the basket", json!(12)),
            ("the colour of the sky", json!("blue")),
            ("whether the door is open", json!(false)),
        ];
        let mut layer = Layer::new(DIM);
        for (d, v) in &entries {
            layer.store(&e, d, v.clone()).unwrap();
        }
        for (d, v) in &entries {
            assert_eq!(load_own(&layer, &e, d), ((*d).to_owned(), v.clone()));
        }
    }

    #[test]
    fn overwrite_then_append_stays_in_sync() {
        let e = fake();
        let mut layer = Layer::new(DIM);
        layer
            .store(&e, "the area of the rectangle", json!(1))
            .unwrap();
        layer.store(&e, "the number of apples", json!(2)).unwrap();
        layer
            .store(&e, "the area of the rectangle", json!(10))
            .unwrap();
        layer.store(&e, "the colour of the sky", json!(3)).unwrap();

        assert_eq!(
            load_own(&layer, &e, "the colour of the sky"),
            ("the colour of the sky".to_owned(), json!(3))
        );
        assert_eq!(
            load_own(&layer, &e, "the number of apples"),
            ("the number of apples".to_owned(), json!(2))
        );
        assert_eq!(
            load_own(&layer, &e, "the area of the rectangle"),
            ("the area of the rectangle".to_owned(), json!(10))
        );
    }

    #[test]
    fn failed_store_leaves_layer_usable() {
        let e = FakeEmbedder::new(64).unwrap();
        let wrong = FakeEmbedder::new(32).unwrap();
        let mut layer = Layer::new(64);
        layer
            .store(&e, "the area of the rectangle", json!(1))
            .unwrap();
        assert!(
            layer
                .store(&wrong, "the number of apples", json!(2))
                .is_err()
        );
        layer.store(&e, "the colour of the sky", json!(3)).unwrap();

        assert_eq!(layer.len(), 2);
        assert_eq!(
            load_own(&layer, &e, "the colour of the sky"),
            ("the colour of the sky".to_owned(), json!(3))
        );
        assert_eq!(
            load_own(&layer, &e, "the area of the rectangle"),
            ("the area of the rectangle".to_owned(), json!(1))
        );
    }

    #[test]
    fn wrong_dim_embedder_is_rejected_before_embedding() {
        let wrong = CountingEmbedder::new(32);
        let mut layer = Layer::new(64);
        layer
            .store(&FakeEmbedder::new(64).unwrap(), "the side", json!(1))
            .unwrap();

        // New description: rejected without an embed call.
        let err = layer.store(&wrong, "the area", json!(2)).unwrap_err();
        assert!(matches!(
            err,
            ContextError::Embed(EmbedError::DimensionMismatch {
                expected: 64,
                got: 32
            })
        ));
        // Overwrite path: also rejected, value unchanged.
        let err = layer.store(&wrong, "the side", json!(9)).unwrap_err();
        assert!(matches!(
            err,
            ContextError::Embed(EmbedError::DimensionMismatch {
                expected: 64,
                got: 32
            })
        ));
        assert_eq!(wrong.calls(), 0);
        assert_eq!(layer.get_exact("the side"), Some(&json!(1)));
        assert_eq!(layer.len(), 1);
    }

    /// Claims `claimed` dimensions but returns vectors from `inner`.
    #[derive(Debug)]
    struct LyingEmbedder {
        claimed: usize,
        inner: CountingEmbedder,
    }

    impl Embedder for LyingEmbedder {
        fn dim(&self) -> usize {
            self.claimed
        }
        fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            self.inner.embed(texts)
        }
    }

    #[test]
    fn lying_embedder_dimension_is_error() {
        let liar = LyingEmbedder {
            claimed: 64,
            inner: CountingEmbedder::new(32),
        };
        let map = outputs(&[("a", json!(1)), ("b", json!(2))]);
        let err = Layer::from_map(&liar, map).unwrap_err();
        assert!(matches!(
            err,
            ContextError::Embed(EmbedError::DimensionMismatch {
                expected: 64,
                got: 32
            })
        ));

        let mut layer = Layer::new(64);
        let err = layer.store(&liar, "a", json!(1)).unwrap_err();
        assert!(matches!(
            err,
            ContextError::Embed(EmbedError::DimensionMismatch {
                expected: 64,
                got: 32
            })
        ));
        assert!(layer.is_empty());
    }

    #[test]
    fn from_map_rejects_zero_dim_embedder_before_embedding() {
        let liar = LyingEmbedder {
            claimed: 0,
            inner: CountingEmbedder::new(32),
        };
        let err = Layer::from_map(&liar, outputs(&[("a", json!(1))])).unwrap_err();
        assert!(matches!(
            err,
            ContextError::Embed(EmbedError::InvalidDimension(0))
        ));
        assert_eq!(liar.inner.calls(), 0);
    }

    #[test]
    fn debug_prints_only_shape() {
        let mut layer = Layer::new(DIM);
        layer
            .store(&fake(), "secret description", json!("secret value"))
            .unwrap();
        let dbg = format!("{layer:?}");
        assert!(!dbg.contains("secret"), "Debug leaks data: {dbg}");
        assert!(
            dbg.contains(&format!("dim: {DIM}")) && dbg.contains("len: 1"),
            "{dbg}"
        );
    }

    #[test]
    fn into_outputs_round_trips() {
        let e = fake();
        let map = outputs(&[
            ("the answer", json!(42)),
            ("nested data", json!({"k": [1, null, "s"]})),
            ("nothing", Value::Null),
        ]);
        let layer = Layer::from_map(&e, map.clone()).unwrap();
        assert_eq!(layer.into_outputs(), map);

        let mut layer = Layer::from_map(&e, map.clone()).unwrap();
        layer.store(&e, "the answer", json!(43)).unwrap();
        layer.store(&e, "a new output", json!("new")).unwrap();
        let mut want = map.clone();
        want.insert("the answer".into(), json!(43));
        want.insert("a new output".into(), json!("new"));
        assert_eq!(layer.into_outputs(), want);

        assert_eq!(Layer::new(DIM).into_outputs(), Outputs::new());
    }

    #[test]
    fn retain_keeps_embeddings() {
        let e = CountingEmbedder::new(DIM);
        let map = outputs(&[
            ("the width of the rectangle", json!(3)),
            ("the height of the rectangle", json!(4)),
            ("a list of apple colours", json!(["red"])),
        ]);
        let mut layer = Layer::from_map(&e, map).unwrap();
        layer
            .store(&e, "the area of the rectangle", json!(12))
            .unwrap();
        let calls = e.calls();

        let mut seen = Vec::new();
        layer.retain(|d| {
            seen.push(d.to_owned());
            d.contains("area") || d.contains("apple")
        });

        assert_eq!(e.calls(), calls, "retain must not embed");
        assert_eq!(seen.len(), 4, "each description is offered once");
        assert_eq!(
            descriptions(&layer),
            ["a list of apple colours", "the area of the rectangle"],
            "kept entries keep their relative order"
        );
        // Index rows follow their entries: each kept entry is still found by its own
        // description, and a removed one no longer is.
        for (query, want) in [
            ("the area of the rectangle", json!(12)),
            ("a list of apple colours", json!(["red"])),
        ] {
            let hit = layer
                .load(&e.inner.embed_one(query).unwrap(), 0.99)
                .unwrap();
            let hit = hit.expect("kept entry is found");
            assert_eq!((hit.description, hit.value), (query, &want));
        }
        let gone = e.inner.embed_one("the width of the rectangle").unwrap();
        let hit = layer.load(&gone, 0.0).unwrap().expect("non-empty layer");
        assert_ne!(hit.description, "the width of the rectangle");
        assert!(hit.score < 0.99);

        // Stores after retain stay in sync (overwrite in place, append embeds once).
        layer
            .store(&e, "the area of the rectangle", json!(13))
            .unwrap();
        layer.store(&e, "the perimeter", json!(14)).unwrap();
        assert_eq!(e.calls(), calls + 1);
        assert_eq!(load_own(&layer, &e, "the perimeter").1, json!(14));
        assert_eq!(
            load_own(&layer, &e, "the area of the rectangle").1,
            json!(13)
        );

        layer.retain(|_| false);
        assert!(layer.is_empty());
        assert!(layer.load(&gone, -1.0).unwrap().is_none());
    }

    /// Refuses any batch above [`MAX_EMBED_BATCH`] (like EmbeddingGemma's `max_batch`), counts
    /// calls, and fails the call numbered `fail_at` (1-based) when set.
    #[derive(Debug)]
    struct BatchLimited {
        inner: FakeEmbedder,
        calls: AtomicUsize,
        fail_at: Option<usize>,
    }

    impl BatchLimited {
        fn new(fail_at: Option<usize>) -> Self {
            Self {
                inner: fake(),
                calls: AtomicUsize::new(0),
                fail_at,
            }
        }
    }

    impl Embedder for BatchLimited {
        fn dim(&self) -> usize {
            self.inner.dim()
        }

        fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if texts.len() > MAX_EMBED_BATCH || self.fail_at == Some(call) {
                return Err(EmbedError::backend("batch refused"));
            }
            self.inner.embed(texts)
        }
    }

    #[test]
    fn from_map_chunks_keys_into_bounded_batches() {
        // M1-triage m1 (slice M4/13 D3).
        const { assert!(MAX_EMBED_BATCH <= 64) };
        let n = 3 * MAX_EMBED_BATCH + 5;
        let map: Outputs = (0..n)
            .map(|i| (format!("payloadkey{i}"), json!(i)))
            .collect();
        let limited = BatchLimited::new(None);
        let layer = Layer::from_map(&limited, map.clone()).unwrap();
        assert_eq!(limited.calls.load(Ordering::SeqCst), 4);
        // The same layer as one batch: same order, and row by row the embedding one direct
        // `embed` call over all keys gives.
        let got: Vec<_> = layer.iter().collect();
        let want: Vec<_> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
        assert_eq!(got, want);
        let keys: Vec<&str> = map.keys().map(String::as_str).collect();
        let direct = fake().embed(&keys).unwrap();
        let rows: Vec<&Embedding> = layer.index.iter().map(|(_, e)| e).collect();
        assert_eq!(rows.len(), direct.len());
        for (i, (row, want)) in rows.iter().zip(&direct).enumerate() {
            assert_eq!(*row, want, "row {i}");
        }
        // Atomic: a failing chunk (the third) gives no layer, and no later chunk is embedded.
        let failing = BatchLimited::new(Some(3));
        assert!(matches!(
            Layer::from_map(&failing, map),
            Err(ContextError::Embed(_))
        ));
        assert_eq!(failing.calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_bad_first_batch_stops_before_the_next() {
        // Wrong-dimension vectors in the first batch: refused after that one call.
        let lying = LyingEmbedder {
            claimed: DIM,
            inner: CountingEmbedder::new(DIM / 2),
        };
        let map: Outputs = (0..2 * MAX_EMBED_BATCH)
            .map(|i| (format!("key{i}"), json!(i)))
            .collect();
        assert!(matches!(
            Layer::from_map(&lying, map),
            Err(ContextError::Embed(_))
        ));
        assert_eq!(lying.inner.calls(), 1);
    }

    #[test]
    fn context_enter_with_a_failing_chunk_pushes_nothing() {
        let map: Outputs = (0..2 * MAX_EMBED_BATCH)
            .map(|i| (format!("key {i}"), json!(i)))
            .collect();
        let mut ctx = crate::Context::new(
            std::sync::Arc::new(BatchLimited::new(Some(2))),
            crate::ContextConfig::default(),
        )
        .unwrap();
        assert!(ctx.enter(map).is_err());
        assert_eq!(ctx.depth(), 1);
    }
}

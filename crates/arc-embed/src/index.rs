//! A brute-force cosine-similarity index over [`Embedding`]s.
//!
//! Paper §3.4 ("Embedding and retrieval") uses a FAISS flat index for CPU similarity
//! lookup; [`FlatIndex`] is its exact, dependency-free analogue. The paper does not
//! name the metric. Decision D10 (`docs/ARCHITECTURE.md`): embeddings are unit length,
//! so the score is cosine similarity = inner product ([`Embedding::dot`]).

use std::cmp::Ordering;

use crate::embedder::{EmbedError, Embedding};

/// An exhaustive (flat) cosine-similarity index (paper §3.4; D10).
///
/// Entries are kept in insertion order. Every search scores every entry, which is
/// exact and fast enough for the cache sizes ARC works with. Thresholds are the
/// caller's job; the index only ranks.
///
/// ```
/// use arc_embed::{Embedder, FakeEmbedder, FlatIndex};
///
/// let e = FakeEmbedder::new(256)?;
/// let mut index = FlatIndex::new(e.dim());
/// index.insert("area", e.embed_one("compute the area of a rectangle")?)?;
/// index.insert("apples", e.embed_one("count the apples in a basket")?)?;
/// let hit = index.best(&e.embed_one("rectangle area")?)?.expect("non-empty index");
/// assert_eq!(*hit.key, "area");
/// # Ok::<(), arc_embed::EmbedError>(())
/// ```
#[derive(Debug, Clone)]
pub struct FlatIndex<K> {
    dim: usize,
    entries: Vec<(K, Embedding)>,
}

/// One search result: a borrowed key, its score and its position in the index.
#[derive(Debug)]
pub struct Hit<'a, K> {
    /// The key the entry was inserted with.
    pub key: &'a K,
    /// Cosine similarity with the query, in `[-1, 1]` (D10).
    pub score: f32,
    /// The entry's insertion index at search time (it shifts down after
    /// [`FlatIndex::remove_where`] removes earlier entries).
    pub position: usize,
}

// Manual impls: `Hit` only holds a reference, so it is `Copy` for every `K`, which
// `#[derive]` would restrict to `K: Copy`.
impl<K> Clone for Hit<'_, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K> Copy for Hit<'_, K> {}

impl<K> FlatIndex<K> {
    /// Creates an empty index for `dim`-component embeddings.
    ///
    /// An index with `dim == 0` accepts no entries, since every [`Embedding`] is
    /// non-empty.
    pub fn new(dim: usize) -> Self {
        Self {
            dim,
            entries: Vec::new(),
        }
    }

    /// The embedding dimension this index accepts.
    pub fn dim(&self) -> usize {
        self.dim
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the index has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Appends an entry.
    ///
    /// Duplicate keys are allowed; layers and registries decide whether to
    /// overwrite or reject them.
    ///
    /// # Errors
    /// [`EmbedError::DimensionMismatch`] if `embedding.dim() != self.dim()`.
    pub fn insert(&mut self, key: K, embedding: Embedding) -> Result<(), EmbedError> {
        if embedding.dim() != self.dim {
            return Err(EmbedError::DimensionMismatch {
                expected: self.dim,
                got: embedding.dim(),
            });
        }
        self.entries.push((key, embedding));
        Ok(())
    }

    /// Removes every entry whose key matches `pred`, keeping the relative order of
    /// the rest. Returns how many entries were removed.
    pub fn remove_where(&mut self, mut pred: impl FnMut(&K) -> bool) -> usize {
        let before = self.entries.len();
        self.entries.retain(|(key, _)| !pred(key));
        before - self.entries.len()
    }

    /// The `min(k, len)` entries most similar to `query`, by descending score.
    ///
    /// Equal scores are ordered by insertion (earlier first), so results are
    /// deterministic. `k == 0` gives an empty result.
    ///
    /// # Errors
    /// [`EmbedError::DimensionMismatch`] if `query.dim() != self.dim()`.
    pub fn search(&self, query: &Embedding, k: usize) -> Result<Vec<Hit<'_, K>>, EmbedError> {
        if query.dim() != self.dim {
            return Err(EmbedError::DimensionMismatch {
                expected: self.dim,
                got: query.dim(),
            });
        }
        let k = k.min(self.entries.len());
        if k == 0 {
            return Ok(Vec::new());
        }
        let mut scored = self
            .entries
            .iter()
            .enumerate()
            .map(|(position, (_, e))| Ok((normalise(query.dot(e)?), position)))
            .collect::<Result<Vec<_>, EmbedError>>()?;
        // `rank` is a total order with no equal elements (positions are distinct), so
        // unstable selection and sorting are deterministic.
        if k < scored.len() {
            scored.select_nth_unstable_by(k - 1, |a, b| rank(*a, *b));
            scored.truncate(k);
        }
        scored.sort_unstable_by(|a, b| rank(*a, *b));
        Ok(scored
            .into_iter()
            .map(|(score, position)| Hit {
                key: &self.entries[position].0,
                score,
                position,
            })
            .collect())
    }

    /// The single best entry for `query`: the first result of
    /// [`search(query, 1)`](FlatIndex::search), or `None` if the index is empty.
    ///
    /// # Errors
    /// [`EmbedError::DimensionMismatch`] if `query.dim() != self.dim()`.
    pub fn best(&self, query: &Embedding) -> Result<Option<Hit<'_, K>>, EmbedError> {
        Ok(self.search(query, 1)?.into_iter().next())
    }

    /// The entries in insertion order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&K, &Embedding)> {
        self.entries.iter().map(|(k, e)| (k, e))
    }
}

/// Search order on `(score, position)` pairs: higher score first, then earlier
/// position.
fn rank(a: (f32, usize), b: (f32, usize)) -> Ordering {
    // Scores are finite (the `Embedding` invariant), so `total_cmp` agrees with the
    // numeric order once signed zeros are merged.
    normalise(b.0)
        .total_cmp(&normalise(a.0))
        .then(a.1.cmp(&b.1))
}

/// Maps `-0.0` to `+0.0` and leaves every other score unchanged.
fn normalise(score: f32) -> f32 {
    // IEEE 754: -0.0 + 0.0 == +0.0; any non-zero value is unchanged.
    score + 0.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Embedder, FakeEmbedder};

    fn emb(values: &[f32]) -> Embedding {
        Embedding::new(values.to_vec()).unwrap()
    }

    fn keys<'a>(hits: &[Hit<'a, &'a str>]) -> Vec<&'a str> {
        hits.iter().map(|h| *h.key).collect()
    }

    /// Index over 2-d unit vectors at the given angles (degrees) from the x axis.
    fn angled(entries: &[(&'static str, f32)]) -> FlatIndex<&'static str> {
        let mut index = FlatIndex::new(2);
        for &(key, deg) in entries {
            let r = deg.to_radians();
            index.insert(key, emb(&[r.cos(), r.sin()])).unwrap();
        }
        index
    }

    #[test]
    fn search_orders_by_score_desc() {
        // Inserted in an order that is neither ascending nor descending by score.
        let index = angled(&[("b", 40.0), ("d", 120.0), ("a", 10.0), ("c", 80.0)]);
        assert_eq!(index.len(), 4);
        let q = emb(&[1.0, 0.0]);

        let hits = index.search(&q, 4).unwrap();
        assert_eq!(keys(&hits), ["a", "b", "c", "d"]);
        assert_eq!(
            hits.iter().map(|h| h.position).collect::<Vec<_>>(),
            [2, 0, 3, 1]
        );
        for pair in hits.windows(2) {
            assert!(pair[0].score > pair[1].score, "{pair:?}");
        }
        for h in &hits {
            let (_, e) = index.iter().nth(h.position).unwrap();
            assert!((h.score - q.dot(e).unwrap()).abs() < 1e-6);
        }
        assert!((hits[0].score - 10.0_f32.to_radians().cos()).abs() < 1e-6);
        assert!(hits[3].score < 0.0);

        // Top-k with k < len is the same prefix.
        let top2 = index.search(&q, 2).unwrap();
        assert_eq!(keys(&top2), ["a", "b"]);
        let top1 = index.search(&q, 1).unwrap();
        assert_eq!(keys(&top1), ["a"]);
    }

    #[test]
    fn ties_break_by_insertion_order() {
        let mut index = FlatIndex::new(2);
        // "x1", "x2", "x3" have identical embeddings; "y" scores higher, "z" lower.
        index.insert("x1", emb(&[1.0, 1.0])).unwrap();
        index.insert("z", emb(&[-1.0, 0.0])).unwrap();
        index.insert("x2", emb(&[1.0, 1.0])).unwrap();
        index.insert("y", emb(&[0.0, 1.0])).unwrap();
        index.insert("x3", emb(&[1.0, 1.0])).unwrap();
        let q = emb(&[0.1, 1.0]);

        let hits = index.search(&q, 5).unwrap();
        assert_eq!(keys(&hits), ["y", "x1", "x2", "x3", "z"]);
        // Truncation keeps the earliest of the tied entries, every time.
        for _ in 0..3 {
            assert_eq!(keys(&index.search(&q, 2).unwrap()), ["y", "x1"]);
            assert_eq!(keys(&index.search(&q, 3).unwrap()), ["y", "x1", "x2"]);
        }

        // All-equal scores: plain insertion order, and `best` is the first entry.
        let mut same = FlatIndex::new(3);
        for key in ["p", "q", "r", "s", "t", "u", "v", "w"] {
            same.insert(key, emb(&[0.0, 2.0, 0.0])).unwrap();
        }
        let q = emb(&[1.0, 1.0, 1.0]);
        assert_eq!(
            keys(&same.search(&q, 8).unwrap()),
            ["p", "q", "r", "s", "t", "u", "v", "w"]
        );
        assert_eq!(keys(&same.search(&q, 3).unwrap()), ["p", "q", "r"]);
        assert_eq!(*same.best(&q).unwrap().unwrap().key, "p");
    }

    #[test]
    fn zero_scores_of_either_sign_tie() {
        // `total_cmp` orders -0.0 below +0.0. Scores are normalised so that an
        // orthogonal entry scoring -0.0 still ties with one scoring +0.0 and falls
        // back to insertion order.
        assert_eq!(rank((-0.0, 0), (0.0, 1)), Ordering::Less);
        assert_eq!(rank((0.0, 0), (-0.0, 1)), Ordering::Less);
        assert_eq!(rank((-0.0, 1), (0.0, 0)), Ordering::Greater);
        assert_eq!(normalise(-0.0).to_bits(), 0.0_f32.to_bits());
        assert_eq!(normalise(0.5), 0.5);
        // Higher score first, then lower position.
        assert_eq!(rank((0.9, 5), (0.1, 0)), Ordering::Less);
        assert_eq!(rank((0.1, 0), (0.9, 5)), Ordering::Greater);
        assert_eq!(rank((0.3, 2), (0.3, 2)), Ordering::Equal);
    }

    #[test]
    fn k_larger_than_len_and_k_zero() {
        let index = angled(&[("a", 0.0), ("b", 30.0), ("c", 60.0)]);
        let q = emb(&[1.0, 0.0]);
        assert_eq!(keys(&index.search(&q, 10).unwrap()), ["a", "b", "c"]);
        assert_eq!(keys(&index.search(&q, 3).unwrap()), ["a", "b", "c"]);
        assert_eq!(
            keys(&index.search(&q, usize::MAX).unwrap()),
            ["a", "b", "c"]
        );
        assert!(index.search(&q, 0).unwrap().is_empty());

        let empty: FlatIndex<&str> = FlatIndex::new(2);
        assert!(empty.search(&q, 5).unwrap().is_empty());
        assert!(empty.search(&q, 0).unwrap().is_empty());
    }

    #[test]
    fn dimension_mismatch_is_error() {
        let mut index = FlatIndex::new(3);
        assert_eq!(index.dim(), 3);
        let err = index.insert("short", emb(&[1.0, 0.0])).unwrap_err();
        assert!(
            matches!(
                err,
                EmbedError::DimensionMismatch {
                    expected: 3,
                    got: 2
                }
            ),
            "{err:?}"
        );
        assert!(index.is_empty(), "a rejected insert must not be stored");

        index.insert("ok", emb(&[1.0, 0.0, 0.0])).unwrap();
        assert_eq!(index.len(), 1);

        let long = emb(&[1.0, 0.0, 0.0, 0.0]);
        for err in [
            index.search(&long, 1).unwrap_err(),
            index.search(&long, 0).unwrap_err(),
            index.best(&long).unwrap_err(),
        ] {
            assert!(
                matches!(
                    err,
                    EmbedError::DimensionMismatch {
                        expected: 3,
                        got: 4
                    }
                ),
                "{err:?}"
            );
        }

        // The query dimension is checked even when the index is empty.
        let empty: FlatIndex<&str> = FlatIndex::new(3);
        assert!(matches!(
            empty.best(&long),
            Err(EmbedError::DimensionMismatch {
                expected: 3,
                got: 4
            })
        ));

        // A zero-dimension index accepts nothing.
        let mut zero: FlatIndex<&str> = FlatIndex::new(0);
        assert!(matches!(
            zero.insert("x", emb(&[1.0])),
            Err(EmbedError::DimensionMismatch {
                expected: 0,
                got: 1
            })
        ));
    }

    #[test]
    fn best_on_empty_is_none() {
        let index: FlatIndex<u32> = FlatIndex::new(2);
        assert!(index.is_empty());
        assert_eq!(index.len(), 0);
        assert!(index.best(&emb(&[1.0, 0.0])).unwrap().is_none());

        // And on a non-empty index it equals search(query, 1).
        let index = angled(&[("far", 90.0), ("near", 5.0)]);
        let q = emb(&[1.0, 0.0]);
        let best = index.best(&q).unwrap().unwrap();
        let first = index.search(&q, 1).unwrap()[0];
        assert_eq!((*best.key, best.position), (*first.key, first.position));
        assert_eq!(best.score.to_bits(), first.score.to_bits());
        assert_eq!((*best.key, best.position), ("near", 1));
    }

    #[test]
    fn remove_where_preserves_order() {
        let mut index = FlatIndex::new(2);
        for (i, key) in ["a", "b", "c", "d", "e", "f"].into_iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            index.insert(key, emb(&[1.0, i as f32])).unwrap();
        }
        let removed = index.remove_where(|k| matches!(*k, "b" | "e" | "zzz"));
        assert_eq!(removed, 2);
        assert_eq!(index.len(), 4);
        let remaining: Vec<&str> = index.iter().map(|(k, _)| *k).collect();
        assert_eq!(remaining, ["a", "c", "d", "f"]);
        // Embeddings stay attached to their keys.
        for (key, e) in index.iter() {
            let i = ["a", "b", "c", "d", "e", "f"]
                .iter()
                .position(|k| k == key)
                .unwrap();
            #[allow(clippy::cast_precision_loss)]
            let want = emb(&[1.0, i as f32]);
            assert_eq!(e, &want);
        }
        // Positions in search results reflect the compacted order.
        let q = emb(&[0.0, 1.0]);
        let hits = index.search(&q, 4).unwrap();
        assert_eq!(keys(&hits), ["f", "d", "c", "a"]);
        assert_eq!(
            hits.iter().map(|h| h.position).collect::<Vec<_>>(),
            [3, 2, 1, 0]
        );

        assert_eq!(index.remove_where(|_| false), 0);
        assert_eq!(index.len(), 4);
        assert_eq!(index.remove_where(|_| true), 4);
        assert!(index.is_empty());
        assert_eq!(index.remove_where(|_| true), 0);
    }

    #[test]
    fn fake_embedder_paraphrase_ranks_first() {
        let e = FakeEmbedder::new(256).unwrap();
        let descriptions = [
            "compute the area of a rectangle from its width and height",
            "find the hypotenuse of a right triangle",
            "count how many apples are left in the basket",
        ];
        let mut index = FlatIndex::new(e.dim());
        for (d, v) in descriptions.iter().zip(e.embed(&descriptions).unwrap()) {
            index.insert(*d, v).unwrap();
        }
        let cases = [
            ("rectangle area given height and width", 0),
            ("right triangle: what is the hypotenuse length?", 1),
            ("apples remaining in a basket", 2),
        ];
        for (query, want) in cases {
            let q = e.embed_one(query).unwrap();
            let hits = index.search(&q, 3).unwrap();
            assert_eq!(hits.len(), 3);
            assert_eq!(*hits[0].key, descriptions[want], "query {query:?}");
            assert_eq!(hits[0].position, want);
            assert!(hits[0].score > hits[1].score, "query {query:?}: {hits:?}");
            assert_eq!(*index.best(&q).unwrap().unwrap().key, descriptions[want]);
        }
    }
}

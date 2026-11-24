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
    /// the rest. `pred` is called once per entry, in order. Returns how many entries were
    /// removed.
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
        self.check_query(query)?;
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

    /// The single best entry for `query`: the same hit as the first result of
    /// [`search(query, 1)`](FlatIndex::search), or `None` if the index is empty.
    ///
    /// One pass with no allocation. A later entry replaces the current best only if
    /// it scores strictly higher, so the earliest entry wins ties.
    ///
    /// # Errors
    /// [`EmbedError::DimensionMismatch`] if `query.dim() != self.dim()`.
    pub fn best(&self, query: &Embedding) -> Result<Option<Hit<'_, K>>, EmbedError> {
        self.check_query(query)?;
        let mut best: Option<Hit<'_, K>> = None;
        for (position, (key, e)) in self.entries.iter().enumerate() {
            let score = normalise(query.dot(e)?);
            if best.is_none_or(|b| score.total_cmp(&b.score).is_gt()) {
                best = Some(Hit {
                    key,
                    score,
                    position,
                });
            }
        }
        Ok(best)
    }

    fn check_query(&self, query: &Embedding) -> Result<(), EmbedError> {
        if query.dim() == self.dim {
            Ok(())
        } else {
            Err(EmbedError::DimensionMismatch {
                expected: self.dim,
                got: query.dim(),
            })
        }
    }

    /// The entries in insertion order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&K, &Embedding)> {
        self.entries.iter().map(|(k, e)| (k, e))
    }

    /// The keys in insertion order, mutably; embeddings and order stay as they are.
    ///
    /// The caller must not change the part of a key its embedding was computed from (e.g.
    /// a description), or searches would rank that entry by a stale embedding.
    pub fn keys_mut(&mut self) -> impl ExactSizeIterator<Item = &mut K> {
        self.entries.iter_mut().map(|(k, _)| k)
    }

    /// Consumes the index and returns its keys in insertion order.
    pub fn into_keys(self) -> impl ExactSizeIterator<Item = K> {
        self.entries.into_iter().map(|(k, _)| k)
    }
}

/// Search order on `(score, position)` pairs: higher score first, then earlier
/// position.
///
/// Expects scores already passed through [`normalise`]. Scores are finite (the
/// `Embedding` invariant), so `total_cmp` then agrees with the numeric order.
fn rank(a: (f32, usize), b: (f32, usize)) -> Ordering {
    b.0.total_cmp(&a.0).then(a.1.cmp(&b.1))
}

/// Maps `-0.0` to `+0.0` and leaves every other score unchanged.
///
/// `total_cmp` orders `-0.0` below `+0.0`, which would split a tie. `Embedding::dot`
/// cannot currently return `-0.0`; this guards against a future change to it.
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

    /// IS1 hook (§2.2.2; spec M5/01 A13): `search(query, 2)` returns the two best scores, best
    /// first, so the top-2 margin is their difference. No new API is needed.
    #[test]
    fn search_top2_gives_best_two_scores_and_margin() {
        let index = angled(&[
            ("far", 90.0),
            ("second", 30.0),
            ("best", 10.0),
            ("third", 60.0),
        ]);
        let q = emb(&[1.0, 0.0]);
        let hits = index.search(&q, 2).unwrap();
        assert_eq!(keys(&hits), ["best", "second"]);
        let (best, second) = (10.0_f32.to_radians().cos(), 30.0_f32.to_radians().cos());
        assert!((hits[0].score - best).abs() < 1e-6, "{hits:?}");
        assert!((hits[1].score - second).abs() < 1e-6, "{hits:?}");
        let margin = hits[0].score - hits[1].score;
        assert!((margin - (best - second)).abs() < 1e-6, "{margin}");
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
        let (neg, pos) = (normalise(-0.0), normalise(0.0));
        assert_eq!(rank((neg, 0), (pos, 1)), Ordering::Less);
        assert_eq!(rank((pos, 0), (neg, 1)), Ordering::Less);
        assert_eq!(rank((neg, 1), (pos, 0)), Ordering::Greater);
        assert_eq!(normalise(-0.0).to_bits(), 0.0_f32.to_bits());
        assert_eq!(normalise(0.5), 0.5);
        // Higher score first, then lower position.
        assert_eq!(rank((0.9, 5), (0.1, 0)), Ordering::Less);
        assert_eq!(rank((0.1, 0), (0.9, 5)), Ordering::Greater);
        assert_eq!(rank((0.3, 2), (0.3, 2)), Ordering::Equal);
    }

    fn positions<K>(hits: &[Hit<'_, K>]) -> Vec<usize> {
        hits.iter().map(|h| h.position).collect()
    }

    /// `best` must agree exactly with the first result of `search(q, 1)`.
    fn assert_best_matches_search<K: std::fmt::Debug>(index: &FlatIndex<K>, q: &Embedding) {
        let best = index.best(q).unwrap();
        let first = index.search(q, 1).unwrap().first().copied();
        match (best, first) {
            (None, None) => {}
            (Some(b), Some(f)) => {
                assert!(std::ptr::eq(b.key, f.key), "{b:?} vs {f:?}");
                assert_eq!(b.position, f.position);
                assert_eq!(b.score.to_bits(), f.score.to_bits());
            }
            other => panic!("best and search(q, 1) disagree: {other:?}"),
        }
    }

    #[test]
    fn many_identical_entries_keep_insertion_order() {
        // More entries than the small-slice threshold below which Rust's unstable sort
        // and selection fall back to (stable) insertion sort, so a comparator that
        // ignored positions would scramble the ties here.
        let mut index = FlatIndex::new(4);
        for i in 0..200_usize {
            index.insert(i, emb(&[1.0, 2.0, 3.0, 4.0])).unwrap();
        }
        let q = emb(&[0.5, -1.0, 2.0, 0.25]);
        let all = index.search(&q, 200).unwrap();
        assert_eq!(positions(&all), (0..200).collect::<Vec<_>>());
        assert!(all.iter().all(|h| *h.key == h.position));
        let top = index.search(&q, 50).unwrap();
        assert_eq!(positions(&top), (0..50).collect::<Vec<_>>());
        assert_best_matches_search(&index, &q);
        assert_eq!(index.best(&q).unwrap().unwrap().position, 0);
    }

    /// Minimal 64-bit LCG (Knuth's MMIX constants). Test-only, so no RNG crate.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 33
        }

        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next()).unwrap() % n
        }

        fn component(&mut self) -> f32 {
            // Small integers in -4..=4 make exact duplicates and ties likely.
            f32::from(u8::try_from(self.next() % 9).unwrap()) - 4.0
        }
    }

    fn random_embedding(rng: &mut Lcg, dim: usize) -> Embedding {
        loop {
            let v: Vec<f32> = (0..dim).map(|_| rng.component()).collect();
            if let Ok(e) = Embedding::new(v) {
                return e;
            }
        }
    }

    #[test]
    fn search_matches_stable_reference_sort() {
        let mut rng = Lcg(0x5eed_1234_abcd_ef01);
        let dim = 5;
        let palette: Vec<Embedding> = (0..12).map(|_| random_embedding(&mut rng, dim)).collect();
        let mut index = FlatIndex::new(dim);
        for i in 0..300_usize {
            let e = palette[rng.below(palette.len())].clone();
            index.insert(i, e).unwrap();
        }
        let len = index.len();

        for _ in 0..8 {
            let q = random_embedding(&mut rng, dim);
            // Reference: score every entry, then a *stable* sort by score alone, which
            // keeps equal scores in insertion order.
            let mut reference: Vec<(f32, usize)> = index
                .iter()
                .enumerate()
                .map(|(pos, (_, e))| (normalise(q.dot(e).unwrap()), pos))
                .collect();
            reference.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut distinct: Vec<u32> = reference.iter().map(|r| r.0.to_bits()).collect();
            distinct.dedup();
            assert!(
                distinct.len() <= 12,
                "expected many ties: {}",
                distinct.len()
            );

            for k in [1, 7, 50, len] {
                let hits = index.search(&q, k).unwrap();
                let want = &reference[..k];
                assert_eq!(
                    positions(&hits),
                    want.iter().map(|r| r.1).collect::<Vec<_>>(),
                    "k = {k}"
                );
                for (h, (score, _)) in hits.iter().zip(want) {
                    assert_eq!(h.score.to_bits(), score.to_bits());
                    assert_eq!(*h.key, h.position);
                }
            }
            assert_best_matches_search(&index, &q);
        }
    }

    #[test]
    fn hit_is_copy_for_non_copy_keys() {
        let mut index: FlatIndex<String> = FlatIndex::new(2);
        index.insert("first".to_owned(), emb(&[1.0, 0.0])).unwrap();
        index.insert("second".to_owned(), emb(&[0.0, 1.0])).unwrap();
        let q = emb(&[1.0, 0.2]);
        let hit = index.best(&q).unwrap().unwrap();
        let copy = hit; // A move if `Hit<'_, String>` were not `Copy`.
        assert_eq!(hit.key, "first");
        assert_eq!(copy.key, hit.key);
        assert_eq!(copy.position, hit.position);
        assert_eq!(copy.score.to_bits(), hit.score.to_bits());
        assert_best_matches_search(&index, &q);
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
    fn keys_mut_edits_in_place() {
        let index = angled(&[("a", 10.0), ("b", 40.0), ("c", 80.0)]);
        let mut edited: FlatIndex<(&str, u32)> = FlatIndex::new(2);
        for (key, e) in index.iter() {
            edited.insert((*key, 0), e.clone()).unwrap();
        }
        let q = emb(&[1.0, 0.3]);
        let ranked = |i: &FlatIndex<(&'static str, u32)>| -> Vec<(&str, usize, u32)> {
            let hits = i.search(&q, 3).unwrap();
            hits.iter()
                .map(|h| (h.key.0, h.position, h.score.to_bits()))
                .collect()
        };
        let before = ranked(&edited);
        for (i, key) in edited.keys_mut().enumerate() {
            key.1 = u32::try_from(i).unwrap() + 1;
        }
        assert_eq!(edited.len(), 3);
        let keys: Vec<_> = edited.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            keys,
            [("a", 1), ("b", 2), ("c", 3)],
            "order kept, edits applied"
        );
        for ((_, e), (_, want)) in edited.iter().zip(index.iter()) {
            assert_eq!(e, want, "embeddings unchanged");
        }
        assert_eq!(ranked(&edited), before, "search results unchanged");
    }

    #[test]
    fn into_keys_in_insertion_order() {
        let mut index = angled(&[("d", 120.0), ("a", 10.0), ("c", 80.0), ("b", 40.0)]);
        let keys: Vec<&str> = index.clone().into_keys().collect();
        assert_eq!(keys, ["d", "a", "c", "b"]);
        assert_eq!(index.clone().into_keys().len(), 4);

        assert_eq!(index.remove_where(|k| *k == "a"), 1);
        let keys: Vec<&str> = index.into_keys().collect();
        assert_eq!(keys, ["d", "c", "b"]);
        assert_eq!(FlatIndex::<u8>::new(2).into_keys().count(), 0);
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

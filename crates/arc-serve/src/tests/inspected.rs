//! M5/10b2 B6: IS1's scoring of an inspected store ([`InspectedKeys`]) is `score_keys`'s, on
//! the same vectors: the best entry's score equals [`Scores::select`]'s `best`, keys grouped by
//! template, the template registered before the seed query (as `CacheStore::load` does).

use std::sync::Arc;

use arc_build::store::StoredEntry;
use arc_build::{EntryRecord, Kind};
use arc_core::DescriptionRegistry;
use arc_embed::{Embedder, FakeEmbedder};

use super::{PROFILE, entry, scalar};
use crate::{Calibration, InspectedKeys, Score, score_keys};

/// `record` as `CacheStore::inspect` returns it, its seed query `query`.
fn stored(record: &EntryRecord, query: &str) -> StoredEntry {
    StoredEntry {
        template: record.template.clone(),
        query: query.to_owned(),
        root: record.root.clone(),
        parameters: record.parameters.clone(),
        contracts: record.contracts.clone(),
        answer_output: record.answer_output.clone(),
        tested: record.tested.clone(),
    }
}

/// The loaded registry `CacheStore::load` builds for `entries` (template, then query, each
/// entry in order) and the inspected entries for the same keys.
fn both(
    embedder: &Arc<dyn Embedder>,
    entries: &[(&str, &str)],
) -> (DescriptionRegistry<Arc<EntryRecord>>, Vec<StoredEntry>) {
    let mut registry = DescriptionRegistry::new(Arc::clone(embedder), 0.5).unwrap();
    let mut inspected = Vec::new();
    for (template, query) in entries {
        let record = entry(template, vec![scalar(Kind::Integer)]).build();
        inspected.push(stored(&record, query));
        registry
            .register(template.to_owned(), Arc::clone(&record))
            .unwrap();
        registry.register(query.to_owned(), record).unwrap();
    }
    (registry, inspected)
}

const QUESTIONS: [&str; 5] = [
    "Maya picks 30 apples in the morning and half as many later. How many in total?",
    "In the morning Maya picks 24 apples. How many apples does she pick?",
    "Lena picks 10 pears and 2 times as many plums. How many fruits?",
    "What is the capital of France?",
    "",
];

#[test]
fn the_best_score_is_score_keys_best_on_the_same_vectors() {
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(64).unwrap());
    let cal = Calibration::new(PROFILE, 0.5, 0.0).unwrap();
    for entries in [
        vec![(
            "Maya picks {{1}} apples in the morning and {{2}} times as many later.",
            "Maya picks 24 apples in the morning and 0.5 times as many later.",
        )],
        vec![
            (
                "Maya picks {{1}} apples in the morning and {{2}} times as many later.",
                "Maya picks 24 apples in the morning and 0.5 times as many later.",
            ),
            (
                "Lena picks {{1}} pears and {{2}} times as many plums. How many fruits?",
                "Lena picks 10 pears and 2 times as many plums. How many fruits?",
            ),
        ],
    ] {
        let (registry, inspected) = both(&embedder, &entries);
        let keys = InspectedKeys::new(Arc::clone(&embedder), &inspected).unwrap();
        assert_eq!(keys.entries(), entries.len());
        for question in QUESTIONS {
            let scores = score_keys(&registry, question).unwrap();
            let want = scores.select(&cal).best;
            let got = keys.best(question).unwrap();
            assert_eq!(got, want, "{question:?}");
            // Bit-equal, not only close: the same code on the same vectors.
            assert_eq!(
                got.map(|s| s.score.to_bits()),
                want.map(|s| s.score.to_bits())
            );
        }
    }
}

#[test]
fn the_entry_score_is_its_better_key() {
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(64).unwrap());
    let template = "alpha beta {{1}}";
    let query = "gamma delta 3";
    let (_, inspected) = both(&embedder, &[(template, query)]);
    let keys = InspectedKeys::new(Arc::clone(&embedder), &inspected).unwrap();
    let cos = |a: &str, b: &str| {
        let (a, b) = (
            embedder.embed_one(a).unwrap(),
            embedder.embed_one(b).unwrap(),
        );
        a.dot(&b).unwrap()
    };
    for question in ["gamma delta 3", "alpha beta 7", "alpha delta"] {
        let want = cos(question, template).max(cos(question, query));
        let got = keys.best(question).unwrap().unwrap();
        assert_eq!(got.entry, 0);
        assert!(
            (got.score - want).abs() < 1e-6,
            "{question}: {got:?} vs {want}"
        );
    }
    // No entry: no score, and nothing is embedded.
    let none = InspectedKeys::new(Arc::clone(&embedder), &[]).unwrap();
    assert_eq!(
        (none.entries(), none.best("x").unwrap()),
        (0, None::<Score>)
    );
}

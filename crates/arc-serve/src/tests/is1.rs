//! D2: IS1 as a pure function, and every key scored against a registry.

use std::collections::HashMap;
use std::sync::Arc;

use arc_core::{DescriptionRegistry, SCORE_TOLERANCE};
use arc_embed::{EmbedError, Embedder, Embedding};

use super::{PROFILE, entry, scalar};
use crate::{Calibration, Reason, Score as EntryScore, Scores, score_keys};
use arc_build::Kind;

fn cal(min_score: f64, min_margin: f64) -> Calibration {
    Calibration::new(PROFILE, min_score, min_margin).unwrap()
}

/// IS1 on hand-made key scores (entries 0..=max), the outcome as an entry index.
#[derive(Debug)]
struct Picked {
    outcome: Result<usize, Reason>,
    best: Option<EntryScore>,
    runner_up: Option<EntryScore>,
    margin: Option<f32>,
}

fn select(keys: &[(usize, f32)], calibration: &Calibration) -> Picked {
    let n = keys.iter().map(|k| k.0 + 1).max().unwrap_or(0);
    let entries: Vec<_> = (0..n)
        .map(|i| entry(&format!("e{i} {{{{1}}}}"), vec![scalar(Kind::Integer)]).build())
        .collect();
    let keys = (keys.iter()).map(|&(entry, score)| EntryScore { entry, score });
    let scores = Scores::from_parts(keys.collect(), entries);
    let s = scores.select(calibration);
    let index = |e| {
        scores
            .entries()
            .iter()
            .position(|x| Arc::ptr_eq(x, e))
            .unwrap()
    };
    Picked {
        outcome: s.outcome.map(index),
        best: s.best,
        runner_up: s.runner_up,
        margin: s.margin,
    }
}

#[test]
fn no_entries_is_no_entry() {
    let s = select(&[], &cal(0.5, 0.1));
    assert_eq!(s.outcome, Err(Reason::NoEntry));
    assert_eq!((s.best, s.runner_up, s.margin), (None, None, None));
}

#[test]
fn one_entry_has_no_margin_and_matches_on_the_threshold() {
    let s = select(&[(0, 0.6), (0, 0.9)], &cal(0.8, 0.5));
    assert_eq!(s.outcome, Ok(0));
    assert_eq!(
        s.best,
        Some(EntryScore {
            entry: 0,
            score: 0.9
        })
    );
    assert_eq!((s.runner_up, s.margin), (None, None));
}

#[test]
fn two_keys_of_one_entry_never_compete() {
    // The seed query and the template of one entry score almost the same: not ambiguous.
    let s = select(&[(0, 0.90), (0, 0.899)], &cal(0.8, 0.1));
    assert_eq!((s.outcome, s.margin), (Ok(0), None));
    // With another entry, the runner-up is that entry, not the best entry's other key.
    let s = select(&[(0, 0.90), (0, 0.899), (1, 0.5), (1, 0.4)], &cal(0.8, 0.3));
    assert_eq!(s.outcome, Ok(0));
    assert_eq!(
        s.runner_up,
        Some(EntryScore {
            entry: 1,
            score: 0.5
        })
    );
    assert!(matches!(s.margin, Some(l) if (l - 0.4).abs() < 1e-6));
}

#[test]
fn a_runner_up_within_the_margin_is_ambiguous() {
    let s = select(&[(0, 0.9), (1, 0.85)], &cal(0.8, 0.1));
    assert_eq!(s.outcome, Err(Reason::AmbiguousMatch));
    assert_eq!(
        s.best,
        Some(EntryScore {
            entry: 0,
            score: 0.9
        })
    );
    assert_eq!(
        s.runner_up,
        Some(EntryScore {
            entry: 1,
            score: 0.85
        })
    );
    // A wider lead matches.
    let s = select(&[(0, 0.9), (1, 0.85)], &cal(0.8, 0.04));
    assert_eq!(s.outcome, Ok(0));
}

#[test]
fn the_best_entry_wins_whatever_its_key_order() {
    let s = select(&[(0, 0.2), (1, 0.3), (0, 0.4), (1, 0.95)], &cal(0.8, 0.1));
    assert_eq!(s.outcome, Ok(1));
    assert_eq!(
        s.runner_up,
        Some(EntryScore {
            entry: 0,
            score: 0.4
        })
    );
}

#[test]
fn a_lead_equal_to_the_margin_matches() {
    // 0.75 - 0.5 = 0.25 exactly in f32.
    let s = select(&[(0, 0.75), (1, 0.5)], &cal(0.5, 0.25));
    assert_eq!((s.outcome, s.margin), (Ok(0), Some(0.25)));
    let s = select(&[(0, 0.75), (1, 0.5)], &cal(0.5, 0.2501));
    assert_eq!(s.outcome, Err(Reason::AmbiguousMatch));
}

#[test]
fn a_distinct_tie_always_misses_even_with_no_margin() {
    let s = select(&[(0, 0.9), (1, 0.9)], &cal(0.5, 0.0));
    assert_eq!(s.outcome, Err(Reason::AmbiguousMatch));
    assert_eq!(
        s.best.map(|b| b.entry),
        Some(0),
        "the earlier entry is reported best"
    );
    assert_eq!(s.margin, Some(0.0));
    // The smallest lead above a tie matches with no margin.
    let s = select(&[(0, 0.9), (1, 0.9_f32.next_down())], &cal(0.5, 0.0));
    assert_eq!(s.outcome, Ok(0));
}

#[test]
fn the_threshold_is_d49s_rule() {
    let one = |score: f32| select(&[(0, score)], &cal(0.5, 0.0)).outcome;
    assert_eq!(one(0.5), Ok(0));
    assert_eq!(one(0.5_f32.next_down()), Ok(0), "one ULP low still meets");
    assert_eq!(one(0.5 - SCORE_TOLERANCE), Ok(0));
    assert_eq!(
        one((0.5 - SCORE_TOLERANCE).next_down()),
        Err(Reason::BelowThreshold)
    );
    assert_eq!(one(0.4999), Err(Reason::BelowThreshold));
}

#[test]
fn below_threshold_comes_before_ambiguity() {
    let s = select(&[(0, 0.3), (1, 0.3)], &cal(0.5, 0.1));
    assert_eq!(s.outcome, Err(Reason::BelowThreshold));
}

#[test]
fn nan_scores_never_match() {
    let s = select(&[(0, f32::NAN)], &cal(-1.0, 0.0));
    assert_eq!(s.outcome, Err(Reason::BelowThreshold));
    // A NaN key does not hide its entry's other key, nor displace a better entry.
    let s = select(&[(0, f32::NAN), (0, 0.9), (1, f32::NAN)], &cal(0.5, 0.1));
    assert_eq!(
        s.best,
        Some(EntryScore {
            entry: 0,
            score: 0.9
        })
    );
    assert_eq!(
        s.outcome,
        Err(Reason::AmbiguousMatch),
        "a NaN runner-up errs towards S"
    );
}

/// Maps exact texts to chosen unit vectors, so scores are exact dot products.
#[derive(Debug)]
struct ExactEmbedder(HashMap<&'static str, [f32; 3]>);

impl Embedder for ExactEmbedder {
    fn dim(&self) -> usize {
        3
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        texts
            .iter()
            .map(|t| match self.0.get(t) {
                Some(v) => Embedding::from_unit(v.to_vec()),
                None => Err(EmbedError::backend(format!("no vector for {t:?}"))),
            })
            .collect()
    }
}

#[test]
fn every_key_is_scored_in_registration_order_and_grouped_by_entry() {
    let embedder = ExactEmbedder(HashMap::from([
        ("apples {{1}}", [1.0, 0.0, 0.0]),
        ("apples 5", [0.6, 0.8, 0.0]),
        ("pears {{1}}", [0.0, 0.0, 1.0]),
        ("pears 7", [0.0, 0.6, 0.8]),
        ("question", [0.0, 1.0, 0.0]),
    ]));
    let mut registry = DescriptionRegistry::new(Arc::new(embedder), 0.99).unwrap();
    let apples = entry("apples {{1}}", vec![scalar(Kind::Integer)]).build();
    let pears = entry("pears {{1}}", vec![scalar(Kind::Integer)]).build();
    registry
        .register("apples {{1}}", Arc::clone(&apples))
        .unwrap();
    registry.register("apples 5", Arc::clone(&apples)).unwrap();
    registry
        .register("pears {{1}}", Arc::clone(&pears))
        .unwrap();
    registry.register("pears 7", Arc::clone(&pears)).unwrap();

    let scores = score_keys(&registry, "question").unwrap();
    // No threshold filter: the registry's 0.99 drops nothing.
    let got: Vec<(usize, f32)> = scores.keys().iter().map(|k| (k.entry, k.score)).collect();
    let want = [(0, 0.0), (0, 0.8), (1, 0.0), (1, 0.6)];
    assert_eq!(got.len(), want.len());
    for ((e, s), (we, ws)) in got.iter().zip(want) {
        assert_eq!(*e, we);
        assert!((s - ws).abs() < 1e-6, "{s} vs {ws}");
    }
    assert_eq!(scores.entries().len(), 2);
    assert!(Arc::ptr_eq(&scores.entries()[0], &apples));
    assert!(Arc::ptr_eq(&scores.entries()[1], &pears));

    let s = scores.select(&cal(0.7, 0.1));
    assert!(Arc::ptr_eq(s.outcome.unwrap(), &apples));
    assert!(matches!(s.margin, Some(l) if (l - 0.2).abs() < 1e-6));
}

#[test]
fn an_empty_registry_scores_nothing() {
    let registry = DescriptionRegistry::new(Arc::new(ExactEmbedder(HashMap::new())), 0.5).unwrap();
    let scores = score_keys(&registry, "anything").unwrap();
    assert!(scores.keys().is_empty() && scores.entries().is_empty());
}

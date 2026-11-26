//! IS1 (§2.2.2): find the entry the question is an instance of, by cosine similarity over the
//! entry keys (each entry's template and seed query, §2.2.1 registration). The paper searches
//! "with a threshold"; the margin over the best *other* entry and the tie rule are D67 c (D2,
//! user E3: the margin applies only between distinct entries).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use arc_build::EntryRecord;
use arc_core::{DescriptionRegistry, RegistryError, meets_threshold};

use crate::{Calibration, Reason};

/// A key's or an entry's score: the entry (an index into [`Scores::entries`]) and the cosine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Score {
    /// The entry's index.
    pub entry: usize,
    /// The cosine between the question and the key (for an entry, its better key).
    pub score: f32,
}

/// Every key of a registry scored against one question, in registration order, with the
/// entries they belong to (an entry = one record, two keys; grouped by template, which the
/// registry keeps unique). Made only by [`score_keys`], so every key's entry index is valid.
#[derive(Debug, Clone)]
pub struct Scores {
    keys: Vec<Score>,
    entries: Vec<Arc<EntryRecord>>,
}

/// IS1's decision and the numbers behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection<'a> {
    /// The matched entry, or why there is none.
    pub outcome: Result<&'a Arc<EntryRecord>, Reason>,
    /// The best entry (the earlier one on a tie), if any.
    pub best: Option<Score>,
    /// The best other entry, if any.
    pub runner_up: Option<Score>,
    /// The best score minus the runner-up's; `None` with at most one entry: there is no
    /// runner-up, so the margin is not applicable (user E3).
    pub margin: Option<f32>,
}

/// Scores `question` against **every** key of `registry` (no threshold, no top-k), in
/// registration order (D67 c, D2). One embedding of the question (none for an empty registry),
/// a cosine per key and the registry's sort (`O(k log k)`, spec Bounds).
///
/// # Errors
/// [`RegistryError::Embed`] if embedding the question fails.
///
/// # Blocking
/// Calls the synchronous embedder; async callers run it in a blocking task.
pub fn score_keys(
    registry: &DescriptionRegistry<Arc<EntryRecord>>,
    question: &str,
) -> Result<Scores, RegistryError> {
    let found = registry.search(question, registry.len())?;
    let by_key: HashMap<&str, f32> = found.iter().map(|r| (r.description, r.score)).collect();
    let mut entries: Vec<Arc<EntryRecord>> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut keys = Vec::with_capacity(registry.len());
    for (description, record) in registry.iter() {
        let next = entries.len();
        let entry = *index.entry(record.template.as_str()).or_insert(next);
        if entry == next {
            entries.push(Arc::clone(record));
        }
        let score = by_key.get(description).copied().unwrap_or(f32::NAN);
        keys.push(Score { entry, score });
    }
    Ok(Scores { keys, entries })
}

impl Scores {
    /// Each key's score, in registration order.
    pub fn keys(&self) -> &[Score] {
        &self.keys
    }

    /// The entries, in order of their first key.
    pub fn entries(&self) -> &[Arc<EntryRecord>] {
        &self.entries
    }

    /// Hand-made scores for tests: `entries` must cover every key's index.
    #[cfg(test)]
    pub(crate) fn from_parts(keys: Vec<Score>, entries: Vec<Arc<EntryRecord>>) -> Self {
        Self { keys, entries }
    }

    /// IS1's decision (D67 c, D2): an entry's score is the better of its keys (two keys of one
    /// entry never compete); no entries → `no-entry`; the best below `min_score` by
    /// [`meets_threshold`] → `below-threshold`; another entry tied with the best, or within
    /// `min_margin` of it (`!meets_threshold(lead, min_margin)`) → `ambiguous-match`; else the
    /// best entry. A NaN score never matches.
    pub fn select(&self, calibration: &Calibration) -> Selection<'_> {
        let mut by_entry = vec![f32::NAN; self.entries.len()];
        for key in &self.keys {
            if let Some(s) = by_entry.get_mut(key.entry) {
                *s = s.max(key.score);
            }
        }
        // The earlier entry keeps a tie; a NaN never displaces a number.
        let better = |best: Option<Score>, entry: usize, score: f32| match best {
            Some(b)
                if !b.score.is_nan() && score.partial_cmp(&b.score) != Some(Ordering::Greater) =>
            {
                Some(b)
            }
            _ => Some(Score { entry, score }),
        };
        let best = (by_entry.iter().enumerate()).fold(None, |b, (i, &s)| better(b, i, s));
        let runner_up = (by_entry.iter().enumerate())
            .filter(|&(i, _)| best.is_some_and(|b| b.entry != i))
            .fold(None, |b, (i, &s)| better(b, i, s));
        let margin = best.zip(runner_up).map(|(b, r)| b.score - r.score);
        let outcome = match (best, margin) {
            (None, _) => Err(Reason::NoEntry),
            (Some(b), _) if !meets_threshold(b.score, calibration.min_score()) => {
                Err(Reason::BelowThreshold)
            }
            (Some(_), Some(lead))
                if lead <= 0.0 || !meets_threshold(lead, calibration.min_margin()) =>
            {
                Err(Reason::AmbiguousMatch)
            }
            (Some(b), _) => self.entries.get(b.entry).ok_or(Reason::NoEntry),
        };
        Selection {
            outcome,
            best,
            runner_up,
            margin,
        }
    }
}

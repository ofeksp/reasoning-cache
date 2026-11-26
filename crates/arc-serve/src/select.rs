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

/// One key's score: the entry it belongs to (an index into [`Scores::entries`]) and its cosine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyScore {
    /// The entry's index.
    pub entry: usize,
    /// The cosine between the question and this key.
    pub score: f32,
}

/// Every key of a registry scored against one question, in registration order, with the
/// entries they belong to (an entry = one record, two keys; grouped by template, which the
/// registry keeps unique).
#[derive(Debug, Clone)]
pub struct Scores {
    /// Each key's score, in registration order.
    pub keys: Vec<KeyScore>,
    /// The entries, in order of their first key.
    pub entries: Vec<Arc<EntryRecord>>,
}

/// One entry's score: the better of its keys.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntryScore {
    /// The entry's index.
    pub entry: usize,
    /// Its score.
    pub score: f32,
}

/// The margin of the best entry over the best other entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Margin {
    /// At most one entry: there is no runner-up (user E3), reported as such.
    NotApplicable,
    /// The best score minus the runner-up's.
    Lead(f32),
}

/// IS1's decision and the numbers behind it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Selection {
    /// The matched entry's index, or why there is none.
    pub outcome: Result<usize, Reason>,
    /// The best entry (the earlier one on a tie), if any.
    pub best: Option<EntryScore>,
    /// The best other entry, if any.
    pub runner_up: Option<EntryScore>,
    /// The best entry's lead over the runner-up.
    pub margin: Margin,
}

/// Scores `question` against **every** key of `registry` (no threshold, no top-k), in
/// registration order (D67 c, D2). Linear in keys; embeds the question once (none for an
/// empty registry).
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
        keys.push(KeyScore { entry, score });
    }
    Ok(Scores { keys, entries })
}

/// IS1's decision on scored keys (D67 c, D2), pure: an entry's score is the better of its keys
/// (two keys of one entry never compete); no entries → `no-entry`; the best below `min_score`
/// by [`meets_threshold`] → `below-threshold`; another entry whose score is tied with the best,
/// or within `min_margin` of it (`!meets_threshold(lead, min_margin)`) → `ambiguous-match`;
/// else the best entry. A NaN score never matches.
pub fn select(keys: &[KeyScore], calibration: &Calibration) -> Selection {
    let mut entries: Vec<f32> = Vec::new();
    for key in keys {
        if entries.len() <= key.entry {
            entries.resize(key.entry + 1, f32::NAN);
        }
        entries[key.entry] = entries[key.entry].max(key.score);
    }
    // The earlier entry keeps a tie; a NaN never displaces a number.
    let better = |best: Option<EntryScore>, entry: usize, score: f32| match best {
        Some(b) if !b.score.is_nan() && score.partial_cmp(&b.score) != Some(Ordering::Greater) => {
            Some(b)
        }
        _ => Some(EntryScore { entry, score }),
    };
    let best = (entries.iter().enumerate()).fold(None, |b, (i, &s)| better(b, i, s));
    let runner_up = (entries.iter().enumerate())
        .filter(|&(i, _)| best.is_some_and(|b| b.entry != i))
        .fold(None, |b, (i, &s)| better(b, i, s));
    let margin = match (best, runner_up) {
        (Some(b), Some(r)) => Margin::Lead(b.score - r.score),
        _ => Margin::NotApplicable,
    };
    let outcome = match (best, margin) {
        (None, _) => Err(Reason::NoEntry),
        (Some(b), _) if !meets_threshold(b.score, calibration.min_score()) => {
            Err(Reason::BelowThreshold)
        }
        (Some(_), Margin::Lead(lead))
            if lead <= 0.0 || !meets_threshold(lead, calibration.min_margin()) =>
        {
            Err(Reason::AmbiguousMatch)
        }
        (Some(b), _) => Ok(b.entry),
    };
    Selection {
        outcome,
        best,
        runner_up,
        margin,
    }
}

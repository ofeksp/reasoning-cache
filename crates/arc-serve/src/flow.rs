//! One serve (paper §2.2.2 IS1–IS4, Figure 1's `serve`; D67 d, E2 and E7): the cache path,
//! cheapest step first, and S on any [`Reason`]. Figure 1 falls back to S on a miss or a
//! `CacheInvocationError`; which failures are reasons and which end the serve as an error is
//! this project's policy (E2: a transport or API error, a replay miss or a guard refusal of T
//! or S is never a fallback).

use std::sync::Arc;

use arc_build::{DispatchError, EntryRecord};
use arc_llm::MicroUsd;
use serde_json::Value;

use crate::check::{Coverage, Fallback, check};
use crate::error::ServeError;
use crate::model::{SourceAnswer, equivalence, extract};
use crate::money::ServeBudget;
use crate::run::{Dispatched, dispatch};
use crate::select::{Score, score_keys};
use crate::session::ServeSession;

/// IS1's numbers (D2): the best entry, the best other entry and their margin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matching {
    /// The best entry's score.
    pub best: Option<Score>,
    /// The best other entry's score.
    pub runner_up: Option<Score>,
    /// `best - runner_up`; `None` with at most one entry.
    pub margin: Option<f32>,
}

/// A cache answer (E7; IS4).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Hit {
    /// The entry's root description.
    pub root: String,
    /// The entry's template.
    pub template: String,
    /// T's extracted values, in slot order (integers canonical).
    pub values: Vec<Value>,
    /// Every named result the root stored (IS4).
    pub outputs: Value,
    /// The answer output's description.
    pub answer_output: String,
    /// Its value.
    pub answer: Value,
    /// The root's narration trace (IS4).
    pub narration: Vec<String>,
    /// Whether the values are a tested tuple (D6).
    pub coverage: Coverage,
}

/// S's answer after the cache path refused (E5).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct SourceFallback {
    /// Why the cache did not serve (its reason, D4's accounting, the value checks, a fault's
    /// cause).
    pub fallback: Fallback,
    /// S's answer.
    pub source: SourceAnswer,
}

/// What served the question.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The cache (E7).
    Hit(Box<Hit>),
    /// S (E5).
    Source(Box<SourceFallback>),
}

/// One answered serve.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Served {
    /// The cache's answer or S's.
    pub outcome: Outcome,
    /// IS1's numbers, when IS1 ran.
    pub matching: Option<Matching>,
    /// What the serve cost at the guard's prices: the cache path's settled calls, plus S's.
    pub cost: MicroUsd,
}

impl ServeSession {
    /// Serves `question` (E2), in this order, cheapest first: the question checks (non-blank,
    /// at most `max_query_bytes`: an input error, nothing sent); the per-serve cap (S's worst
    /// case kept aside, E6: refused before any call when over the cap); IS1; IS2 at round 0;
    /// D3, D5's size limit and D4 ([`check`]); IS3 and the output check ([`dispatch`]); D5's
    /// fast accept or T's equivalence call ([`equivalence`]); then a hit. Any [`crate::Reason`]
    /// on the way sends the question to S (sent at most once, within the cap).
    ///
    /// # Errors
    /// Every [`ServeError`]: nothing is served. A transport or API error, a replay miss or a
    /// guard refusal of T or S is an error, never a fallback (E2), and so is a dispatch that
    /// cannot run ([`ServeError::Busy`] while another serve's guest still runs).
    pub async fn serve(&self, question: &str) -> Result<Served, ServeError> {
        self.check_question(question)?;
        let budget = ServeBudget::new(self.cap, question, &self.client, &self.config)?;
        let mut matching = None;
        let fallback = match self.cache_path(question, &budget, &mut matching).await? {
            Ok(hit) => {
                let cost = budget.cache_spent();
                let outcome = Outcome::Hit(Box::new(hit));
                return Ok(Served {
                    outcome,
                    matching,
                    cost,
                });
            }
            Err(fallback) => fallback,
        };
        let cache_cost = budget.cache_spent();
        let source = budget.send_source().await?;
        let cost = cache_cost.saturating_add(source.cost);
        let outcome = Outcome::Source(Box::new(SourceFallback { fallback, source }));
        Ok(Served {
            outcome,
            matching,
            cost,
        })
    }

    /// E2's question checks: non-blank and at most `max_query_bytes` bytes.
    fn check_question(&self, question: &str) -> Result<(), ServeError> {
        let cap = self.config.max_query_bytes;
        let problems: Vec<String> = [
            (question.trim().is_empty()).then(|| "the question is empty".to_owned()),
            (question.len() > cap)
                .then(|| format!("the question is {} bytes, over {cap}", question.len())),
        ]
        .into_iter()
        .flatten()
        .collect();
        if problems.is_empty() {
            Ok(())
        } else {
            Err(ServeError::Input { problems })
        }
    }

    /// IS1 to the acceptance step: a hit, or the first reason to send the question to S.
    async fn cache_path(
        &self,
        question: &str,
        budget: &ServeBudget,
        matching: &mut Option<Matching>,
    ) -> Result<Result<Hit, Fallback>, ServeError> {
        let (entries, q) = (Arc::clone(&self.entries), question.to_owned());
        let handle =
            tokio::runtime::Handle::try_current().map_err(|e| ServeError::Runtime(Box::new(e)))?;
        let scores = handle
            .spawn_blocking(move || score_keys(&entries, &q))
            .await
            .map_err(|e| ServeError::Runtime(Box::new(e)))?
            .map_err(|e| ServeError::Embed(Box::new(e)))?;
        let selection = scores.select(&self.calibration);
        *matching = Some(Matching {
            best: selection.best,
            runner_up: selection.runner_up,
            margin: selection.margin,
        });
        let entry: Arc<EntryRecord> = match selection.outcome {
            Ok(entry) => Arc::clone(entry),
            Err(reason) => return Ok(Err(reason.into())),
        };
        let values = match extract(budget, &entry, question).await? {
            Ok(values) => values,
            Err(reason) => return Ok(Err(reason.into())),
        };
        let checked = match check(&entry, question, values, self.config.max_query_bytes) {
            Ok(checked) => checked,
            Err(fallback) => return Ok(Err(fallback)),
        };
        let run = dispatch(checked, &self.library, &self.env, &self.meter, budget);
        let Dispatched { answered, run } = match run.await.map_err(busy)? {
            Ok(dispatched) => dispatched,
            Err(fallback) => return Ok(Err(fallback)),
        };
        let served = match equivalence(budget, answered).await? {
            Ok(served) => served,
            Err(fallback) => return Ok(Err(fallback)),
        };
        let checked = served.checked();
        Ok(Ok(Hit {
            root: entry.root.clone(),
            template: entry.template.clone(),
            values: checked.values().to_vec(),
            outputs: run.outputs,
            answer_output: entry.answer_output.clone().unwrap_or_default(),
            answer: served.answer().clone(),
            narration: run.narration,
            coverage: checked.coverage(),
        }))
    }
}

/// A busy meter is its own error (08e1 review): the previous serve's guest, possibly of a
/// cancelled serve, still runs.
pub(crate) fn busy(e: ServeError) -> ServeError {
    match e {
        ServeError::Dispatch(DispatchError::MeterBusy(_)) => ServeError::Busy,
        e => e,
    }
}

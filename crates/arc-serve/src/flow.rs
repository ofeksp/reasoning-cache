//! One serve (paper §2.2.2 IS1–IS4, Figure 1's `serve`; D67 d, E2 and E7): the cache path,
//! cheapest step first, and S on any [`Reason`]. Figure 1 falls back to S on a miss or a
//! `CacheInvocationError`; which failures are reasons and which end the serve as an error is
//! this project's policy (E2: a transport or API error, a replay miss or a guard refusal of T
//! or S is never a fallback).
//!
//! Spans (M5/10b2 B1, D69 b, under D66's rule): `serve` around the whole serve (`outcome`
//! `hit`, `fallback` or `error`), then one per step that ran, each with its `outcome` (`ok`, a
//! [`Reason`] code or a [`ServeError`] code) and `ms`: `match` (IS1: `keys`, `entries`, the
//! outcome `selected` or the reason), `extract` (IS2), `check` (D3–D6: `coverage` and
//! `fast_accept` when it passed), `dispatch` (IS3: `fault`, the [`FaultClass`] code or
//! `none`), `equivalence` (E4: `verdict`; no span when the fast accept skipped the call) and
//! `source` (E5). The model calls' `complete` spans nest inside their step, and IS1's blocking
//! task runs inside `match` under the serve's subscriber. Every field is a fixed name, a count,
//! a boolean or a duration: never the question, a value, the answer, the narration or a reply
//! (those stay in 08g's stdout lines). [`Trace`] and the log record are unchanged.

use std::sync::Arc;
use std::time::Instant;

use arc_build::{DispatchError, EntryRecord};
use arc_llm::{MicroUsd, Role};
use serde_json::Value;
use tracing::field::{Empty, display};
use tracing::{Instrument as _, Span};

use crate::Reason;
use crate::check::{Accounting, Coverage, Fallback, FaultClass, ValueCheck, check};
use crate::error::ServeError;
use crate::log::{LogError, Written};
use crate::model::{SourceAnswer, equivalence, extract};
use crate::money::ServeBudget;
use crate::record::{Context, serve_record};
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
    /// D4's counts (all partnered on a hit).
    pub accounting: Accounting,
    /// Whether D5's fast accept served it (no equivalence call; else T's verdict was same).
    pub fast_accept: bool,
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
    /// What the serve cost: what the M2 guard settled for the cache path's calls, plus S's
    /// (M5/08f2, the 08e2 addition to F1).
    pub cost: MicroUsd,
    /// The same per role.
    pub role_cost: RoleCost,
    /// T's model (the client's T role).
    pub t_model: String,
}

/// One serve's cost per role (F1): what the M2 guard settled for each role's calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleCost {
    /// T's calls: the extraction, the equivalence call and the root's primitives.
    pub target: MicroUsd,
    /// S's call, when S was asked.
    pub source: Option<MicroUsd>,
}

/// What one serve learned on its way, kept whatever its result (an error keeps IS1's numbers
/// when IS1 ran): the serve record's source (F1). A field is `None` (or empty) when its step
/// did not run.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct Trace {
    /// The question was refused for its size (blank or over `max_query_bytes`).
    pub size_refused: bool,
    /// IS1's numbers.
    pub matching: Option<Matching>,
    /// Every key's score, in registration order (IS1).
    pub scores: Vec<f32>,
    /// The matched entry's root description and template.
    pub root: Option<String>,
    /// See [`Trace::root`].
    pub template: Option<String>,
    /// T's extracted values in slot order (raw text).
    pub values: Option<Value>,
    /// Per value, D3 and D4.
    pub value_checks: Vec<ValueCheck>,
    /// D4's counts.
    pub accounting: Option<Accounting>,
    /// Whether D5's fast accept applied.
    pub fast_accept: Option<bool>,
    /// T's equivalence verdict.
    pub equivalence: Option<EquivalenceVerdict>,
    /// D6's label.
    pub coverage: Option<Coverage>,
    /// E3's answer check.
    pub answer_check: Option<AnswerCheck>,
    /// Why the cache did not serve (also when S then failed).
    pub fallback: Option<Fallback>,
    /// The per-role cost, once the serve's budget was set up.
    pub cost: Option<RoleCost>,
    /// S's model, when S answered.
    pub s_model: Option<String>,
    /// S's answer line (raw text).
    pub s_answer: Option<String>,
    /// Milliseconds per step (`is1`, `is2`, `checks`, `is3`, `equivalence`, `source`,
    /// `total`).
    pub ms: Vec<(&'static str, u64)>,
}

/// T's equivalence verdict in the serve record (F1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EquivalenceVerdict {
    /// Same question (a hit, unless a later step refused).
    Same,
    /// A different question (`not-equivalent`).
    Different,
    /// T could not tell (`equivalence-uncertain`).
    Uncertain,
}

impl EquivalenceVerdict {
    /// The verdict's code in the serve record.
    pub fn code(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Different => "different",
            Self::Uncertain => "uncertain",
        }
    }
}

/// E3's answer check in the serve record (F1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnswerCheck {
    /// The answer output is there and within the answer contract.
    Ok,
    /// No answer output (`answer-missing`).
    AnswerMissing,
    /// The answer is outside its contract (`answer-kind`).
    AnswerKind,
}

impl AnswerCheck {
    /// The check's code in the serve record.
    pub fn code(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::AnswerMissing => "answer-missing",
            Self::AnswerKind => "answer-kind",
        }
    }
}

/// E2's size checks on a question (the one rule for [`ServeSession::serve`] and
/// [`crate::error_record`]'s digest): at most `cap` bytes, checked first on the raw input,
/// then non-blank. The problem, or `None` when the question may be asked (and hashed).
pub(crate) fn size_problem(question: &str, cap: usize) -> Option<String> {
    if question.len() > cap {
        Some(format!(
            "the question is {} bytes, over {cap}",
            question.len()
        ))
    } else if question.trim().is_empty() {
        Some("the question is empty".to_owned())
    } else {
        None
    }
}

/// What the serve log did with one serve's record (F4): never part of the serve's result.
#[derive(Debug)]
pub enum Logged {
    /// The session does not log.
    Off,
    /// Written, with the writer's marks.
    Written(Written),
    /// Not written; the answer or error stands (08g prints this).
    Failed(LogError),
}

/// One serve as [`ServeSession::serve`] returns it: the serve's own result, unchanged by the
/// log, beside what it learned and the log's outcome (F4: a log failure changes neither the
/// answer nor the error).
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub struct Serving {
    /// The answer, or why there is none.
    pub result: Result<Served, ServeError>,
    /// What the serve learned (the record's fields).
    pub trace: Trace,
    /// The log's outcome.
    pub log: Logged,
}

/// Milliseconds since `t`.
fn ms(t: Instant) -> u64 {
    u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Ends a step's span (B1): its `outcome`, a fixed name, and `ms` since `t`, which it returns.
/// It takes the span, so the span closes here, at the step's end (its close line's busy/idle
/// times then cover that step only, not the steps after it; Codex r1 #3).
fn end(span: Span, outcome: &'static str, t: Instant) -> u64 {
    let ms = ms(t);
    span.record("outcome", display(outcome));
    span.record("ms", ms);
    drop(span);
    ms
}

/// A step's outcome for its span: `ok`, the reason it sent the question to S, or the error.
fn step_outcome<T>(result: &Result<Result<T, Reason>, ServeError>) -> &'static str {
    match result {
        Ok(Ok(_)) => "ok",
        Ok(Err(reason)) => reason.code(),
        Err(e) => e.code(),
    }
}

/// D6's label as the `check` span names it.
fn coverage_code(coverage: Coverage) -> &'static str {
    match coverage {
        Coverage::Witnessed => "witnessed",
        Coverage::Extrapolated => "extrapolated",
    }
}

impl ServeSession {
    /// Serves `question` (E2), in this order, cheapest first: the question checks (non-blank,
    /// at most `max_query_bytes`: an input error, nothing sent); the per-serve cap (S's worst
    /// case kept aside, E6: refused before any call when over the cap); IS1; IS2 at round 0;
    /// D3, D5's size limit and D4 ([`check`]); IS3 and the output check ([`dispatch`]); D5's
    /// fast accept or T's equivalence call ([`equivalence`]); then a hit. Any [`Reason`]
    /// on the way sends the question to S (sent at most once, within the cap). A session that
    /// logs then appends the serve's record (F1), whatever the result.
    ///
    /// [`Serving::result`] holds every [`ServeError`]: nothing is served. A transport or API
    /// error, a replay miss or a guard refusal of T or S is an error, never a fallback (E2),
    /// and so is a dispatch that cannot run ([`ServeError::Busy`] while another serve's guest
    /// still runs). [`Serving::log`] is the log's outcome, apart from it.
    pub async fn serve(&self, question: &str) -> Serving {
        let start = Instant::now();
        let span = tracing::info_span!("serve", outcome = Empty, ms = Empty);
        let serving = async {
            let mut trace = Trace::default();
            let result = self.serve_traced(question, &mut trace).await;
            trace.ms.push(("total", ms(start)));
            let log = self.write_log(question, &trace, &result).await;
            Serving { result, trace, log }
        };
        let serving = serving.instrument(span.clone()).await;
        let outcome = match &serving.result {
            Ok(Served {
                outcome: Outcome::Hit(_),
                ..
            }) => "hit",
            Ok(_) => "fallback",
            Err(_) => "error",
        };
        end(span, outcome, start);
        serving
    }

    fn t_model(&self) -> String {
        self.client.roles().get(Role::Target).model.clone()
    }

    async fn serve_traced(&self, question: &str, trace: &mut Trace) -> Result<Served, ServeError> {
        if let Err(e) = self.check_question(question) {
            trace.size_refused = true;
            return Err(e);
        }
        let budget = ServeBudget::new(self.cap, question, &self.client, &self.config)?;
        let cache = self.cache_path(question, &budget, trace).await;
        let target = budget.cache_settled();
        trace.cost = Some(RoleCost {
            target,
            source: None,
        });
        let fallback = match cache? {
            Ok(hit) => {
                return Ok(Served {
                    outcome: Outcome::Hit(Box::new(hit)),
                    matching: trace.matching,
                    cost: target,
                    role_cost: RoleCost {
                        target,
                        source: None,
                    },
                    t_model: self.t_model(),
                });
            }
            Err(fallback) => fallback,
        };
        trace.fallback = Some(fallback.clone());
        let t = Instant::now();
        let span = tracing::info_span!("source", outcome = Empty, ms = Empty);
        let settled = budget.send_source_settled().instrument(span.clone()).await;
        let outcome = settled
            .result
            .as_ref()
            .map_or_else(ServeError::code, |_| "ok");
        trace.ms.push(("source", end(span, outcome, t)));
        let role_cost = RoleCost {
            target,
            source: Some(settled.cost),
        };
        trace.cost = Some(role_cost);
        trace.s_model = settled.model;
        let source = settled.result?;
        trace.s_answer.clone_from(&source.answer);
        // The total is the per-role report's sum, so `Served.cost` and the record agree
        // (both per D67 d: a reply that prices to zero at S's worst case; 08f2 r3).
        let cost = target.saturating_add(settled.cost);
        let outcome = Outcome::Source(Box::new(SourceFallback { fallback, source }));
        Ok(Served {
            outcome,
            matching: trace.matching,
            cost,
            role_cost,
            t_model: self.t_model(),
        })
    }

    /// Appends the serve's record when the session logs (off the async threads: the append
    /// may wait for another writer's lock, at most [`crate::log::LOCK_WAIT`]).
    async fn write_log(
        &self,
        question: &str,
        trace: &Trace,
        result: &Result<Served, ServeError>,
    ) -> Logged {
        let Some(setting) = &self.log else {
            return Logged::Off;
        };
        let t_model = self.t_model();
        let cx = Context {
            key: self.key.as_ref(),
            profile: &self.profile,
            min_score: self.calibration.min_score(),
            min_margin: self.calibration.min_margin(),
            t_model: &t_model,
            raw: setting.raw,
        };
        let record = serve_record(&cx, question, trace, result);
        let log = setting.log.clone();
        let written = match tokio::runtime::Handle::try_current() {
            Ok(handle) => match handle.spawn_blocking(move || log.append(&record)).await {
                Ok(written) => written,
                Err(e) => Err(LogError::Io {
                    path: setting.log.dir().to_owned(),
                    source: std::io::Error::other(e),
                }),
            },
            Err(_) => log.append(&record),
        };
        match written {
            Ok(w) => Logged::Written(w),
            Err(e) => Logged::Failed(e),
        }
    }

    /// E2's question checks: at most `max_query_bytes` bytes, then non-blank. The size check
    /// comes first, on the raw input, so an oversized question is refused for its size alone
    /// and nothing over the cap is trimmed or scanned.
    fn check_question(&self, question: &str) -> Result<(), ServeError> {
        match size_problem(question, self.config.max_query_bytes) {
            None => Ok(()),
            Some(problem) => Err(ServeError::Input {
                problems: vec![problem],
            }),
        }
    }

    /// IS1 to the acceptance step: a hit, or the first reason to send the question to S;
    /// what each step learned goes into `trace`.
    #[allow(
        clippy::too_many_lines,
        reason = "E2's steps in order, each noting its trace"
    )]
    async fn cache_path(
        &self,
        question: &str,
        budget: &ServeBudget,
        trace: &mut Trace,
    ) -> Result<Result<Hit, Fallback>, ServeError> {
        let t = Instant::now();
        let handle =
            tokio::runtime::Handle::try_current().map_err(|e| ServeError::Runtime(Box::new(e)))?;
        let span = tracing::info_span!(
            "match",
            keys = Empty,
            entries = Empty,
            outcome = Empty,
            ms = Empty
        );
        let (entries, q) = (Arc::clone(&self.entries), question.to_owned());
        // The scoring's blocking task runs inside `match`, under this serve's subscriber (D66:
        // scoped, never process-global; B1).
        let (inside, subscriber) = (span.clone(), tracing::dispatcher::get_default(Clone::clone));
        let scoring = move || {
            tracing::dispatcher::with_default(&subscriber, || {
                inside.in_scope(|| score_keys(&entries, &q))
            })
        };
        let embedded = (handle.spawn_blocking(scoring).await)
            .map_err(|e| ServeError::Runtime(Box::new(e)))
            .and_then(|r| r.map_err(|e| ServeError::Embed(Box::new(e))));
        let scores = match embedded {
            Ok(scores) => scores,
            Err(e) => {
                trace.ms.push(("is1", end(span, e.code(), t)));
                return Err(e);
            }
        };
        let selection = scores.select(&self.calibration);
        trace.scores = scores.keys().iter().map(|k| k.score).collect();
        trace.matching = Some(Matching {
            best: selection.best,
            runner_up: selection.runner_up,
            margin: selection.margin,
        });
        span.record("keys", scores.keys().len());
        span.record("entries", scores.entries().len());
        let outcome = (selection.outcome.as_ref()).map_or_else(|r| r.code(), |_| "selected");
        trace.ms.push(("is1", end(span, outcome, t)));
        let entry: Arc<EntryRecord> = match selection.outcome {
            Ok(entry) => Arc::clone(entry),
            Err(reason) => return Ok(Err(reason.into())),
        };
        trace.root = Some(entry.root.clone());
        trace.template = Some(entry.template.clone());
        let t = Instant::now();
        let span = tracing::info_span!("extract", outcome = Empty, ms = Empty);
        let extracted = (extract(budget, &entry, question))
            .instrument(span.clone())
            .await;
        trace
            .ms
            .push(("is2", end(span, step_outcome(&extracted), t)));
        let values = match extracted? {
            Ok(values) => values,
            Err(reason) => return Ok(Err(reason.into())),
        };
        let raw = (entry.parameters.iter())
            .map(|p| values.get(&p.description).cloned().unwrap_or(Value::Null));
        trace.values = Some(Value::Array(raw.collect()));
        let t = Instant::now();
        let span = tracing::info_span!(
            "check",
            outcome = Empty,
            coverage = Empty,
            fast_accept = Empty,
            ms = Empty
        );
        let checked =
            span.in_scope(|| check(&entry, question, values, self.config.max_query_bytes));
        let outcome = match &checked {
            Ok(checked) => {
                span.record("coverage", display(coverage_code(checked.coverage())));
                span.record("fast_accept", checked.fast_accept());
                "ok"
            }
            Err(fallback) => fallback.reason.code(),
        };
        trace.ms.push(("checks", end(span, outcome, t)));
        let checked = match checked {
            Ok(checked) => checked,
            Err(fallback) => {
                trace.value_checks.clone_from(&fallback.values);
                trace.accounting = fallback.accounting;
                trace.coverage = fallback.coverage;
                return Ok(Err(fallback));
            }
        };
        let passed = ValueCheck {
            d3: true,
            d4: Some(true),
        };
        trace.value_checks = vec![passed; checked.values().len()];
        trace.accounting = Some(checked.accounting());
        trace.coverage = Some(checked.coverage());
        let t = Instant::now();
        let span = tracing::info_span!("dispatch", outcome = Empty, fault = Empty, ms = Empty);
        let run = (dispatch(checked, &self.library, &self.env, &self.meter, budget))
            .instrument(span.clone())
            .await
            .map_err(busy);
        let (outcome, fault) = match &run {
            Ok(Ok(_)) => ("ok", None),
            Ok(Err(fallback)) => (fallback.reason.code(), fallback.fault),
            Err(e) => (e.code(), None),
        };
        span.record("fault", display(fault.map_or("none", FaultClass::code)));
        trace.ms.push(("is3", end(span, outcome, t)));
        let Dispatched { answered, run } = match run? {
            Ok(dispatched) => dispatched,
            Err(fallback) => {
                trace.answer_check = match fallback.reason {
                    Reason::AnswerMissing => Some(AnswerCheck::AnswerMissing),
                    Reason::AnswerKind => Some(AnswerCheck::AnswerKind),
                    _ => None,
                };
                return Ok(Err(fallback));
            }
        };
        trace.answer_check = Some(AnswerCheck::Ok);
        let fast_accept = answered.checked().fast_accept();
        trace.fast_accept = Some(fast_accept);
        let t = Instant::now();
        // No span when the fast accept skips T's call (B1).
        let span = if fast_accept {
            Span::none()
        } else {
            tracing::info_span!("equivalence", outcome = Empty, verdict = Empty, ms = Empty)
        };
        let served = (equivalence(budget, answered))
            .instrument(span.clone())
            .await;
        let verdict = match &served {
            Ok(Ok(_)) => Some(EquivalenceVerdict::Same),
            Ok(Err(fallback)) => match fallback.reason {
                Reason::NotEquivalent => Some(EquivalenceVerdict::Different),
                Reason::EquivalenceUncertain => Some(EquivalenceVerdict::Uncertain),
                _ => None,
            },
            Err(_) => None,
        };
        if let Some(verdict) = verdict {
            span.record("verdict", display(verdict.code()));
        }
        let outcome = match &served {
            Ok(Ok(_)) => "ok",
            Ok(Err(fallback)) => fallback.reason.code(),
            Err(e) => e.code(),
        };
        let ms = end(span, outcome, t);
        if !fast_accept {
            trace.ms.push(("equivalence", ms));
        }
        let served = match served? {
            Ok(served) => {
                trace.equivalence = (!fast_accept).then_some(EquivalenceVerdict::Same);
                served
            }
            Err(fallback) => {
                trace.equivalence = match fallback.reason {
                    Reason::NotEquivalent => Some(EquivalenceVerdict::Different),
                    Reason::EquivalenceUncertain => Some(EquivalenceVerdict::Uncertain),
                    _ => None,
                };
                return Ok(Err(fallback));
            }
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
            accounting: checked.accounting(),
            fast_accept,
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

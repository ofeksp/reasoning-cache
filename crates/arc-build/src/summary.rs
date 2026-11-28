//! [`BuildSummary`]: what one [`crate::build_cache`] did, as data (D66): one record per started
//! Phase 5 function with its tries, the wall times of the build, its attempts, Phases 1–4, each
//! function, root validation and the save, and the [`StopRule`]'s verdict. Programs act on these
//! counts, never on trace lines.
//!
//! The paper reports build cost (§3.6) but no tries-per-function figure or stop rule; both are
//! ours (D66). The summary holds ids, counts, enums and durations only: the planned function id
//! (validated by Phase 4, `[a-z][a-z0-9_]*`) is its only model-chosen string (D66 A9).

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::cost::BuildBudget;
use crate::display::display_safe;
use crate::error::{Phase, PhaseError};
use crate::implement::{ImplementError, Stage};
use crate::root::RootStage;

/// How one Phase 5 try (one candidate iteration, D39) ended (D66).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TryOutcome {
    /// B's reply did not pass its checks after the format re-asks, was truncated, over the
    /// reply cap, or a model refusal: it ends the function.
    Refused,
    /// The candidate's first problem was the source gate's (D30).
    Gate,
    /// … the cargo build's.
    Build,
    /// … loading the component.
    Component,
    /// … the narration check's (D38; listed first, D39 c).
    Narration,
    /// … the precision check's (D73; after narration).
    Precision,
    /// … the dispatch's.
    Run,
    /// … what the run wrote.
    Outputs,
    /// J failed it.
    Judge,
    /// J passed it and it was registered.
    Accepted,
    /// Cut short: a cap, a transport, host or judge error, cancellation.
    Interrupted,
}

impl TryOutcome {
    /// The fixed name (trace field `outcome`, the summary's text).
    pub fn name(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::Gate => "gate",
            Self::Build => "build",
            Self::Component => "component",
            Self::Narration => "narration",
            Self::Precision => "precision",
            Self::Run => "run",
            Self::Outputs => "outputs",
            Self::Judge => "judge",
            Self::Accepted => "accepted",
            Self::Interrupted => "interrupted",
        }
    }

    /// The outcome of a try whose first problem came from `stage`.
    pub(crate) fn of_stage(stage: Stage) -> Self {
        match stage {
            Stage::Gate => Self::Gate,
            Stage::Build => Self::Build,
            Stage::Component => Self::Component,
            Stage::Narration => Self::Narration,
            Stage::Precision => Self::Precision,
            Stage::Run => Self::Run,
            Stage::Outputs => Self::Outputs,
            Stage::Judge => Self::Judge,
        }
    }
}

/// Whether B's Phase 5 reply error is B's own failure (a `refused` try).
pub(crate) fn refused(e: &PhaseError) -> bool {
    match e {
        PhaseError::Invalid { .. }
        | PhaseError::Truncated { .. }
        | PhaseError::ReplyTooLarge { .. }
        | PhaseError::Schema { .. } => true,
        PhaseError::Llm { source, .. } => matches!(source, arc_llm::LlmError::Refused { .. }),
        _ => false,
    }
}

/// How a function record ended (D66).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FunctionOutcome {
    /// A candidate (written or reused) was accepted.
    Accepted,
    /// `Exhausted` (including the D52 fixed-payload exit), or ended by a refused try.
    Failed,
    /// Ended by anything else: a cap, a transport, host or judge error, cancellation.
    Interrupted,
}

impl FunctionOutcome {
    /// The fixed name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }

    /// The outcome of `implement`'s result.
    pub(crate) fn of<T>(result: &Result<T, ImplementError>) -> Self {
        match result {
            Ok(_) => Self::Accepted,
            Err(ImplementError::Exhausted { .. }) => Self::Failed,
            Err(ImplementError::Builder { source, .. }) if refused(source) => Self::Failed,
            Err(_) => Self::Interrupted,
        }
    }
}

/// One started (attempt, planned function) of Phase 5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FunctionRecord {
    /// The 1-based attempt.
    pub attempt: u8,
    /// The planned function id (Phase 4 validated it).
    pub function: String,
    /// How it ended.
    pub outcome: FunctionOutcome,
    /// Each try entered, in order (an interrupted one included).
    pub tries: Vec<TryOutcome>,
    /// Its wall time.
    pub wall: Duration,
}

impl FunctionRecord {
    /// Tries entered.
    pub fn try_count(&self) -> u32 {
        u32::try_from(self.tries.len()).unwrap_or(u32::MAX)
    }

    /// Counted by the stop rule: `accepted` or `failed`, not `interrupted`.
    pub fn counted(&self) -> bool {
        self.outcome != FunctionOutcome::Interrupted
    }

    /// Failing after `n` tries: `failed`, or `accepted` at a try above `n`.
    pub fn failing(&self, n: u32) -> bool {
        match self.outcome {
            FunctionOutcome::Failed => true,
            FunctionOutcome::Accepted => self.try_count() > n,
            FunctionOutcome::Interrupted => false,
        }
    }
}

/// The wall times of Phases 1–4 of one attempt; a phase not entered is `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PhaseTimes {
    /// Phase 1, isolation.
    pub isolation: Option<Duration>,
    /// Phase 2, decomposition.
    pub decomposition: Option<Duration>,
    /// Phase 3, parameters.
    pub parameters: Option<Duration>,
    /// Phase 4, planning.
    pub planning: Option<Duration>,
}

/// How root validation of one attempt ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RootResult {
    /// Both stages passed.
    Passed,
    /// A stage failed (a value, D44 g): `last_stage`.
    Failed,
    /// A model or host error, a cap or cancellation ended it.
    Ended,
}

/// Root validation of one attempt (D44).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RootSummary {
    /// Its wall time.
    pub wall: Duration,
    /// The last stage (and Stage 2 round) it reached; `None` if it ended before Stage 1.
    pub last_stage: Option<RootStage>,
    /// How it ended.
    pub result: RootResult,
}

/// One attempt (D46 c).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AttemptSummary {
    /// The 1-based attempt.
    pub attempt: u8,
    /// Its wall time.
    pub wall: Duration,
    /// Phases 1–4.
    pub phases: PhaseTimes,
    /// Root validation, if it started.
    pub root: Option<RootSummary>,
}

impl AttemptSummary {
    /// An attempt with no phase reached.
    pub(crate) fn new(attempt: u8) -> Self {
        Self {
            attempt,
            wall: Duration::ZERO,
            phases: PhaseTimes::default(),
            root: None,
        }
    }

    /// [`Self::new`], for other crates' tests (feature `test-support`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(attempt: u8) -> Self {
        Self::new(attempt)
    }
}

/// The stop rule's limits (D66), a [`crate::BuilderConfig`] setting. Defaults: median tries 3,
/// N = 5, failing share 30%.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct StopRule {
    /// `stop` when the median tries over counted functions is strictly above it. At least 1.
    pub median_tries_limit: u32,
    /// N of "failing after N tries". At least 1; above `max_function_iterations` only `failed`
    /// functions count as failing.
    pub failing_tries: u32,
    /// `stop` when the counted functions failing after N tries, over all counted functions, is
    /// strictly above this percentage (at most 100).
    pub failing_share_percent: u8,
}

impl Default for StopRule {
    fn default() -> Self {
        Self {
            median_tries_limit: 3,
            failing_tries: 5,
            failing_share_percent: 30,
        }
    }
}

impl StopRule {
    /// Whether `failing` of `counted` functions is strictly above the share limit.
    pub(crate) fn share_over(&self, failing: usize, counted: usize) -> bool {
        let limit = u128::from(self.failing_share_percent) * counted as u128;
        counted > 0 && (failing as u128) * 100 > limit
    }
}

/// A median of whole tries, possibly with a half (the mean of the two middle values of an even
/// count): 3.5 is `whole() == 3`, `has_half()`. Displayed as `3` or `3.5`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MedianTries {
    halves: u64,
}

impl MedianTries {
    /// The median of `samples`, `None` for none.
    pub(crate) fn of(samples: &[u32]) -> Option<Self> {
        let mut s: Vec<u64> = samples.iter().map(|&t| u64::from(t)).collect();
        s.sort_unstable();
        let n = s.len();
        let halves = match n {
            0 => return None,
            _ if n % 2 == 1 => 2 * s[n / 2],
            _ => s[n / 2 - 1] + s[n / 2],
        };
        Some(Self { halves })
    }

    /// Its whole part.
    pub fn whole(self) -> u64 {
        self.halves / 2
    }

    /// Whether it is a whole number plus one half.
    pub fn has_half(self) -> bool {
        self.halves % 2 == 1
    }

    /// Whether it is strictly above `limit`.
    pub fn above(self, limit: u32) -> bool {
        self.halves > 2 * u64::from(limit)
    }
}

impl fmt::Display for MedianTries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let half = if self.has_half() { ".5" } else { "" };
        write!(f, "{}{half}", self.whole())
    }
}

/// Why the rule says `stop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StopReason {
    /// The median tries is above the limit.
    MedianTries {
        /// The median.
        median: MedianTries,
    },
    /// The failing share is above the limit.
    FailingShare {
        /// Counted functions of all attempts failing after N tries.
        failing: usize,
        /// Counted functions of all attempts.
        counted: usize,
    },
}

/// The stop rule's verdict (D66 A5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StopVerdict {
    /// Live builds may go on. `nothing_to_judge`: no counted function.
    Continue {
        /// No counted function.
        nothing_to_judge: bool,
    },
    /// Stop live builds and revisit B's prompt: every tripped reason.
    Stop {
        /// The tripped reasons (median first).
        reasons: Vec<StopReason>,
    },
}

impl StopVerdict {
    /// Whether it is `stop`.
    pub fn is_stop(&self) -> bool {
        matches!(self, Self::Stop { .. })
    }
}

/// The verdict of `rule` over `functions`, the records of all attempts, at the end of the
/// build (D66 A5).
pub(crate) fn verdict(rule: &StopRule, functions: &[FunctionRecord]) -> StopVerdict {
    let counted: Vec<&FunctionRecord> = functions.iter().filter(|f| f.counted()).collect();
    let tries: Vec<u32> = counted.iter().map(|f| f.try_count()).collect();
    let Some(median) = MedianTries::of(&tries) else {
        return StopVerdict::Continue {
            nothing_to_judge: true,
        };
    };
    let mut reasons = Vec::new();
    if median.above(rule.median_tries_limit) {
        reasons.push(StopReason::MedianTries { median });
    }
    let failing = counted
        .iter()
        .filter(|f| f.failing(rule.failing_tries))
        .count();
    if rule.share_over(failing, counted.len()) {
        let counted = counted.len();
        reasons.push(StopReason::FailingShare { failing, counted });
    }
    if reasons.is_empty() {
        StopVerdict::Continue {
            nothing_to_judge: false,
        }
    } else {
        StopVerdict::Stop { reasons }
    }
}

/// What one build did (D66 A4), always present on [`crate::BuildOutcome`] and
/// [`crate::BuildFailure`]. Empty (no attempts, no records) when the build made no model call.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BuildSummary {
    /// One record per started (attempt, function), in start order.
    pub functions: Vec<FunctionRecord>,
    /// The attempts started.
    pub attempts: Vec<AttemptSummary>,
    /// The whole build's wall time.
    pub total: Duration,
    /// The save's wall time, if it started.
    pub save: Option<Duration>,
    /// The limits used.
    pub rule: StopRule,
    /// The verdict.
    pub verdict: StopVerdict,
}

impl BuildSummary {
    /// No records, `total` and the "nothing to judge" verdict.
    pub(crate) fn empty(rule: StopRule, total: Duration) -> Self {
        Self {
            functions: Vec::new(),
            attempts: Vec::new(),
            total,
            save: None,
            rule,
            verdict: verdict(&rule, &[]),
        }
    }

    /// An empty summary with the default rule, for other crates' tests (feature
    /// `test-support`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests() -> Self {
        Self::empty(StopRule::default(), Duration::ZERO)
    }
}

impl fmt::Display for StopVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Stop { reasons } = self else {
            return f.write_str(match self {
                Self::Continue {
                    nothing_to_judge: true,
                } => "continue (nothing to judge: no function was accepted or failed)",
                _ => "continue",
            });
        };
        let reasons: Vec<String> = (reasons.iter())
            .map(|r| match r {
                StopReason::MedianTries { median } => {
                    format!("median tries {median} is above the limit")
                }
                StopReason::FailingShare { failing, counted } => {
                    format!("{failing} of {counted} function(s) failing")
                }
            })
            .collect();
        write!(f, "stop ({})", reasons.join("; "))
    }
}

/// Lines of text: one per function record, the wall times, the verdict and the limits. Only
/// ids, counts, enums and durations.
impl fmt::Display for BuildSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ms = |d: Duration| d.as_millis();
        writeln!(f, "build summary (D66):")?;
        for r in &self.functions {
            let tries: Vec<&str> = r.tries.iter().map(|t| t.name()).collect();
            let (n, s) = (r.try_count(), if r.try_count() == 1 { "y" } else { "ies" });
            writeln!(
                f,
                "  function: attempt {} {} {} after {n} tr{s} [{}] in {} ms",
                r.attempt,
                display_safe(&r.function),
                r.outcome.name(),
                tries.join(", "),
                ms(r.wall)
            )?;
        }
        for a in &self.attempts {
            write!(f, "  attempt {}: {} ms", a.attempt, ms(a.wall))?;
            let p = a.phases;
            let phases = [p.isolation, p.decomposition, p.parameters, p.planning];
            for (i, d) in phases.iter().enumerate() {
                if let Some(d) = d {
                    write!(f, "; phase {} {} ms", i + 1, ms(*d))?;
                }
            }
            if let Some(root) = &a.root {
                let result = match root.result {
                    RootResult::Passed => "passed",
                    RootResult::Failed => "failed",
                    RootResult::Ended => "ended",
                };
                let stage = match root.last_stage {
                    None => "before stage 1".to_owned(),
                    Some(RootStage::Correctness) => "at stage 1".to_owned(),
                    Some(RootStage::Extraction { round }) => format!("at stage 2 round {round}"),
                };
                write!(
                    f,
                    "; root validation {result} {stage} in {} ms",
                    ms(root.wall)
                )?;
            }
            writeln!(f)?;
        }
        if let Some(save) = self.save {
            writeln!(f, "  save: {} ms", ms(save))?;
        }
        writeln!(f, "  total: {} ms", ms(self.total))?;
        let r = &self.rule;
        write!(
            f,
            "  stop rule: {} (limits: median tries above {}, or more than {}% of the functions of \
             all attempts failed or needed more than {} tries)",
            self.verdict, r.median_tries_limit, r.failing_share_percent, r.failing_tries
        )
    }
}

/// A start and, once it ended, an end: its wall time runs until `at` while it is open.
#[derive(Debug, Clone, Copy)]
struct Timed(Instant, Option<Instant>);

impl Timed {
    fn now() -> Self {
        Self(Instant::now(), None)
    }

    fn end(&mut self) {
        self.1.get_or_insert_with(Instant::now);
    }

    fn wall(&self, at: Instant) -> Duration {
        self.1.unwrap_or(at).saturating_duration_since(self.0)
    }
}

/// One attempt as recorded: its summary (walls filled in when read) and its timers (the
/// attempt, Phases 1–4, root validation).
type AttemptState = (AttemptSummary, Timed, [Option<Timed>; 4], Option<Timed>);

#[derive(Debug)]
struct State {
    start: Instant,
    rule: StopRule,
    /// The build's budget: whether a model call was reserved (sent) at all.
    budget: Option<Arc<BuildBudget>>,
    attempts: Vec<AttemptState>,
    functions: Vec<(FunctionRecord, Timed)>,
    save: Option<Timed>,
}

impl State {
    fn new(start: Instant, rule: StopRule) -> Self {
        Self {
            start,
            rule,
            budget: None,
            attempts: Vec::new(),
            functions: Vec::new(),
            save: None,
        }
    }
}

/// Collects a build's summary as it runs, outside the pipeline future: what it holds survives
/// the wall-time cap dropping that future and, through a [`SummaryHandle`], the caller
/// dropping the whole build (a function in progress then reads `interrupted` with the tries it
/// entered, and open times run until the summary is taken). Functions, phases and root
/// validation are recorded into the latest attempt, tries into the latest function (the driver
/// runs them one at a time).
#[derive(Debug)]
pub(crate) struct Recorder(Mutex<State>);

/// Which slot of an attempt's phase timers a phase is.
fn phase_slot(phase: Phase) -> Option<usize> {
    match phase {
        Phase::Isolation => Some(0),
        Phase::Decomposition => Some(1),
        Phase::Parameters => Some(2),
        Phase::Planning => Some(3),
        _ => None,
    }
}

impl Recorder {
    pub(crate) fn new(start: Instant, rule: StopRule) -> Self {
        Self(Mutex::new(State::new(start, rule)))
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn attempt(&self, f: impl FnOnce(&mut AttemptState)) {
        self.with(|s| s.attempts.last_mut().map(f));
    }

    fn function(&self, f: impl FnOnce(&mut (FunctionRecord, Timed))) {
        self.with(|s| s.functions.last_mut().map(f));
    }

    /// Starts over for a build from `start` with `rule`, whose calls `budget` meters.
    pub(crate) fn begin(&self, start: Instant, rule: StopRule, budget: Arc<BuildBudget>) {
        self.with(|s| {
            *s = State::new(start, rule);
            s.budget = Some(budget);
        });
    }

    pub(crate) fn attempt_started(&self, attempt: u8) {
        let state = (AttemptSummary::new(attempt), Timed::now(), [None; 4], None);
        self.with(|s| s.attempts.push(state));
    }

    pub(crate) fn attempt_ended(&self) {
        self.attempt(|a| a.1.end());
    }

    /// Starts `phase`'s timer (Phases 1–4; others are ignored); it ends when the returned guard
    /// is dropped (returned or cancelled).
    pub(crate) fn phase(&self, phase: Phase) -> PhaseTimer<'_> {
        let slot = phase_slot(phase);
        if let Some(i) = slot {
            self.attempt(|a| a.2[i] = Some(Timed::now()));
        }
        PhaseTimer(self, slot)
    }

    pub(crate) fn function_started(&self, function: &str) {
        self.with(|s| {
            let attempt = s.attempts.last().map_or(0, |a| a.0.attempt);
            let record = FunctionRecord {
                attempt,
                function: function.to_owned(),
                outcome: FunctionOutcome::Interrupted,
                tries: Vec::new(),
                wall: Duration::ZERO,
            };
            s.functions.push((record, Timed::now()));
        });
    }

    pub(crate) fn function_ended(&self, outcome: FunctionOutcome) {
        self.function(|f| {
            f.1.end();
            f.0.outcome = outcome;
        });
    }

    /// A try entered: `interrupted` until [`Self::try_ended`] says otherwise.
    pub(crate) fn try_started(&self) {
        self.function(|f| f.0.tries.push(TryOutcome::Interrupted));
    }

    pub(crate) fn try_ended(&self, outcome: TryOutcome) {
        self.function(|f| {
            if let Some(t) = f.0.tries.last_mut() {
                *t = outcome;
            }
        });
    }

    pub(crate) fn root_started(&self) {
        self.attempt(|a| {
            a.0.root = Some(RootSummary {
                wall: Duration::ZERO,
                last_stage: None,
                result: RootResult::Ended,
            });
            a.3 = Some(Timed::now());
        });
    }

    pub(crate) fn root_stage(&self, stage: RootStage) {
        self.attempt(|a| a.0.root.iter_mut().for_each(|r| r.last_stage = Some(stage)));
    }

    pub(crate) fn root_ended(&self, result: RootResult) {
        self.attempt(|a| {
            a.0.root.iter_mut().for_each(|r| r.result = result);
            a.3.iter_mut().for_each(Timed::end);
        });
    }

    pub(crate) fn save_started(&self) {
        self.with(|s| s.save = Some(Timed::now()));
    }

    pub(crate) fn save_ended(&self) {
        self.with(|s| s.save.iter_mut().for_each(Timed::end));
    }

    /// The summary now, with the rule's verdict; open times run until now. Empty (no records)
    /// while the build has reserved no model call (D66 A4).
    pub(crate) fn summary(&self) -> BuildSummary {
        let at = Instant::now();
        self.with(|s| {
            let total = at.saturating_duration_since(s.start);
            if !s.budget.as_ref().is_some_and(|b| b.reached_a_call()) {
                return BuildSummary::empty(s.rule, total);
            }
            let functions: Vec<FunctionRecord> = (s.functions.iter())
                .map(|(r, t)| FunctionRecord {
                    wall: t.wall(at),
                    ..r.clone()
                })
                .collect();
            let attempts: Vec<AttemptSummary> = (s.attempts.iter())
                .map(|(a, t, phases, root)| {
                    let p = |i: usize| phases[i].map(|t| t.wall(at));
                    let mut a = a.clone();
                    a.wall = t.wall(at);
                    a.phases = PhaseTimes {
                        isolation: p(0),
                        decomposition: p(1),
                        parameters: p(2),
                        planning: p(3),
                    };
                    if let (Some(r), Some(t)) = (a.root.as_mut(), root) {
                        r.wall = t.wall(at);
                    }
                    a
                })
                .collect();
            BuildSummary {
                verdict: verdict(&s.rule, &functions),
                functions,
                attempts,
                total,
                save: s.save.map(|t| t.wall(at)),
                rule: s.rule,
            }
        })
    }
}

/// Ends a phase's timer in the build summary when dropped (D66).
pub(crate) struct PhaseTimer<'a>(&'a Recorder, Option<usize>);

impl Drop for PhaseTimer<'_> {
    fn drop(&mut self) {
        if let Some(i) = self.1 {
            self.0.attempt(|a| a.2[i].iter_mut().for_each(Timed::end));
        }
    }
}

/// A caller's read side of one build's summary (D66 A8): pass it in [`crate::BuildEnv`]'s
/// `summary` and read [`Self::snapshot`] even after dropping the build's future (a signal),
/// when no [`crate::BuildOutcome`] or [`crate::BuildFailure`] carries it. One handle per build:
/// a build started with it starts it over.
#[derive(Debug, Clone)]
pub struct SummaryHandle(pub(crate) Arc<Recorder>);

impl Default for SummaryHandle {
    fn default() -> Self {
        Self(Arc::new(Recorder::new(Instant::now(), StopRule::default())))
    }
}

impl SummaryHandle {
    /// The summary so far (open times run until now; empty before the first model call).
    pub fn snapshot(&self) -> BuildSummary {
        self.0.summary()
    }
}

#[cfg(test)]
mod tests;

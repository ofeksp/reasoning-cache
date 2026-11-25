//! [`BuildSummary`]: what one [`crate::build_cache`] did, as data (D66): one record per started
//! Phase 5 function with its tries, the wall times of the build, its attempts, Phases 1–4, each
//! function, root validation and the save, and the [`StopRule`]'s verdict. Programs act on these
//! counts, never on trace lines.
//!
//! The paper reports build cost (§3.6) but no tries-per-function figure or stop rule; both are
//! ours (D66). The summary holds ids, counts, enums and durations only: the planned function id
//! (validated by Phase 4, `[a-z][a-z0-9_]*`) is its only model-chosen string (D66 A9).

use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::display::display_safe;
use crate::error::{Phase, PhaseError};
use crate::implement::{ImplementError, Stage};
use crate::root::RootStage;

/// How one Phase 5 try (one candidate iteration, D39) ended (D66): B's reply refused, the
/// [`Stage`] of the first problem the candidate had, accepted, or cut short by anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TryOutcome {
    /// B's reply did not pass its checks after the format re-asks (or was truncated, over the
    /// reply cap, or a model refusal): it ends the function.
    Refused,
    /// The source gate (D30).
    Gate,
    /// The cargo build.
    Build,
    /// Loading the component.
    Component,
    /// The narration check (D38).
    Narration,
    /// The dispatch.
    Run,
    /// What the run wrote.
    Outputs,
    /// The judge J failed it.
    Judge,
    /// J passed it and it was registered.
    Accepted,
    /// Cut short: a cap, a transport or host error, a judge error, cancellation.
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
            Stage::Run => Self::Run,
            Stage::Outputs => Self::Outputs,
            Stage::Judge => Self::Judge,
        }
    }
}

/// Whether B's Phase 5 reply error is B's own failure (a `refused` try): its reply stayed
/// invalid, was truncated or over the reply cap, or the model refused. Transport, budget and
/// request errors are not.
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
    /// A candidate was accepted (reused from the library or written).
    Accepted,
    /// `Exhausted` (including the fixed-payload early exit, D52), or ended by a refused try.
    Failed,
    /// Ended by anything else: a cost or pipeline cap, a model transport error, a host fault,
    /// a judge error, cancellation.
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
        matches!(
            self.outcome,
            FunctionOutcome::Accepted | FunctionOutcome::Failed
        )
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

/// The wall times of Phases 1–4 of one attempt; a phase not reached is `None`.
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
    /// A stage failed (a value, D44 g): the summary's `last_stage`.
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
    /// Functions in its Phase 4 plan (`plan.order`); `None` before Phase 4 passed.
    pub planned: Option<usize>,
    /// Phases 1–4.
    pub phases: PhaseTimes,
    /// Root validation, if it started.
    pub root: Option<RootSummary>,
}

impl AttemptSummary {
    /// An attempt with no phase reached, for other crates' tests (feature `test-support`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(attempt: u8) -> Self {
        Self {
            attempt,
            wall: Duration::ZERO,
            planned: None,
            phases: PhaseTimes::default(),
            root: None,
        }
    }
}

/// The stop rule's limits (D66), a [`crate::BuilderConfig`] setting. Defaults: median tries 3,
/// N = 5, failing share 30%.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct StopRule {
    /// `stop` when the median tries over counted functions is strictly above it. At least 1.
    pub median_tries_limit: u32,
    /// N of "failing after N tries": a function `failed`, or `accepted` at a try above N. At
    /// least 1; above `max_function_iterations` only `failed` functions count as failing.
    pub failing_tries: u32,
    /// `stop` when an attempt's failing functions over its planned ones is strictly above
    /// this percentage; at most 100. Trips the early stop (D66 A6).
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
    /// Whether `failing` of `planned` functions is strictly above the share limit.
    pub fn share_over(&self, failing: usize, planned: usize) -> bool {
        let limit = u128::from(self.failing_share_percent) * planned as u128;
        planned > 0 && (failing as u128) * 100 > limit
    }
}

/// Why the rule says `stop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StopReason {
    /// The median tries is above the limit; `median_halves` is twice the median (3.5 is 7).
    MedianTries {
        /// Twice the median.
        median_halves: u64,
    },
    /// One attempt's failing share is above the limit.
    FailingShare {
        /// The 1-based attempt.
        attempt: u8,
        /// Its functions failing after N tries.
        failing: usize,
        /// Its planned functions.
        planned: usize,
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
        /// The tripped reasons (median first, then attempts in order).
        reasons: Vec<StopReason>,
    },
}

impl StopVerdict {
    /// Whether it is `stop`.
    pub fn is_stop(&self) -> bool {
        matches!(self, Self::Stop { .. })
    }
}

/// Twice the median of `samples` (the mean of the two middle values when their count is even),
/// `None` for none.
pub fn median_halves(samples: &[u32]) -> Option<u64> {
    let mut s: Vec<u64> = samples.iter().map(|&t| u64::from(t)).collect();
    s.sort_unstable();
    let n = s.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(2 * s[n / 2]),
        _ => Some(s[n / 2 - 1] + s[n / 2]),
    }
}

/// Every attempt's failing count and its planned count, for the attempts with a plan.
fn shares(
    rule: &StopRule,
    functions: &[FunctionRecord],
    attempts: &[AttemptSummary],
) -> Vec<(u8, usize, usize)> {
    (attempts.iter())
        .filter_map(|a| {
            let planned = a.planned?;
            let failing = (functions.iter())
                .filter(|f| f.attempt == a.attempt && f.counted() && f.failing(rule.failing_tries))
                .count();
            Some((a.attempt, failing, planned))
        })
        .collect()
}

/// The verdict of `rule` over `functions` and `attempts` (D66 A5).
pub fn verdict(
    rule: &StopRule,
    functions: &[FunctionRecord],
    attempts: &[AttemptSummary],
) -> StopVerdict {
    let tries: Vec<u32> = (functions.iter())
        .filter(|f| f.counted())
        .map(FunctionRecord::try_count)
        .collect();
    let Some(median) = median_halves(&tries) else {
        return StopVerdict::Continue {
            nothing_to_judge: true,
        };
    };
    let mut reasons = Vec::new();
    if median > 2 * u64::from(rule.median_tries_limit) {
        reasons.push(StopReason::MedianTries {
            median_halves: median,
        });
    }
    for (attempt, failing, planned) in shares(rule, functions, attempts) {
        if rule.share_over(failing, planned) {
            reasons.push(StopReason::FailingShare {
                attempt,
                failing,
                planned,
            });
        }
    }
    if reasons.is_empty() {
        StopVerdict::Continue {
            nothing_to_judge: false,
        }
    } else {
        StopVerdict::Stop { reasons }
    }
}

/// The early stop (D66 A6): an attempt's failing share went above the limit while it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct EarlyStop {
    /// The 1-based attempt.
    pub attempt: u8,
    /// Its functions failing after N tries.
    pub failing: usize,
    /// Its planned functions.
    pub planned: usize,
    /// The limits in use.
    pub rule: StopRule,
}

impl fmt::Display for EarlyStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the stop rule ended the build early (D66): in attempt {}, {} of {} planned \
             function(s) failed or needed more than {} tries, over the limit of {}%; nothing \
             more was sent and nothing was saved",
            self.attempt,
            self.failing,
            self.planned,
            self.rule.failing_tries,
            self.rule.failing_share_percent
        )
    }
}

/// What one build did (D66 A4), always present on [`crate::BuildOutcome`] and
/// [`crate::BuildFailure`].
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
    /// No records, `total` and the "nothing to judge" verdict: a build refused before any model
    /// call.
    pub fn empty(rule: StopRule, total: Duration) -> Self {
        Self {
            functions: Vec::new(),
            attempts: Vec::new(),
            total,
            save: None,
            rule,
            verdict: verdict(&rule, &[], &[]),
        }
    }
}

fn ms(d: Duration) -> u128 {
    d.as_millis()
}

fn halves(h: u64) -> String {
    if h.is_multiple_of(2) {
        format!("{}", h / 2)
    } else {
        format!("{}.5", h / 2)
    }
}

fn stage_text(stage: RootStage) -> String {
    match stage {
        RootStage::Correctness => "stage 1".to_owned(),
        RootStage::Extraction { round } => format!("stage 2 round {round}"),
    }
}

impl fmt::Display for StopVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Continue {
                nothing_to_judge: true,
            } => f.write_str("continue (nothing to judge: no function was accepted or failed)"),
            Self::Continue { .. } => f.write_str("continue"),
            Self::Stop { reasons } => {
                let reasons: Vec<String> = (reasons.iter())
                    .map(|r| match r {
                        StopReason::MedianTries { median_halves } => {
                            format!("median tries {} is above the limit", halves(*median_halves))
                        }
                        StopReason::FailingShare {
                            attempt,
                            failing,
                            planned,
                        } => format!(
                            "attempt {attempt}: {failing} of {planned} planned function(s) failing"
                        ),
                    })
                    .collect();
                write!(f, "stop ({})", reasons.join("; "))
            }
        }
    }
}

/// Lines of text: one per function record, the wall times, the verdict and the limits. Only
/// ids, counts, enums and durations.
impl fmt::Display for BuildSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "build summary (D66):")?;
        for r in &self.functions {
            let tries: Vec<&str> = r.tries.iter().map(|t| t.name()).collect();
            writeln!(
                f,
                "  function: attempt {} {} {} after {} tr{} [{}] in {} ms",
                r.attempt,
                display_safe(&r.function),
                r.outcome.name(),
                r.try_count(),
                if r.try_count() == 1 { "y" } else { "ies" },
                tries.join(", "),
                ms(r.wall)
            )?;
        }
        for a in &self.attempts {
            let p = &a.phases;
            let phases: Vec<String> = [
                ("phase 1", p.isolation),
                ("phase 2", p.decomposition),
                ("phase 3", p.parameters),
                ("phase 4", p.planning),
            ]
            .iter()
            .filter_map(|(name, d)| d.map(|d| format!("{name} {} ms", ms(d))))
            .collect();
            write!(f, "  attempt {}: {} ms", a.attempt, ms(a.wall))?;
            if !phases.is_empty() {
                write!(f, "; {}", phases.join(", "))?;
            }
            if let Some(planned) = a.planned {
                write!(f, "; {planned} planned function(s)")?;
            }
            if let Some(root) = &a.root {
                let result = match root.result {
                    RootResult::Passed => "passed",
                    RootResult::Failed => "failed",
                    RootResult::Ended => "ended",
                };
                let stage = root.last_stage.map_or_else(
                    || "before stage 1".to_owned(),
                    |s| format!("at {}", stage_text(s)),
                );
                let wall = ms(root.wall);
                write!(f, "; root validation {result} {stage} in {wall} ms")?;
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
            "  stop rule: {} (limits: median tries above {}, or an attempt's functions failing \
             after {} tries above {}% of its planned functions)",
            self.verdict, r.median_tries_limit, r.failing_tries, r.failing_share_percent
        )
    }
}

/// A start and, once it ended, an end.
#[derive(Debug, Clone, Copy)]
struct Timed {
    start: Instant,
    end: Option<Instant>,
}

impl Timed {
    fn now() -> Self {
        Self {
            start: Instant::now(),
            end: None,
        }
    }

    fn end(&mut self) {
        self.end.get_or_insert_with(Instant::now);
    }

    /// Until its end, or until `at` while it is still open.
    fn wall(&self, at: Instant) -> Duration {
        self.end.unwrap_or(at).saturating_duration_since(self.start)
    }
}

#[derive(Debug)]
struct AttemptState {
    attempt: u8,
    timed: Timed,
    planned: Option<usize>,
    phases: [Option<Timed>; 4],
    root: Option<(Timed, Option<RootStage>, RootResult)>,
}

#[derive(Debug)]
struct FunctionState {
    attempt: u8,
    function: String,
    timed: Timed,
    tries: Vec<TryOutcome>,
    outcome: FunctionOutcome,
}

#[derive(Debug, Default)]
struct State {
    attempts: Vec<AttemptState>,
    functions: Vec<FunctionState>,
    save: Option<Timed>,
}

/// Collects a build's summary as it runs, outside the pipeline future: what it holds survives
/// the wall-time cap dropping that future (a function in progress then reads `interrupted`
/// with the tries it entered, and open times run until the summary is taken). Functions,
/// phases and root validation are recorded into the latest attempt, tries into the latest
/// function (the driver runs them one at a time).
#[derive(Debug)]
pub(crate) struct Recorder {
    start: Instant,
    state: Mutex<State>,
}

/// Which slot of [`AttemptState::phases`] a phase is.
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
    pub(crate) fn new(start: Instant) -> Self {
        Self {
            start,
            state: Mutex::default(),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn attempt<T>(&self, f: impl FnOnce(&mut AttemptState) -> T) -> Option<T> {
        self.with(|s| s.attempts.last_mut().map(f))
    }

    fn function(&self, f: impl FnOnce(&mut FunctionState)) {
        self.with(|s| s.functions.last_mut().map(f));
    }

    pub(crate) fn attempt_started(&self, attempt: u8) {
        self.with(|s| {
            s.attempts.push(AttemptState {
                attempt,
                timed: Timed::now(),
                planned: None,
                phases: [None; 4],
                root: None,
            });
        });
    }

    pub(crate) fn attempt_ended(&self) {
        self.attempt(|a| a.timed.end());
    }

    pub(crate) fn phase_started(&self, phase: Phase) {
        if let Some(i) = phase_slot(phase) {
            self.attempt(|a| a.phases[i] = Some(Timed::now()));
        }
    }

    pub(crate) fn phase_ended(&self, phase: Phase) {
        if let Some(i) = phase_slot(phase) {
            self.attempt(|a| a.phases[i].as_mut().map(Timed::end));
        }
    }

    pub(crate) fn planned(&self, planned: usize) {
        self.attempt(|a| a.planned = Some(planned));
    }

    pub(crate) fn function_started(&self, function: &str) {
        self.with(|s| {
            let attempt = s.attempts.last().map_or(0, |a| a.attempt);
            s.functions.push(FunctionState {
                attempt,
                function: function.to_owned(),
                timed: Timed::now(),
                tries: Vec::new(),
                outcome: FunctionOutcome::Interrupted,
            });
        });
    }

    pub(crate) fn function_ended(&self, outcome: FunctionOutcome) {
        self.function(|f| {
            f.timed.end();
            f.outcome = outcome;
        });
    }

    /// A try entered: `interrupted` until [`Self::try_ended`] says otherwise.
    pub(crate) fn try_started(&self) {
        self.function(|f| f.tries.push(TryOutcome::Interrupted));
    }

    pub(crate) fn try_ended(&self, outcome: TryOutcome) {
        self.function(|f| {
            if let Some(last) = f.tries.last_mut() {
                *last = outcome;
            }
        });
    }

    pub(crate) fn root_started(&self) {
        self.attempt(|a| a.root = Some((Timed::now(), None, RootResult::Ended)));
    }

    pub(crate) fn root_stage(&self, stage: RootStage) {
        self.attempt(|a| a.root.as_mut().map(|r| r.1 = Some(stage)));
    }

    pub(crate) fn root_ended(&self, result: RootResult) {
        self.attempt(|a| {
            a.root.as_mut().map(|r| {
                r.0.end();
                r.2 = result;
            })
        });
    }

    pub(crate) fn save_started(&self) {
        self.with(|s| s.save = Some(Timed::now()));
    }

    pub(crate) fn save_ended(&self) {
        self.with(|s| s.save.as_mut().map(Timed::end));
    }

    /// The early stop (D66 A6): the latest attempt's functions failing after N tries, over its
    /// planned count, strictly above the share limit.
    pub(crate) fn early_stop(&self, rule: &StopRule) -> Option<EarlyStop> {
        let summary = self.summary(*rule);
        let attempt = summary.attempts.last()?;
        let shares = shares(rule, &summary.functions, std::slice::from_ref(attempt));
        let (attempt, failing, planned) = shares.first().copied()?;
        rule.share_over(failing, planned).then_some(EarlyStop {
            attempt,
            failing,
            planned,
            rule: *rule,
        })
    }

    /// The summary now, with `rule`'s verdict; open times run until now.
    pub(crate) fn summary(&self, rule: StopRule) -> BuildSummary {
        let at = Instant::now();
        self.with(|s| {
            let functions: Vec<FunctionRecord> = (s.functions.iter())
                .map(|f| FunctionRecord {
                    attempt: f.attempt,
                    function: f.function.clone(),
                    outcome: f.outcome,
                    tries: f.tries.clone(),
                    wall: f.timed.wall(at),
                })
                .collect();
            let attempts: Vec<AttemptSummary> = (s.attempts.iter())
                .map(|a| {
                    let phase = |i: usize| a.phases[i].map(|t| t.wall(at));
                    AttemptSummary {
                        attempt: a.attempt,
                        wall: a.timed.wall(at),
                        planned: a.planned,
                        phases: PhaseTimes {
                            isolation: phase(0),
                            decomposition: phase(1),
                            parameters: phase(2),
                            planning: phase(3),
                        },
                        root: a.root.map(|(t, last_stage, result)| RootSummary {
                            wall: t.wall(at),
                            last_stage,
                            result,
                        }),
                    }
                })
                .collect();
            let verdict = verdict(&rule, &functions, &attempts);
            BuildSummary {
                functions,
                attempts,
                total: at.saturating_duration_since(self.start),
                save: s.save.map(|t| t.wall(at)),
                rule,
                verdict,
            }
        })
    }
}

#[cfg(test)]
mod tests;

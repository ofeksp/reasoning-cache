//! The `live-lite` run (D62, slice M5/04): one short call per role on Haiku 5.5, a hard cap of
//! $0.25, and a per-call token and cost report for calibrating D61 d. Shared by the ignored live
//! test `e2e_live_lite` (the real API, started only by the user through
//! `scripts/gate live lite`) and the fake proofs in `live_lite_fake` (in `gate test`). It is a
//! test module: no crate ships a runner.
//!
//! The driver is shared with the Q6 spike (D65, slice M5/06, `q6_spike`): [`execute`] runs a
//! [`Plan`] (reply and transcript caps, whether B reads S's actual reply and T Phase 3's
//! actual parameters, whether calibration runs); [`run`] is `live-lite`'s plan
//! ([`LIVE_LITE`]) and its report, unchanged.
//!
//! It adds no path to the API: every call goes through [`LlmClient::complete`] (the M2 guard,
//! D18/D48), and every B, J and T call also through the build's [`BuildBudget`] (D43), whose cap
//! is the run's cap.
//!
//! # Plan (A7)
//! In order, each attempted whatever failed before it:
//! 1. S solves the seed query (free text): passes on `end_turn` with non-empty text.
//! 2. B's Phases 1–4 (§2.2.1), structured; a phase after a failed one is skipped.
//! 3. J judges a fixed run (committee of one, §2.2.1 Phase 5, §3.4), structured.
//! 4. T extracts the Phase 3 parameters from the query ([`Builder::extract_parameters`], §2.2.1
//!    root validation Stage 2, §2.2.2 IS2), structured, positional `values`.
//! 5. Calibration (A10): per reply schema (Phases 1–4, J, T) one call with the format and one
//!    without, same short texts, `max_tokens` [`CALIBRATION_MAX_TOKENS`]; only usage is read, so a
//!    truncated calibration call is listed as truncated but does not fail the run.
//!
//! Structured replies pass D61 f's checks and the host validators exactly as in a build. Two
//! build settings are fixed for the run (A6, D62): `max_format_retries` 0, so a reply a host
//! validator refuses is reported as invalid (a build would re-ask it) and no reply is ever echoed
//! back, which makes A5 (b)'s worst case a true bound; and `max_reply_bytes` [`REPLY_BYTES`]. The
//! D43 build budget is the run's cap. Setup that fails (for example a zero cap) still reports
//! every planned step.
//!
//! # Report format (A8, A10)
//! Printed at the end of every run, pass or fail. No model text: only roles, phases, statuses
//! and numbers; error texts go through [`display_safe`]. Lines, in order:
//! ```text
//! live-lite report (D62): model claude-haiku-5-5, cap $0.250000
//! call <n> <role> <step> served=<model|-> in=<n|-> out=<n|-> cache_read=<n|-> cache_write=<n|-> bytes=<n|-> format=<no|yes schema_bytes=<n> excess=<n|->> stop=<reason|-> reserved=<$|-> cost=<$|->
//! role <S|B|J|T> calls=<n> reserved=<n> refused=<n> in=<n> out=<n> cache_read=<n> cache_write=<n> cost=<$>
//! total calls=<n> reserved=<n> refused=<n> in=<n> out=<n> cache_read=<n> cache_write=<n> cost=<$>
//! guard:
//! <RunReport, as it displays>
//! calibration: structured_output_tokens=<N> max_excess=<n|-> (call <n>) over_n=<none|call list>
//! calibration pair <schema> schema_bytes=<n> with=<prompt|-> without=<prompt|-> diff=<n|->
//! calibration note: measured on claude-haiku-5-5 only; N also applies to claude-opus-5-5 ...
//! outcome <role> <step>: <outcome>
//! plumbing: <ok | problem; problem ...>
//! result: <PASS | FAIL (<role> <step>: <outcome>; ...)>
//! ```
//! `<prompt>` is the total prompt tokens, `input + cache_read + cache_write` (D15); `excess` is
//! that minus the request's serialised bytes, the D61 d quantity `structured_output_tokens` (N)
//! must cover. `calls` counts the calls attempted through the client, `reserved` those the guard
//! admitted (compared with the guard's own counts), `refused` those it refused before sending;
//! a call the build budget refused never reaches the client and shows only as an outcome.
//! `stop` is a known stop reason's name or `other` (never the API's string). Token sums are
//! `u128`, so no usage value can stop the report.

// Shared by two test binaries, each using a part of it.
#![allow(dead_code)]

use std::fmt::{self, Write as _};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use arc_build::{
    BuildBudget, Builder, BuilderConfig, CandidateRun, Contracts, Judge, ParameterSpec, Parameters,
    Phase, PhaseError, Reference, RootError, display_safe,
};
use arc_llm::wire::{Message, StopReason, SystemBlock};
use arc_llm::{
    BudgetConfig, BudgetError, CallRecord, JsonSchema, LlmClient, LlmError, MicroUsd, PriceTable,
    Role, SetupError,
};
use serde_json::json;

/// The run's hard cap ($0.25, A4): the guard's run cap and the build budget are
/// `min(ARC_BUDGET_USD, LIVE_LITE_CAP)`. No environment variable raises it.
pub(crate) const LIVE_LITE_CAP: MicroUsd = MicroUsd(250_000);
/// The one model of every request (A6).
pub(crate) const MODEL: &str = "claude-haiku-5-5";
/// The effort of every role (A6).
pub(crate) const EFFORT: &str = "low";
/// `max_tokens` of the calibration calls (A6, A10).
pub(crate) const CALIBRATION_MAX_TOKENS: u32 = 256;
/// `max_reply_bytes` of the run's builder config (A6, D62 b): a structured reply, and so each
/// artifact a later phase carries, is at most this long, which bounds A5 (b)'s worst case. 4 KiB:
/// with a carried artifact at its largest as sent (six bytes per byte), 8 KiB breaks A5 (b) (6 KiB
/// did too before D70 c stopped caching B's Phases 1-4), and 5 KiB leaves B Phase 4 just under
/// Haiku's 100k-token tier.
pub(crate) const REPLY_BYTES: usize = 4 * 1024;
/// `max_format_retries` of the run (A7 as amended, D62): no re-asks.
pub(crate) const FORMAT_RETRIES: u32 = 0;

/// `max_tokens` of `role`'s calls (A6). G makes no call; it gets T's value.
pub(crate) const fn max_tokens(role: Role) -> u32 {
    match role {
        Role::Source => 2048,
        Role::Builder => 4096,
        Role::Judge | Role::Target | Role::Generator => 1024,
    }
}

/// Variables passed through as the environment has them (A6): the opt-in, the key (sent only
/// to the default API host, since `ANTHROPIC_BASE_URL` is masked), the HTTP timeout, the D18
/// monthly cap and the ledger lock wait.
pub(crate) const PASSED: [&str; 5] = [
    "ARC_LIVE",
    "ANTHROPIC_API_KEY",
    "ARC_HTTP_TIMEOUT_SECS",
    "ARC_MONTHLY_BUDGET_USD",
    "ARC_LEDGER_LOCK_TIMEOUT_SECS",
];
/// The per-run cap variable, clamped to [`LIVE_LITE_CAP`].
pub(crate) const BUDGET_ENV: &str = "ARC_BUDGET_USD";

/// The environment `live_from_env` (and the fakes) read in a `live-lite` run (A4, A6): the
/// [`PASSED`] variables as `env` has them; `ARC_BUDGET_USD` at most $0.25 (unset stays unset,
/// so `live_from_env` refuses, A2; a malformed value is passed on, so it is refused too); every
/// role's model, effort and `max_tokens` pinned ([`MODEL`], [`EFFORT`], [`max_tokens`]);
/// `ARC_RUN_ID` set to the marked live-lite run id ([`arc_llm::budget::live_lite_run_id`], D64),
/// never the caller's; every other variable unset, whatever `env` holds (`ARC_RECORD`,
/// `ARC_FIXTURES_DIR`, `ANTHROPIC_BASE_URL`, ...).
pub(crate) fn lookup(env: impl Fn(&str) -> Option<String>) -> impl Fn(&str) -> Option<String> {
    move |k: &str| {
        if PASSED.contains(&k) {
            return env(k);
        }
        if k == arc_llm::budget::RUN_ID_ENV {
            return Some(arc_llm::budget::live_lite_run_id());
        }
        if k == BUDGET_ENV {
            return env(k).map(|v| clamp(&v));
        }
        Role::ALL.into_iter().find_map(|role| {
            if k == role.env_name("MODEL") {
                Some(MODEL.to_owned())
            } else if k == role.env_name("EFFORT") {
                Some(EFFORT.to_owned())
            } else if k == role.env_name("MAX_TOKENS") {
                Some(max_tokens(role).to_string())
            } else {
                None
            }
        })
    }
}

/// `value` (dollars, as `ARC_BUDGET_USD` takes them) at most [`LIVE_LITE_CAP`]; a value that is
/// not plain dollars is returned unchanged, for the guard to refuse.
fn clamp(value: &str) -> String {
    clamp_to(value, LIVE_LITE_CAP)
}

/// `value` (dollars, as `ARC_BUDGET_USD` takes them) at most `cap`; a value that is not plain
/// dollars is returned unchanged, for the guard to refuse.
pub(crate) fn clamp_to(value: &str, cap: MicroUsd) -> String {
    match dollars(value) {
        Some(v) => {
            let v = v.min(cap.0);
            format!("{}.{:06}", v / 1_000_000, v % 1_000_000)
        }
        // Not dollars by our reading: refused by the guard whatever it would accept, so a drift
        // between this parser and the guard's can only refuse a run, never lift the cap (fail
        // closed; M5/06 round 2).
        None => "invalid".to_owned(),
    }
}

/// Dollars like `5` or `0.25` (at most 6 decimals) in micro-dollars, checked exactly as the
/// guard parses `ARC_BUDGET_USD` (`budget::parse_usd`, private to arc-llm): `None` for anything
/// the guard refuses, an amount too large to count included, so [`clamp_to`] hands the guard an
/// invalid value and the guard
/// refuses it before any call (M5/06 round 1, Codex B4).
pub(crate) fn dollars(value: &str) -> Option<u64> {
    let t = value.trim();
    let (whole, frac) = t.split_once('.').unwrap_or((t, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(frac) || frac.len() > 6 {
        return None;
    }
    let frac: u64 = format!("{frac:0<6}").parse().ok()?;
    let whole: u64 = whole.parse().ok()?;
    whole.checked_mul(1_000_000)?.checked_add(frac)
}

/// The seed problem (`e2e_build`, the committed build fixtures).
pub(crate) const QUERY: &str = "Maya picks 24 apples in the morning and 0.5 times as many in the \
                         afternoon. How many apples does she pick in total?";
/// S's visible solution of [`QUERY`].
pub(crate) const TRANSCRIPT: &str = "In the afternoon she picks 24 * 0.5 = 12 apples. In total she \
                              picks 24 + 12 = 36 apples. The answer is 36.";
/// The golden label.
pub(crate) const GOLDEN: &str = "36";
/// The seed's parameters and root.
pub(crate) const MORNING: &str = "apples picked in the morning";
pub(crate) const FRACTION: &str = "fraction picked in the afternoon relative to the morning";
pub(crate) const TOTAL: &str = "total apples picked";
pub(crate) const ROOT: &str =
    "compute the total picked when the afternoon amount is a fraction of the morning amount";
/// S's system prompt.
pub(crate) const S_SYSTEM: &str = "Solve the math word problem. Show your steps briefly and end with \
                            \"The answer is N.\"";
/// The calibration calls' texts (A10).
pub(crate) const CAL_SYSTEM: &str = "Reply with a short JSON object.";
pub(crate) const CAL_USER: &str = "Write any short reply.";

/// T's fixed Phase 3 parameters (A7 4). `ParameterSpec` is non-exhaustive: it is read from
/// its serialised form, as a store manifest keeps it (D45 b).
pub(crate) fn specs() -> Vec<ParameterSpec> {
    let spec = |description: &str, example: &str| {
        json!({"description": description, "format_example": example,
               "valid_range": "a non-negative number"})
    };
    let specs = json!([spec(MORNING, "3"), spec(FRACTION, "0.5")]);
    serde_json::from_value(specs).unwrap_or_default()
}

/// J's fixed case (A7 3): the seed root's correct run and its reference.
pub(crate) fn judge_case() -> (CandidateRun, Reference) {
    let run = CandidateRun {
        description: ROOT.to_owned(),
        inputs: json!({MORNING: 24, FRACTION: 0.5}),
        outputs: json!({TOTAL: 36}),
        narration: vec![
            "afternoon apples: 24 * 0.5 = 12".to_owned(),
            "total apples: 24 + 12 = 36".to_owned(),
        ],
    };
    let reference = Reference {
        transcript: TRANSCRIPT.to_owned(),
        expected_answer: Some(GOLDEN.to_owned()),
        states_precision: false,
        root: true,
    };
    (run, reference)
}

/// T's Phase 3 specs from Phase 3's actual parameters, with the one mapping root validation
/// Stage 2 uses (`From<&Parameter>`, D67 a; §2.2.1, `validate_root`).
pub(crate) fn specs_of(params: &Parameters) -> Vec<ParameterSpec> {
    params.parameters.iter().map(ParameterSpec::from).collect()
}

/// Parameter specs from their serialised form; a value that is not one is an error (never an
/// empty list: T would then run on no parameters).
pub(crate) fn specs_from(specs: Vec<serde_json::Value>) -> Result<Vec<ParameterSpec>, String> {
    serde_json::from_value(serde_json::Value::Array(specs))
        .map_err(|e| format!("Phase 3's parameters as T's specs: {}", safe(&e)))
}

/// What a run does, besides its client and cap (the run profile shared by `live-lite` and the
/// Q6 spike, D65).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Plan {
    /// `max_reply_bytes` of the run's builder config.
    pub(crate) reply_bytes: usize,
    /// `max_transcript_bytes` of the run's builder config; `None` keeps the default.
    pub(crate) transcript_bytes: Option<usize>,
    /// B's Phases 1–4 read S's actual reply as the transcript (skipped unless S passed), and T
    /// extracts the parameters Phase 3 returned (skipped unless Phase 3 passed); otherwise the
    /// fixed [`TRANSCRIPT`] and [`specs`].
    pub(crate) chained: bool,
    /// The calibration pairs run after T.
    pub(crate) calibration: bool,
}

/// `live-lite`'s plan (D62).
pub(crate) const LIVE_LITE: Plan = Plan {
    reply_bytes: REPLY_BYTES,
    transcript_bytes: None,
    chained: false,
    calibration: true,
};

impl Plan {
    /// The builder config of a run of this plan: the defaults, the run's cap as the D43 build
    /// budget, [`FORMAT_RETRIES`], and the plan's reply and transcript caps.
    pub(crate) fn config(&self, cap: MicroUsd) -> BuilderConfig {
        let mut c = BuilderConfig::default();
        c.max_build_cost = cap;
        c.max_reply_bytes = self.reply_bytes;
        c.max_format_retries = FORMAT_RETRIES;
        if let Some(t) = self.transcript_bytes {
            c.max_transcript_bytes = t;
        }
        c
    }
}

/// The builder config of the run: the defaults, the run's cap as the D43 build budget,
/// [`REPLY_BYTES`] and [`FORMAT_RETRIES`].
pub(crate) fn builder_config(cap: MicroUsd) -> BuilderConfig {
    LIVE_LITE.config(cap)
}

/// The live client of the run and its cap, from the process environment `env` through
/// [`lookup`] (A4, A6): `e2e_live_lite` does nothing else before [`run`]. A setup error names
/// the variable, never its value (a misplaced key must not be printed, A3).
pub(crate) fn live_client(
    env: impl Fn(&str) -> Option<String>,
) -> Result<(LlmClient, MicroUsd), String> {
    let env = lookup(env);
    let client = LlmClient::live_from_env(&env).map_err(|e| setup_error(&e))?;
    let cap = BudgetConfig::from_env(&env)
        .map_err(|e| setup_error(&LlmError::Budget(e)))?
        .run_cap;
    Ok((client.with_call_log(), cap))
}

/// A setup error without any variable's value.
pub(crate) fn setup_error(e: &LlmError) -> String {
    match e {
        LlmError::Budget(BudgetError::InvalidEnv { var, .. }) => {
            format!("{var} is not a valid value (see scripts/gate)")
        }
        LlmError::Setup(SetupError::BadTimeout { .. }) => {
            "ARC_HTTP_TIMEOUT_SECS is not whole seconds > 0".to_owned()
        }
        LlmError::Setup(
            e @ (SetupError::NotLive | SetupError::MissingKey | SetupError::InvalidKey),
        ) => e.to_string(),
        LlmError::Budget(e @ (BudgetError::NoRunCap | BudgetError::NoLedgerDir)) => e.to_string(),
        _ => "live client setup failed".to_owned(),
    }
}

/// How one step (one call and its re-asks) ended (A7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It passed.
    Pass,
    /// The reply failed the structural check (`PhaseError::Schema`).
    Schema(String),
    /// A host validator refused the reply (`PhaseError::Invalid`; with no re-asks in the run, a
    /// build would have re-asked it).
    Invalid {
        /// Calls made.
        attempts: u32,
        /// The first problem, display-safe.
        first: String,
    },
    /// T's values break Phase 3's contracts (D67 a; chained runs only): a build fails the
    /// round and never re-asks. The first violation, display-safe.
    Contract(String),
    /// Stopped at `max_tokens`: its own outcome, never format drift.
    Truncated,
    /// An input (S's reply as B's transcript, say) over its cap; nothing was sent.
    InputTooLarge {
        /// Which input.
        what: &'static str,
        /// Its length in bytes (as sent, or a lower bound).
        len: usize,
        /// The cap.
        cap: usize,
    },
    /// A structured reply above [`REPLY_BYTES`].
    TooLarge {
        /// Its length in bytes.
        len: usize,
        /// The cap.
        cap: usize,
    },
    /// The model refused.
    Refused,
    /// The build budget, the guard or the run's stop latch refused it.
    CapRefused(String),
    /// A transport or API error.
    Transport(String),
    /// Not attempted, an earlier phase failed.
    Skipped,
    /// Anything else (a request the host refused to build), display-safe.
    Other(String),
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Outcome::Pass => f.write_str("pass"),
            Outcome::Schema(e) => write!(f, "schema failure: {e}"),
            Outcome::Invalid { attempts, first } => write!(
                f,
                "invalid after {attempts} attempt(s), a build would re-ask: {first}"
            ),
            Outcome::Contract(first) => {
                write!(
                    f,
                    "breaks Phase 3's contracts, a build fails the round: {first}"
                )
            }
            Outcome::Truncated => f.write_str("truncated (max_tokens)"),
            Outcome::TooLarge { len, cap } => write!(f, "reply too large ({len} > {cap} bytes)"),
            Outcome::InputTooLarge { what, len, cap } => {
                write!(f, "input too large ({what}: {len} > {cap} bytes, not sent)")
            }
            Outcome::Refused => f.write_str("refused"),
            Outcome::CapRefused(e) => write!(f, "cost-cap or guard refusal: {e}"),
            Outcome::Transport(e) => write!(f, "transport or API error: {e}"),
            Outcome::Skipped => f.write_str("skipped"),
            Outcome::Other(e) => write!(f, "error: {e}"),
        }
    }
}

fn safe(e: &impl fmt::Display) -> String {
    display_safe(&e.to_string())
}

/// The outcome of a client error.
pub(crate) fn llm_outcome(e: &LlmError) -> Outcome {
    match e {
        LlmError::Refused { .. } => Outcome::Refused,
        // A 2xx body that does not decode is the API's fault, not a refusal.
        LlmError::Budget(BudgetError::Undecodable { .. }) | LlmError::Transport(_) => {
            Outcome::Transport(safe(e))
        }
        LlmError::Budget(_) | LlmError::RunStopped { .. } => Outcome::CapRefused(safe(e)),
        _ => Outcome::Other(safe(e)),
    }
}

/// The outcome of a phase, J or T error.
pub(crate) fn phase_outcome(e: &PhaseError) -> Outcome {
    match e {
        PhaseError::Schema { .. } => Outcome::Schema(safe(e)),
        PhaseError::Invalid {
            attempts, problems, ..
        } => Outcome::Invalid {
            attempts: *attempts,
            first: problems
                .first()
                .map_or_else(String::new, |p| display_safe(p)),
        },
        PhaseError::Truncated { .. } => Outcome::Truncated,
        PhaseError::ReplyTooLarge { len, cap, .. } => Outcome::TooLarge {
            len: *len,
            cap: *cap,
        },
        PhaseError::CostCap { .. } => Outcome::CapRefused(safe(e)),
        PhaseError::InputTooLarge { what, len, cap, .. } => Outcome::InputTooLarge {
            what,
            len: *len,
            cap: *cap,
        },
        PhaseError::Llm { source, .. } => llm_outcome(source),
        _ => Outcome::Other(safe(e)),
    }
}

/// What a step was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// S's solve: one call, free text.
    Solve,
    /// A structured B, J or T call with its re-asks.
    Structured,
    /// A calibration call: one call, usage only.
    Calibration,
}

/// One step of the plan and the calls it made (indices into the call log).
#[derive(Debug, Clone)]
pub(crate) struct Step {
    /// The role.
    pub(crate) role: Role,
    /// The step's name, e.g. `phase 2` or `cal T with`.
    pub(crate) name: String,
    /// What it was.
    pub(crate) kind: Kind,
    /// How it ended.
    pub(crate) outcome: Outcome,
    /// Its calls in the call log.
    pub(crate) calls: Range<usize>,
    /// Its wall time in milliseconds.
    pub(crate) ms: u128,
}

impl Step {
    /// Whether this step fails the run: any outcome but a pass, except a truncated calibration
    /// call, which still reports the usage calibration reads (it is listed as truncated).
    pub(crate) fn fails(&self) -> bool {
        let truncated_calibration =
            self.kind == Kind::Calibration && self.outcome == Outcome::Truncated;
        self.outcome != Outcome::Pass && !truncated_calibration
    }
}

/// A finished run: its steps, the client's call log, the report and the verdict.
#[derive(Debug)]
pub(crate) struct Run {
    /// The plan's steps, in order.
    pub(crate) steps: Vec<Step>,
    /// Every call, in order.
    pub(crate) log: Vec<CallRecord>,
    /// The printed report.
    pub(crate) report: String,
    /// The plumbing problems (A7), empty when it holds.
    pub(crate) plumbing: Vec<String>,
    /// Whether every step passed and the plumbing holds.
    pub(crate) passed: bool,
}

/// Records each step's calls as a range of the client's call log.
struct Steps<'a> {
    client: &'a LlmClient,
    steps: Vec<Step>,
}

/// Where a step started: the call log's length and the time.
#[derive(Clone, Copy)]
struct Mark {
    call: usize,
    at: Instant,
}

impl Steps<'_> {
    fn mark(&self) -> Mark {
        Mark {
            call: self.client.call_log().len(),
            at: Instant::now(),
        }
    }

    fn push(&mut self, role: Role, name: &str, kind: Kind, start: Mark, outcome: Outcome) {
        let calls = start.call..self.client.call_log().len();
        let name = name.to_owned();
        let ms = start.at.elapsed().as_millis();
        self.steps.push(Step {
            role,
            name,
            kind,
            outcome,
            calls,
            ms,
        });
    }
}

/// A run's steps, call log and guard report, before any report is built.
#[derive(Debug)]
pub(crate) struct Executed {
    /// The plan's steps, in order.
    pub(crate) steps: Vec<Step>,
    /// Every call, in order.
    pub(crate) log: Vec<CallRecord>,
    /// The guard's report (`None` for a free client), or why it failed (display-safe).
    pub(crate) guard: Result<Option<arc_llm::RunReport>, String>,
}

/// Run `live-lite`'s plan on `client` (which must have its call log on) with the run's `cap`,
/// and build the report. Never panics; every failure is an outcome.
pub(crate) async fn run(client: Arc<LlmClient>, cap: MicroUsd) -> Run {
    let Executed { steps, log, guard } = execute(&client, cap, &LIVE_LITE).await;
    let plumbing = run_plumbing(&client, &log, guard.as_ref(), Rule::Guarded);
    let passed = plumbing.is_empty() && !steps.iter().any(Step::fails);
    let report = report(cap, &steps, &log, guard.as_ref(), &plumbing, passed);
    Run {
        steps,
        log,
        report,
        plumbing,
        passed,
    }
}

/// Run `plan` on `client` (which must have its call log on) with the run's `cap`: S, B's
/// Phases 1–4, J, T and (if the plan says so) calibration, each attempted whatever failed
/// before. Never panics; every failure is an outcome.
pub(crate) async fn execute(client: &Arc<LlmClient>, cap: MicroUsd, plan: &Plan) -> Executed {
    let mut steps = Steps {
        client,
        steps: Vec::new(),
    };
    let cfg = plan.config(cap);
    let setup = BuildBudget::new(&cfg)
        .map(Arc::new)
        .map_err(|e| safe(&e))
        .and_then(|budget| {
            let b = Builder::new(Arc::clone(client), cfg.clone(), Arc::clone(&budget));
            let j = Judge::new(Arc::clone(client), cfg.clone(), budget);
            Ok((b.map_err(|e| safe(&e))?, j.map_err(|e| safe(&e))?))
        });

    // 1. S.
    let start = steps.mark();
    let (outcome, solution) = solve(client).await;
    steps.push(Role::Source, "solve", Kind::Solve, start, outcome);
    let transcript = if plan.chained {
        solution.as_deref()
    } else {
        Some(TRANSCRIPT)
    };

    match &setup {
        Ok((builder, judge)) => {
            let params = analyze(&mut steps, builder, transcript).await;
            let start = steps.mark();
            let (case, reference) = judge_case();
            let outcome = match judge.judge(&case, &reference).await {
                Ok(_) => Outcome::Pass,
                Err(e) => phase_outcome(&e),
            };
            steps.push(Role::Judge, "verdict", Kind::Structured, start, outcome);
            let start = steps.mark();
            let specs = if plan.chained {
                params.as_ref().map(|(p, c)| Ok((specs_of(p), Some(c))))
            } else {
                Some(Ok::<_, String>((specs(), None)))
            };
            let outcome = match specs {
                None => Outcome::Skipped,
                Some(Err(e)) => Outcome::Other(e),
                Some(Ok((specs, contracts))) => extract(builder, &specs, contracts).await,
            };
            steps.push(Role::Target, "extraction", Kind::Structured, start, outcome);
            if plan.calibration {
                calibrate(&mut steps, builder, judge).await;
            }
        }
        Err(e) => {
            // Every planned step is reported, stopped by the setup error (A7 as amended); it is
            // a setup error, not a cap refusal, whatever caused it.
            let start = steps.mark();
            let refused = || Outcome::Other(format!("setup: {e}"));
            for name in PHASES {
                steps.push(Role::Builder, name, Kind::Structured, start, refused());
            }
            steps.push(Role::Judge, "verdict", Kind::Structured, start, refused());
            steps.push(
                Role::Target,
                "extraction",
                Kind::Structured,
                start,
                refused(),
            );
            if plan.calibration {
                for (name, role) in CALIBRATIONS {
                    for with in ["with", "without"] {
                        let step = format!("cal {name} {with}");
                        steps.push(role, &step, Kind::Calibration, start, refused());
                    }
                }
            }
        }
    }
    // The builder and judge hold clones of the client: dropped here, so a caller can take the
    // client back (`Arc::try_unwrap`, then `LlmClient::finish`).
    drop(setup);
    let steps = steps.steps;
    let log = client.call_log();
    let guard = client.budget_report().await;
    let guard = guard.map_err(|e| safe(&e));
    Executed { steps, log, guard }
}

/// T's extraction of `specs` from [`QUERY`] (`Builder::extract_parameters`, Stage 2's path),
/// then, in a chained run, Stage 2's contract check on T's values (`check_outputs`, D67 a): a
/// value that breaks Phase 3's contracts is an invalid outcome, as Stage 2 would fail the round.
async fn extract(
    builder: &Builder,
    specs: &[ParameterSpec],
    contracts: Option<&Contracts>,
) -> Outcome {
    match builder.extract_parameters(QUERY, specs, 0).await {
        Ok(Ok(mut values)) => {
            let descriptions: Vec<&str> = specs.iter().map(|s| s.description.as_str()).collect();
            let check = arc_build::validate::contract::check_outputs;
            let broken = contracts.map(|c| check(c, &descriptions, &mut values));
            match broken.as_deref() {
                Some([first, ..]) => Outcome::Contract(display_safe(&first.message)),
                _ => Outcome::Pass,
            }
        }
        Ok(Err(problems)) => Outcome::Invalid {
            attempts: 1 + FORMAT_RETRIES,
            first: problems
                .first()
                .map_or_else(String::new, |p| display_safe(p)),
        },
        Err(RootError::Model { source }) => phase_outcome(&source),
        Err(e @ RootError::CostCap { .. }) => Outcome::CapRefused(safe(&e)),
        Err(e) => Outcome::Other(safe(&e)),
    }
}

/// S's solve: `end_turn` and non-empty text. On a pass, also S's reply text (B's transcript in
/// a chained plan; never printed).
async fn solve(client: &LlmClient) -> (Outcome, Option<String>) {
    let system = vec![SystemBlock::text(S_SYSTEM)];
    let req = match client
        .roles()
        .get(Role::Source)
        .request(system, vec![Message::user(QUERY)])
    {
        Ok(req) => req,
        Err(e) => return (Outcome::Other(safe(&e)), None),
    };
    match client.complete(Role::Source, req).await {
        Ok(r) if r.stop_reason == StopReason::MaxTokens => (Outcome::Truncated, None),
        Ok(r) if r.stop_reason == StopReason::EndTurn && !r.text().trim().is_empty() => {
            (Outcome::Pass, Some(r.text()))
        }
        Ok(r) => (
            Outcome::Other(format!(
                "stop reason {} with {} text bytes",
                stop_name(&r.stop_reason),
                r.text().len()
            )),
            None,
        ),
        Err(e) => (llm_outcome(&e), None),
    }
}

/// A stop reason as the report prints it: a known name, or `other` (the API's string is never
/// printed: it could hold anything, a misplaced key included).
pub(crate) fn stop_name(r: &StopReason) -> &'static str {
    match r {
        StopReason::EndTurn => "end_turn",
        StopReason::MaxTokens => "max_tokens",
        StopReason::StopSequence => "stop_sequence",
        StopReason::ToolUse => "tool_use",
        StopReason::PauseTurn => "pause_turn",
        StopReason::Refusal => "refusal",
        StopReason::Other(_) => "other",
    }
}

/// B's phases, as the steps are named.
pub(crate) const PHASES: [&str; 4] = ["phase 1", "phase 2", "phase 3", "phase 4"];
/// The calibration schemas, as the steps are named, with the role each is sent as.
pub(crate) const CALIBRATIONS: [(&str, Role); 6] = [
    ("phase 1", Role::Builder),
    ("phase 2", Role::Builder),
    ("phase 3", Role::Builder),
    ("phase 4", Role::Builder),
    ("J", Role::Judge),
    ("T", Role::Target),
];

/// B's Phases 1–4 on `transcript` (all skipped without one), chained; a phase after a failed
/// one is skipped. Phase 3's parameters, if it passed.
async fn analyze(
    steps: &mut Steps<'_>,
    b: &Builder,
    transcript: Option<&str>,
) -> Option<(Parameters, Contracts)> {
    let names = PHASES;
    let push = |steps: &mut Steps<'_>, i: usize, start, r: Result<(), PhaseError>| {
        let outcome = r.map_or_else(|e| phase_outcome(&e), |()| Outcome::Pass);
        steps.push(Role::Builder, names[i], Kind::Structured, start, outcome);
    };
    let mut iso = None;
    if let Some(transcript) = transcript {
        let start = steps.mark();
        let isolation = b.isolate(QUERY, transcript).await;
        iso = isolation.as_ref().ok().cloned();
        push(steps, 0, start, isolation.map(drop));
    }
    let transcript = transcript.unwrap_or_default();
    let mut dec = None;
    if let Some(iso) = &iso {
        let start = steps.mark();
        let r = b.decompose(QUERY, transcript, iso).await;
        dec = r.as_ref().ok().cloned();
        push(steps, 1, start, r.map(drop));
    }
    let mut params = None;
    if let (Some(iso), Some(dec)) = (&iso, &dec) {
        let start = steps.mark();
        let r = b.recognize_parameters(QUERY, iso, dec).await;
        params = r.as_ref().ok().cloned();
        push(steps, 2, start, r.map(drop));
    }
    if let (Some(iso), Some(dec), Some((params, _))) = (&iso, &dec, &params) {
        let start = steps.mark();
        let r = b.plan(transcript, iso, dec, params, &[]).await;
        push(steps, 3, start, r.map(drop));
    }
    let done = steps
        .steps
        .iter()
        .filter(|s| s.role == Role::Builder)
        .count();
    for name in &names[done..] {
        let start = steps.mark();
        steps.push(
            Role::Builder,
            name,
            Kind::Structured,
            start,
            Outcome::Skipped,
        );
    }
    params
}

/// The calibration schemas (A10 2), with the role each is sent as.
pub(crate) fn calibration_schemas<'a>(
    b: &'a Builder,
    j: &'a Judge,
) -> Vec<(&'static str, Role, &'a JsonSchema)> {
    let phases = [
        ("phase 1", Phase::Isolation),
        ("phase 2", Phase::Decomposition),
        ("phase 3", Phase::Parameters),
        ("phase 4", Phase::Planning),
    ];
    let mut out: Vec<_> = (phases.into_iter())
        .filter_map(|(name, p)| Some((name, Role::Builder, b.reply_schema(p)?)))
        .collect();
    out.push(("J", Role::Judge, j.reply_schema()));
    if let Some(t) = b.reply_schema(Phase::Extraction { round: 0 }) {
        out.push(("T", Role::Target, t));
    }
    out
}

/// A10 2: per schema, one call with the format and one without.
async fn calibrate(steps: &mut Steps<'_>, b: &Builder, j: &Judge) {
    let client = steps.client;
    for (name, role, schema) in calibration_schemas(b, j) {
        let mut cfg = client.roles().get(role).clone();
        cfg.max_tokens = std::num::NonZeroU32::MIN.saturating_add(CALIBRATION_MAX_TOKENS - 1);
        for with in [true, false] {
            let system = vec![SystemBlock::text(CAL_SYSTEM)];
            let messages = vec![Message::user(CAL_USER)];
            let req = if with {
                cfg.structured_request(system, messages, schema)
            } else {
                cfg.request(system, messages)
            };
            let start = steps.mark();
            let outcome = match req {
                Ok(req) => match client.complete(role, req).await {
                    Ok(r) if r.stop_reason == StopReason::MaxTokens => Outcome::Truncated,
                    Ok(_) => Outcome::Pass,
                    Err(e) => llm_outcome(&e),
                },
                Err(e) => Outcome::Other(safe(&e)),
            };
            let step = format!("cal {name} {}", if with { "with" } else { "without" });
            steps.push(role, &step, Kind::Calibration, start, outcome);
        }
    }
}

/// Total prompt tokens of a reply (D15): input + cache read + cache write.
pub(crate) fn prompt_tokens(c: &CallRecord) -> Option<u64> {
    let t = &c.usage.as_ref()?.tokens;
    Some(
        t.input_tokens
            .saturating_add(t.cache_read_tokens())
            .saturating_add(t.cache_write_tokens()),
    )
}

/// The D61 d excess of a structured call: total prompt tokens − the request's bytes.
pub(crate) fn excess(c: &CallRecord) -> Option<i128> {
    c.schema.as_ref()?;
    Some(i128::from(prompt_tokens(c)?) - i128::from(c.request_bytes?))
}

/// A served model as the report prints it: the ledger's character rule, else `<invalid>`.
pub(crate) fn model_name(m: &str) -> String {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"._:@-".contains(&b);
    if !m.is_empty() && m.len() <= 128 && m.bytes().all(ok) {
        m.to_owned()
    } else {
        "<invalid>".to_owned()
    }
}

/// Which plumbing rule a run checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rule {
    /// [`plumbing`]: the per-call checks and the guard's counts (a free client is a problem).
    Guarded,
    /// [`call_problems`] only: a free client, which has no guard.
    PerCall,
}

/// The plumbing problems after a run: [`plumbing`] under [`Rule::Guarded`] (`live-lite` always: a free
/// client is itself a problem there), else only [`call_problems`] (a free replay of the Q6
/// spike, which has no guard); and a full call log.
pub(crate) fn run_plumbing(
    client: &LlmClient,
    log: &[CallRecord],
    guard: Result<&Option<arc_llm::RunReport>, &String>,
    rule: Rule,
) -> Vec<String> {
    let mut problems = if rule == Rule::Guarded {
        plumbing(log, guard)
    } else {
        call_problems(log)
    };
    let dropped = client.call_log_dropped();
    if dropped > 0 {
        problems.push(format!("{dropped} calls were not logged (log full)"));
    }
    problems
}

/// The per-call half of [`plumbing`], which also applies to a free client: every reply carries
/// usage; no charge above its reservation.
pub(crate) fn call_problems(log: &[CallRecord]) -> Vec<String> {
    let mut problems = Vec::new();
    for (i, c) in log.iter().enumerate() {
        let n = i + 1;
        if c.replied && c.usage.is_none() {
            problems.push(format!("call {n}: a reply without usage"));
        }
        if let (Some(cost), Some(reserved)) = (c.cost, c.reservation)
            && cost > reserved
        {
            problems.push(format!(
                "call {n} ({}): charged {cost} above its reservation {reserved}",
                c.role
            ));
        }
    }
    problems
}

/// A7's plumbing rule: every reply carries usage; no charge above its reservation; the guard's
/// call counts per role equal the calls the report lists; no reservation left open.
pub(crate) fn plumbing(
    log: &[CallRecord],
    guard: Result<&Option<arc_llm::RunReport>, &String>,
) -> Vec<String> {
    let mut problems = call_problems(log);
    match guard {
        Ok(Some(report)) => {
            for role in Role::ALL {
                let listed = log
                    .iter()
                    .filter(|c| c.role == role && c.reservation.is_some())
                    .count();
                let stats = report.role(role);
                if u64::from(stats.calls) != listed as u64 {
                    problems.push(format!(
                        "role {role}: the guard counts {} calls, the report lists {listed}",
                        stats.calls
                    ));
                }
                if stats.open > 0 {
                    problems.push(format!(
                        "role {role}: {} reservations left open",
                        stats.open
                    ));
                }
            }
        }
        Ok(None) => problems.push("no guard report: not a paid client".to_owned()),
        Err(e) => problems.push(format!("the guard report failed: {e}")),
    }
    problems
}

pub(crate) fn opt(v: Option<impl fmt::Display>) -> String {
    v.map_or_else(|| "-".to_owned(), |v| v.to_string())
}

/// Token and cost sums of some calls (`u128` tokens: no usage value overflows them).
#[derive(Default)]
pub(crate) struct Sums {
    /// A free client's calls: reserved and refused print as `-` (nothing is ever reserved).
    free: bool,
    calls: usize,
    reserved: usize,
    input: u128,
    output: u128,
    cache_read: u128,
    cache_write: u128,
    cost: MicroUsd,
}

impl Sums {
    /// Empty sums; `free` for a free client's calls.
    pub(crate) fn new(free: bool) -> Self {
        Self {
            free,
            ..Self::default()
        }
    }

    pub(crate) fn add(&mut self, c: &CallRecord) {
        self.calls += 1;
        self.reserved += usize::from(c.reservation.is_some());
        if let Some(u) = &c.usage {
            self.input += u128::from(u.tokens.input_tokens);
            self.output += u128::from(u.tokens.output_tokens);
            self.cache_read += u128::from(u.tokens.cache_read_tokens());
            self.cache_write += u128::from(u.tokens.cache_write_tokens());
        }
        self.cost = MicroUsd(
            self.cost
                .0
                .saturating_add(c.cost.unwrap_or(MicroUsd::ZERO).0),
        );
    }
}

impl fmt::Display for Sums {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (reserved, refused) = if self.free {
            ("-".to_owned(), "-".to_owned())
        } else {
            (
                self.reserved.to_string(),
                (self.calls - self.reserved).to_string(),
            )
        };
        write!(
            f,
            "calls={} reserved={reserved} refused={refused} in={} out={} cache_read={} \
             cache_write={} cost={}",
            self.calls, self.input, self.output, self.cache_read, self.cache_write, self.cost
        )
    }
}

/// One call's report line (format in the module docs); `n` is 1-based.
pub(crate) fn call_line(n: usize, step: &Step, c: &CallRecord) -> String {
    let u = c.usage.as_ref().map(|u| u.tokens);
    let format = match (&c.schema, excess(c)) {
        (Some(schema), over) => {
            format!("yes schema_bytes={} excess={}", schema.len(), opt(over))
        }
        (None, _) => "no".to_owned(),
    };
    let stop_reason = c.stop_reason.as_ref().map(stop_name);
    format!(
        "call {n} {} {} served={} in={} out={} cache_read={} cache_write={} bytes={} \
         format={format} stop={} reserved={} cost={}",
        step.role,
        step.name,
        opt(c.served_model.as_deref().map(model_name)),
        opt(u.map(|u| u.input_tokens)),
        opt(u.map(|u| u.output_tokens)),
        opt(u.map(|u| u.cache_read_tokens())),
        opt(u.map(|u| u.cache_write_tokens())),
        opt(c.request_bytes),
        opt(stop_reason),
        opt(c.reservation),
        opt(c.cost),
    )
}

/// The report (format in the module docs).
pub(crate) fn report(
    cap: MicroUsd,
    steps: &[Step],
    log: &[CallRecord],
    guard: Result<&Option<arc_llm::RunReport>, &String>,
    plumbing: &[String],
    passed: bool,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "live-lite report (D62): model {MODEL}, cap {cap}");
    write_calls(&mut out, steps, log, false);
    write_totals(&mut out, log, guard, Counts::Guard);
    let n = PriceTable::bundled().map_or(0, |p| p.structured_output_tokens());
    let excesses: Vec<(usize, i128)> = (log.iter().enumerate())
        .filter_map(|(i, c)| Some((i + 1, excess(c)?)))
        .collect();
    let max = excesses.iter().max_by_key(|(_, e)| *e);
    let over: Vec<String> = (excesses.iter())
        .filter(|(_, e)| *e > i128::from(n))
        .map(|(i, _)| i.to_string())
        .collect();
    let _ = writeln!(
        out,
        "calibration: structured_output_tokens={n} max_excess={} over_n={}",
        max.map_or_else(|| "-".to_owned(), |(i, e)| format!("{e} (call {i})")),
        if over.is_empty() {
            "none".to_owned()
        } else {
            over.join(",")
        },
    );
    let cal = |name: &str| {
        let step = steps.iter().find(|s| s.name == name)?;
        log.get(step.calls.clone().next()?)
    };
    for (schema, _) in CALIBRATIONS {
        let with = cal(&format!("cal {schema} with"));
        let without = cal(&format!("cal {schema} without"));
        let (p_with, p_without) = (
            with.and_then(prompt_tokens),
            without.and_then(prompt_tokens),
        );
        let diff = p_with
            .zip(p_without)
            .map(|(a, b)| i128::from(a) - i128::from(b));
        let bytes = with.and_then(|c| c.schema.as_ref()).map(String::len);
        let _ = writeln!(
            out,
            "calibration pair {schema} schema_bytes={} with={} without={} diff={}",
            opt(bytes),
            opt(p_with),
            opt(p_without),
            opt(diff),
        );
    }
    let _ = writeln!(
        out,
        "calibration note: measured on {MODEL} only; N also applies to claude-opus-5-5, whose \
         injected prompt and tokenizer may differ (checked at Q6)"
    );
    for s in steps {
        let _ = writeln!(out, "outcome {} {}: {}", s.role, s.name, s.outcome);
    }
    write_verdict(&mut out, steps, plumbing, passed, |s| s.outcome.to_string());
    out
}

/// The report's call lines (shared by `live-lite` and the Q6 spike): one per call, in plan
/// order; with ` ms=<step wall time>` when `ms`.
pub(crate) fn write_calls(out: &mut String, steps: &[Step], log: &[CallRecord], ms: bool) {
    for step in steps {
        for i in step.calls.clone() {
            if let Some(c) = log.get(i) {
                let line = call_line(i + 1, step, c);
                let _ = if ms {
                    writeln!(out, "{line} ms={}", step.ms)
                } else {
                    writeln!(out, "{line}")
                };
            }
        }
    }
}

/// How the totals print reserved and refused calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Counts {
    /// As the guard saw them (`live-lite`'s format, any client).
    Guard,
    /// `-`: a free client reserves nothing, so it refuses nothing either.
    Free,
}

/// The report's per-role and run totals and the guard's report (shared); [`Counts::Free`]
/// prints a free client's reserved and refused counts as `-`.
pub(crate) fn write_totals(
    out: &mut String,
    log: &[CallRecord],
    guard: Result<&Option<arc_llm::RunReport>, &String>,
    counts: Counts,
) {
    for role in [Role::Source, Role::Builder, Role::Judge, Role::Target] {
        let mut sums = Sums::new(counts == Counts::Free);
        for c in log.iter().filter(|c| c.role == role) {
            sums.add(c);
        }
        let _ = writeln!(out, "role {role} {sums}");
    }
    let mut total = Sums::new(counts == Counts::Free);
    for c in log {
        total.add(c);
    }
    let _ = writeln!(out, "total {total}");
    let _ = writeln!(out, "guard:");
    let _ = match guard {
        Ok(Some(r)) => writeln!(out, "{r}"),
        Ok(None) => writeln!(out, "(free client: no guard)"),
        Err(e) => writeln!(out, "(report failed: {e})"),
    };
}

/// The report's `plumbing:` and `result:` lines (shared); `describe` names a failed step's
/// outcome.
pub(crate) fn write_verdict(
    out: &mut String,
    steps: &[Step],
    plumbing: &[String],
    passed: bool,
    describe: impl Fn(&Step) -> String,
) {
    let _ = writeln!(
        out,
        "plumbing: {}",
        if plumbing.is_empty() {
            "ok".to_owned()
        } else {
            plumbing.join("; ")
        }
    );
    let failed: Vec<String> = (steps.iter())
        .filter(|s| s.fails())
        .map(|s| format!("{} {}: {}", s.role, s.name, describe(s)))
        .collect();
    let _ = if passed {
        writeln!(out, "result: PASS")
    } else if failed.is_empty() {
        writeln!(out, "result: FAIL (plumbing)")
    } else {
        writeln!(out, "result: FAIL ({})", failed.join("; "))
    };
}

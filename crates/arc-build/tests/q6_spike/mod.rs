//! The Q6 spike (D65, slice M5/06): one live run on the **configured production models**
//! (`RoleConfig::default_for`: S, B, J on Opus 5.5 at effort `high`, T on Haiku 5.5), recorded
//! as replay fixtures. Shared by the ignored live test `e2e_q6_spike` (the real API, started only
//! by the user), the replayed counterpart `q6_spike_replay` and the fake proofs `q6_spike_fake`
//! (both in `gate test`). It is a test module: no crate ships a runner.
//!
//! It runs `live-lite`'s driver ([`live_lite::execute`]) with the spike's [`PLAN`], so it adds no
//! path to the API: every call goes through `LlmClient::complete` (the M2 guard) and every B, J
//! and T call also through the D43 build budget, both capped at `min(ARC_BUDGET_USD, $4.00)`.
//!
//! # Plan (A1)
//! In order, each attempted whatever failed before it: S solves the seed query (free text,
//! [`live_lite::S_SYSTEM`]); B's Phases 1–4 (§2.2.1) chained on **S's actual reply** as the
//! transcript (D20; skipped unless S passed, a later phase skipped after a failed one); J judges
//! `live-lite`'s fixed case (committee of one, §3.4); T extracts the parameters **Phase 3
//! returned** from the query (`Builder::extract_parameters`, root validation Stage 2's path;
//! skipped unless Phase 3 passed). At most 7 `complete` calls; no calibration, no Phase 5.
//!
//! # Report format (A8)
//! Printed at the end of every run, pass or fail. No model text: only roles, steps, statuses and
//! numbers; error texts go through `display_safe`. Lines, in order:
//! ```text
//! q6-spike report (D65): cap <$>
//! role-config <S|B|J|T> model=<m> effort=<e> max_tokens=<n> cache=<5m|1h|none>
//! call <n> <role> <step> served=.. in=.. out=.. cache_read=.. cache_write=.. bytes=.. format=.. stop=.. reserved=<$|-> cost=<$|-> ms=<step wall time>
//! role <S|B|J|T> calls=.. reserved=.. refused=.. in=.. out=.. cache_read=.. cache_write=.. cost=..
//! total ...
//! guard:
//! <RunReport, or "(free client: no guard)">
//! n-check <model> structured_output_tokens=<N> max_excess=<n|-> (call <n>) status=<ok|close|over|->
//! prompt-cache B cache_write=<n> cache_read=<n> reasks=<n>
//! prompt-cache note: reads are possible only on a re-ask ...   (only when reads and re-asks are 0)
//! outcome <role> <step>: <pass|schema|invalid|too large|truncated|refused|cap|setup|transport|other|skipped> tries=<n>[ (<detail>)]
//! plumbing: <ok | problem; ...>
//! result: <PASS | FAIL (...)>
//! ```
//! The **replay-stable part** ([`stable`], A9) is every `call` line up to ` reserved=`, the
//! `n-check` and `prompt-cache` lines and every `outcome` line; reservations, costs, the guard's
//! report, the guard-based plumbing and wall times are not compared (a replay client is free).
//! N-check status: `ok` below 80% of N, `close` from 80% to N, `over` above N.

// Shared by three test binaries, each using a part of it.
#![allow(dead_code)]

use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_build::{BuilderConfig, display_safe};
use arc_llm::client::{FIXTURES_ENV, LIVE_ENV, RECORD_ENV};
use arc_llm::wire::Message;
use arc_llm::{
    BudgetConfig, CallRecord, FakeTransport, LlmClient, LlmError, MicroUsd, PriceTable,
    RecordingTransport, Role, RoleConfig, RoleConfigs, SetupError, Transport,
};
use serde_json::json;

use crate::live_lite::{self, Executed, Kind, Outcome, Plan, Step};

/// The run's hard cap ($4.00, A4): the guard's run cap and the D43 build budget are
/// `min(ARC_BUDGET_USD, Q6_CAP)`. No environment variable raises it.
pub(crate) const Q6_CAP: MicroUsd = MicroUsd(4_000_000);
/// The opt-in (A2): without `ARC_Q6_SPIKE=1` the live test makes no call and touches no file.
pub(crate) const OPT_IN: &str = "ARC_Q6_SPIKE";
/// `max_reply_bytes` of the run (A6): each artifact a later B phase carries is at most this.
pub(crate) const REPLY_BYTES: usize = 8 * 1024;
/// `max_transcript_bytes` of the run (A6): S's reply above it is B's input too large, not sent.
pub(crate) const TRANSCRIPT_BYTES: usize = 8 * 1024;
/// The ledger run id's prefix (A4); never `live-lite-` (D64's monthly counter must not count it).
pub(crate) const RUN_MARK: &str = "q6-spike-";
/// The report's file in the fixture directory (A7).
pub(crate) const REPORT_FILE: &str = "report.txt";
/// The spike's run profile (A1, A6): chained, no calibration, 8 KiB reply and transcript caps,
/// no re-asks (`live_lite::FORMAT_RETRIES`), everything else `BuilderConfig::default()`.
pub(crate) const PLAN: Plan = Plan {
    reply_bytes: REPLY_BYTES,
    transcript_bytes: Some(TRANSCRIPT_BYTES),
    chained: true,
    calibration: false,
};
/// The report's first line, up to the cap.
const HEADER: &str = "q6-spike report (D65): cap ";
/// The marker a recording run holds in its fixture directory (A7, round 1 Codex M1): created
/// atomically before the emptiness check, removed after `report.txt` is published.
pub(crate) const LOCK_FILE: &str = ".q6-recording";
/// Largest `report.txt` replay reads (a report is a few KiB).
pub(crate) const MAX_REPORT_BYTES: u64 = 1024 * 1024;
/// Outcome labels a free replay cannot reproduce: a guard or build-budget refusal (`cap`), a
/// setup error and a transport error are decided before or without a recorded reply. A model
/// refusal (`refused`) is a recorded 2xx reply and replays.
pub(crate) const UNREPLAYABLE: [&str; 3] = ["cap", "setup", "transport"];
/// What the live test prints instead of a report that failed the secret scan (round 1 Codex B3).
pub(crate) const WITHHELD: &str = "q6-spike report withheld: it failed the fixtures' secret scan, so \
     it is neither printed nor written (D65); delete the fixture directory and check the run";

/// The fixed fixture directory of the live run (A7). Only the user's run creates it.
pub(crate) fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/q6_spike")
}

/// The ledger run id of a spike run: [`RUN_MARK`] and this process's default run id
/// (`<UTC timestamp>-<pid>`, fixed per process).
pub(crate) fn run_id() -> String {
    let marked = arc_llm::budget::live_lite_run_id();
    let default = marked.strip_prefix("live-lite-").unwrap_or(&marked);
    format!("{RUN_MARK}{default}")
}

/// The builder config of a spike run with `cap` ([`PLAN`]).
pub(crate) fn builder_config(cap: MicroUsd) -> BuilderConfig {
    PLAN.config(cap)
}

/// The environment the live client is built from (A3, A4, A7): the `live_lite::PASSED`
/// variables as `env` has them; `ARC_BUDGET_USD` at most [`Q6_CAP`] (unset stays unset, so it is
/// refused; a malformed value is passed on, so it is refused too); `ARC_RUN_ID` [`run_id`];
/// recording on into `fixtures`; every other variable unset, whatever `env` holds (every
/// `ARC_MODEL_*`, `ARC_EFFORT_*`, `ARC_MAX_TOKENS_*`, `ANTHROPIC_BASE_URL`, the caller's
/// `ARC_RECORD` and `ARC_FIXTURES_DIR`, ...), so every role runs at `RoleConfig::default_for`.
pub(crate) fn lookup<E: Fn(&str) -> Option<String>>(
    env: E,
    fixtures: &Path,
) -> impl Fn(&str) -> Option<String> + use<E> {
    let fixtures = fixtures.to_string_lossy().into_owned();
    let run_id = run_id();
    move |k: &str| {
        if live_lite::PASSED.contains(&k) {
            return env(k);
        }
        match k {
            arc_llm::budget::RUN_ID_ENV => Some(run_id.clone()),
            live_lite::BUDGET_ENV => env(k).map(|v| live_lite::clamp_to(&v, Q6_CAP)),
            RECORD_ENV => Some("1".to_owned()),
            FIXTURES_ENV => Some(fixtures.clone()),
            _ => None,
        }
    }
}

/// A recording run's hold on its fixture directory ([`LOCK_FILE`]); dropping it removes the
/// marker.
#[derive(Debug)]
pub(crate) struct DirLock {
    path: PathBuf,
}

impl Drop for DirLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A7: take the fixture directory `dir` for one recording run, or refuse. It is created if
/// missing, then [`LOCK_FILE`] is created atomically in it (`create_new`: of two starters,
/// exactly one gets it), then the directory must hold nothing else (fixtures of two sessions
/// never mix; delete it to re-record). On refusal nothing of another run is touched.
pub(crate) fn claim(dir: &Path) -> Result<DirLock, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(LOCK_FILE);
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            return Err(format!(
                "{} is held by another Q6 recording ({LOCK_FILE}); if none is running, delete \
                 the directory to re-record",
                dir.display()
            ));
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    let lock = DirLock { path };
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut others = entries.filter(|e| e.as_ref().map_or(true, |e| e.file_name() != LOCK_FILE));
    if others.next().is_some() {
        return Err(format!(
            "{} exists and is not empty: delete it to re-record (fixtures of two sessions must \
             not mix)",
            dir.display()
        ));
    }
    Ok(lock)
}

/// Whether `dir` exists and holds anything (a missing directory holds nothing).
fn has_entries(dir: &Path) -> Result<bool, String> {
    match std::fs::read_dir(dir) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", dir.display())),
    }
}

/// A started live run: its client (call log on), its cap and its hold on the fixture directory.
#[derive(Debug)]
pub(crate) struct Started {
    /// The live client.
    pub(crate) client: LlmClient,
    /// `min(ARC_BUDGET_USD, Q6_CAP)`.
    pub(crate) cap: MicroUsd,
    /// The fixture directory's marker, held until the report is published.
    pub(crate) lock: DirLock,
}

/// A2, A3, A7: the live client of the run, or `None` (skip) without `ARC_Q6_SPIKE=1`. In
/// order: the opt-in (nothing read or touched without it); then `ARC_LIVE=1`,
/// `ANTHROPIC_API_KEY` and a valid `ARC_BUDGET_USD` (an error names the variable, never a
/// value); then the client, from [`lookup`], with its call log on (its other setup errors,
/// named the same way); then the fixture directory `dir` ([`claim`]), so a refusal touches no
/// file. Nothing is sent here.
pub(crate) fn start(
    env: impl Fn(&str) -> Option<String>,
    dir: &Path,
) -> Result<Option<Started>, String> {
    if env(OPT_IN).as_deref().map(str::trim) != Some("1") {
        return Ok(None);
    }
    let env = lookup(env, dir);
    let set = |k: &str| env(k).filter(|v| !v.trim().is_empty());
    if set(LIVE_ENV).as_deref().map(str::trim) != Some("1") {
        return Err(SetupError::NotLive.to_string());
    }
    if set("ANTHROPIC_API_KEY").is_none() {
        return Err(SetupError::MissingKey.to_string());
    }
    let cap = BudgetConfig::from_env(&env)
        .map_err(|e| live_lite::setup_error(&LlmError::Budget(e)))?
        .run_cap;
    // Every other setup refusal (timeout, monthly cap, ...) comes before the directory is
    // touched: the client is built (nothing is sent, the recorder writes only on a reply), then
    // the directory claimed.
    let client = LlmClient::live_from_env(&env).map_err(|e| live_lite::setup_error(&e))?;
    let lock = claim(dir)?;
    Ok(Some(Started {
        client: client.with_call_log(),
        cap,
        lock,
    }))
}

/// Where a recording run writes its report (A7), the secret the report is scanned for, and the
/// directory's marker (released after the report is published).
#[derive(Debug)]
pub(crate) struct Recording {
    /// The fixture directory.
    pub(crate) dir: PathBuf,
    /// The API key (never printed or written).
    pub(crate) secret: String,
    /// The hold on `dir` ([`claim`]), if the run took one.
    pub(crate) lock: Option<DirLock>,
}

/// Why `report.txt` was not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WriteError {
    /// The report failed the secret scan: it is printed nowhere ([`output`]).
    Scan(String),
    /// Creating or writing the file failed.
    Io(String),
}

/// A finished spike run.
#[derive(Debug)]
pub(crate) struct Q6Run {
    /// The plan's steps, in order.
    pub(crate) steps: Vec<Step>,
    /// Every call, in order.
    pub(crate) log: Vec<CallRecord>,
    /// The printed report.
    pub(crate) report: String,
    /// The plumbing problems (record errors included), empty when it holds.
    pub(crate) plumbing: Vec<String>,
    /// Whether every step passed and the plumbing holds.
    pub(crate) passed: bool,
    /// Whether `report.txt` was written (recording runs; `Ok` otherwise).
    pub(crate) written: Result<(), WriteError>,
}

/// What the live test prints: the report, unless it failed the secret scan, then only
/// [`WITHHELD`] (the scan governs stdout as well as `report.txt`).
pub(crate) fn output(run: &Q6Run) -> String {
    match &run.written {
        Ok(()) => run.report.clone(),
        Err(WriteError::Scan(_)) => WITHHELD.to_owned(),
        Err(WriteError::Io(e)) => format!(
            "{}report.txt was not written: {}",
            run.report,
            display_safe(e)
        ),
    }
}

/// Run the spike's [`PLAN`] on `client` (call log on) with `cap`, then take the record errors
/// (`LlmClient::finish`), build the report and, when `recording`, write it to `report.txt`
/// through the fixtures' secret scan. Never panics; every failure is an outcome or a problem.
pub(crate) async fn run(client: LlmClient, cap: MicroUsd, recording: Option<Recording>) -> Q6Run {
    let configs = role_configs(client.roles());
    let paid = client.is_paid();
    let client = Arc::new(client);
    let Executed { steps, log, guard } = live_lite::execute(&client, cap, &PLAN).await;
    // A free (replay) client has no guard: only the per-call half of the plumbing applies.
    let rule = if paid {
        live_lite::Rule::Guarded
    } else {
        live_lite::Rule::PerCall
    };
    let mut plumbing = live_lite::run_plumbing(&client, &log, guard.as_ref(), rule);
    match Arc::try_unwrap(client) {
        Ok(client) => {
            if let Err(LlmError::Record { errors, .. }) = client.finish().await {
                for e in errors {
                    plumbing.push(format!("record error: {}", display_safe(&e.to_string())));
                }
            }
        }
        Err(_) => plumbing.push("record errors unchecked: the client is still shared".into()),
    }
    let passed = plumbing.is_empty() && !steps.iter().any(Step::fails);
    let report = report(
        cap,
        &configs,
        &steps,
        &log,
        guard.as_ref(),
        &plumbing,
        passed,
    );
    // The recording (and its directory marker) is dropped only after the report is published.
    let written = match recording {
        Some(r) => write_report(&report, &r).await,
        None => Ok(()),
    };
    Q6Run {
        steps,
        log,
        report,
        plumbing,
        passed,
        written,
    }
}

/// The live test after [`start`]: the run, recorded into `dir` (holding `started`'s marker
/// until the report is published), and what the test prints ([`output`]) with its verdict, a
/// fixed text that never quotes the report.
pub(crate) async fn live(
    started: Started,
    secret: String,
    dir: PathBuf,
) -> (String, Result<(), &'static str>) {
    let recording = Recording {
        dir,
        secret,
        lock: Some(started.lock),
    };
    let run = run(started.client, started.cap, Some(recording)).await;
    let verdict = match &run.written {
        Err(WriteError::Scan(_)) => Err("Q6 spike: the report failed the secret scan"),
        Err(WriteError::Io(_)) => Err("Q6 spike: report.txt was not written"),
        Ok(()) if !run.passed => Err("Q6 spike failed; the report above lists each step's outcome"),
        Ok(()) => Ok(()),
    };
    (output(&run), verdict)
}

/// One line per role the plan uses: model, effort, `max_tokens`, B's cache TTL.
fn role_configs(roles: &RoleConfigs) -> String {
    let mut out = String::new();
    for role in [Role::Source, Role::Builder, Role::Judge, Role::Target] {
        let c = roles.get(role);
        let effort = serde_json::to_value(c.effort)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "-".to_owned());
        let cache = match c.cache_ttl {
            None => "none",
            Some(arc_llm::wire::CacheTtl::FiveMinutes) => "5m",
            Some(arc_llm::wire::CacheTtl::OneHour) => "1h",
        };
        let _ = writeln!(
            out,
            "role-config {role} model={} effort={effort} max_tokens={} cache={cache}",
            live_lite::model_name(&c.model),
            c.max_tokens
        );
    }
    out
}

/// A8 (e)'s label of an outcome.
pub(crate) fn label(o: &Outcome) -> &'static str {
    match o {
        Outcome::Pass => "pass",
        Outcome::Schema(_) => "schema",
        Outcome::Invalid { .. } => "invalid",
        Outcome::Contract(_) => "contract",
        Outcome::TooLarge { .. } | Outcome::InputTooLarge { .. } => "too large",
        Outcome::Truncated => "truncated",
        Outcome::Refused => "refused",
        Outcome::CapRefused(_) => "cap",
        Outcome::Other(e) if e.starts_with("setup: ") => "setup",
        Outcome::Transport(_) => "transport",
        Outcome::Skipped => "skipped",
        Outcome::Other(_) => "other",
    }
}

/// N-check status of `excess` against `n` (A8 c).
pub(crate) fn status(excess: i128, n: u64) -> &'static str {
    let n = i128::from(n);
    if excess > n {
        "over"
    } else if excess * 10 >= n * 8 {
        "close"
    } else {
        "ok"
    }
}

/// The report (format in the module docs).
fn report(
    cap: MicroUsd,
    configs: &str,
    steps: &[Step],
    log: &[CallRecord],
    guard: Result<&Option<arc_llm::RunReport>, &String>,
    plumbing: &[String],
    passed: bool,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{HEADER}{cap}");
    out.push_str(configs);
    // (a) calls; (b) totals and the guard.
    live_lite::write_calls(&mut out, steps, log, true);
    // A free client is exactly one without a guard report (`budget_report` is `Ok(None)`).
    let counts = if matches!(guard, Ok(None)) {
        live_lite::Counts::Free
    } else {
        live_lite::Counts::Guard
    };
    live_lite::write_totals(&mut out, log, guard, counts);
    n_check(&mut out, log);
    prompt_cache(&mut out, steps, log);
    // (e) outcomes.
    for s in steps {
        let tries = s.calls.len();
        let _ = match &s.outcome {
            Outcome::Pass | Outcome::Skipped => writeln!(
                out,
                "outcome {} {}: {} tries={tries}",
                s.role,
                s.name,
                label(&s.outcome)
            ),
            o => writeln!(
                out,
                "outcome {} {}: {} tries={tries} ({o})",
                s.role,
                s.name,
                label(o)
            ),
        };
    }
    // (f) plumbing and the verdict.
    live_lite::write_verdict(&mut out, steps, plumbing, passed, |s| {
        label(&s.outcome).to_owned()
    });
    out
}

/// A8 (c): the N check, per requested model of the structured calls.
fn n_check(out: &mut String, log: &[CallRecord]) {
    let n = PriceTable::bundled().map_or(0, |p| p.structured_output_tokens());
    let mut models: Vec<&str> = Vec::new();
    for c in log.iter().filter(|c| c.schema.is_some()) {
        if !models.contains(&c.model.as_str()) {
            models.push(&c.model);
        }
    }
    for model in models {
        let max = (log.iter().enumerate())
            .filter(|(_, c)| c.model == model)
            .filter_map(|(i, c)| Some((i + 1, live_lite::excess(c)?)))
            .max_by_key(|(_, e)| *e);
        let (max, state) = match max {
            Some((i, e)) => (format!("{e} (call {i})"), status(e, n)),
            None => ("-".to_owned(), "-"),
        };
        let _ = writeln!(
            out,
            "n-check {} structured_output_tokens={n} max_excess={max} status={state}",
            live_lite::model_name(model)
        );
    }
}

/// A8 (d): B's prompt cache: its cache writes and reads, and its re-asks.
fn prompt_cache(out: &mut String, steps: &[Step], log: &[CallRecord]) {
    let (mut write, mut read) = (0_u128, 0_u128);
    for c in log.iter().filter(|c| c.role == Role::Builder) {
        if let Some(u) = &c.usage {
            write += u128::from(u.tokens.cache_write_tokens());
            read += u128::from(u.tokens.cache_read_tokens());
        }
    }
    let reasks: usize = (steps.iter())
        .filter(|s| s.role == Role::Builder && s.kind == Kind::Structured)
        .map(|s| s.calls.len().saturating_sub(1))
        .sum();
    let _ = writeln!(
        out,
        "prompt-cache B cache_write={write} cache_read={read} reasks={reasks}"
    );
    if reasks == 0 && read == 0 {
        let _ = writeln!(
            out,
            "prompt-cache note: reads are possible only on a re-ask (each phase's request \
             differs from its first bytes on; D65)"
        );
    }
}

/// Check `text` with the recorder's own secret scan (D50 b: the key `secret`, `sk-ant-`,
/// `x-api-key`, decoded and joined strings): it is recorded, as the text of a fake reply, by a
/// [`RecordingTransport`] into a temporary directory, and refused if the recorder refuses it.
pub(crate) async fn scan(text: &str, secret: &str) -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| format!("scan directory: {e}"))?;
    let fake = FakeTransport::new();
    fake.push_raw(
        json!({
            "id": "msg_report", "type": "message", "role": "assistant",
            "model": "claude-opus-5-5", "stop_reason": "end_turn",
            "content": [{"type": "text", "text": text}],
            "usage": {"input_tokens": 0, "output_tokens": 0},
        })
        .to_string(),
    );
    let rec = RecordingTransport::new(fake, tmp.path(), vec![secret.to_owned().into()])
        .map_err(|e| format!("scan: {e}"))?;
    let req = RoleConfig::default_for(Role::Source)
        .request(vec![], vec![Message::user(REPORT_FILE)])
        .map_err(|e| format!("scan: {e}"))?;
    let _ = rec.send(&req).await;
    match rec.take_record_errors().first() {
        None => Ok(()),
        Some(e) => Err(format!("the report failed the secret scan: {e}")),
    }
}

/// A7: write `report` to `report.txt` in the fixture directory if it passes [`scan`].
async fn write_report(report: &str, r: &Recording) -> Result<(), WriteError> {
    scan(report, &r.secret).await.map_err(WriteError::Scan)?;
    let io = |p: &Path, e: std::io::Error| WriteError::Io(format!("{}: {e}", p.display()));
    std::fs::create_dir_all(&r.dir).map_err(|e| io(&r.dir, e))?;
    let path = r.dir.join(REPORT_FILE);
    std::fs::write(&path, report).map_err(|e| io(&path, e))
}

/// `report.txt` read bounded ([`MAX_REPORT_BYTES`]) and only from a regular file, opened
/// without blocking or following a link (as replay reads fixtures, D50 c).
pub(crate) fn read_report(path: &Path) -> Result<String, String> {
    use rustix::fs::{Mode, OFlags};
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, Mode::empty()).map_err(|e| err(&e))?;
    let file = std::fs::File::from(fd);
    let meta = file.metadata().map_err(|e| err(&e))?;
    if !meta.is_file() {
        return Err(err(&"not a regular file"));
    }
    let mut text = String::new();
    file.take(MAX_REPORT_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| err(&e))?;
    if text.len() as u64 > MAX_REPORT_BYTES {
        return Err(err(&format!("over {MAX_REPORT_BYTES} bytes")));
    }
    Ok(text)
}

/// A9: the replay-stable part of a report (see the module docs).
pub(crate) fn stable(report: &str) -> Vec<String> {
    (report.lines())
        .filter_map(|l| {
            if l.starts_with("call ") {
                Some(l.split(" reserved=").next().unwrap_or(l).to_owned())
            } else if l.starts_with("n-check ")
                || l.starts_with("prompt-cache ")
                || l.starts_with("outcome ")
            {
                Some(l.to_owned())
            } else {
                None
            }
        })
        .collect()
}

/// The cap a report was made with (its first line).
pub(crate) fn report_cap(report: &str) -> Option<MicroUsd> {
    let first = report.lines().next()?;
    let dollars = first.strip_prefix(HEADER)?.strip_prefix('$')?;
    live_lite::dollars(dollars).map(MicroUsd)
}

/// A replay of a recorded run.
#[derive(Debug)]
pub(crate) enum Replayed {
    /// The directory does not exist or is empty: nothing recorded yet.
    NoFixtures,
    /// The replayed run and the recorded report.
    Run {
        /// The replayed run.
        run: Box<Q6Run>,
        /// `report.txt` as recorded.
        recorded: String,
    },
}

/// A9: replay the run recorded in `dir` with the same role configs ([`RoleConfigs::defaults`])
/// and run settings ([`PLAN`], the recorded cap), offline and free. `NoFixtures` only when `dir`
/// does not exist or is empty; a directory without `report.txt` ([`read_report`]) is an error,
/// and so is a recorded run with an outcome a replay cannot reproduce ([`UNREPLAYABLE`]).
pub(crate) async fn replay(dir: &Path) -> Result<Replayed, String> {
    if !has_entries(dir)? {
        return Ok(Replayed::NoFixtures);
    }
    let path = dir.join(REPORT_FILE);
    let recorded = read_report(&path)?;
    let unreplayable: Vec<&str> = (recorded.lines())
        .filter(|l| l.starts_with("outcome "))
        .filter(|l| (UNREPLAYABLE.iter()).any(|w| l.contains(&format!(": {w} tries="))))
        .collect();
    if !unreplayable.is_empty() {
        return Err(format!(
            "{}: the recorded run is not replayable ({}); do not commit these fixtures, delete \
             the directory",
            path.display(),
            unreplayable.join("; ")
        ));
    }
    let cap = report_cap(&recorded).ok_or_else(|| format!("{}: no cap line", path.display()))?;
    let client = LlmClient::replay(RoleConfigs::defaults(), dir).with_call_log();
    let run = run(client, cap, None).await;
    Ok(Replayed::Run {
        run: Box::new(run),
        recorded,
    })
}

/// A9: the replayed report reproduces the recorded one's stable part (the differing lines
/// otherwise), and the plumbing that applies to a free client holds.
pub(crate) fn check_replay(run: &Q6Run, recorded: &str) -> Result<(), String> {
    // A replay miss fails on its own, whatever the recorded report says (round 1 Codex M4).
    let misses: Vec<String> = (run.log.iter().enumerate())
        .filter(|(_, c)| !c.replied)
        .map(|(i, c)| format!("call {} ({})", i + 1, c.role))
        .collect();
    if !misses.is_empty() {
        return Err(format!(
            "replay miss: no recorded reply for {}",
            misses.join(", ")
        ));
    }
    let (want, got) = (stable(recorded), stable(&run.report));
    if want.is_empty() {
        return Err("the recorded report has no replay-stable lines".to_owned());
    }
    if want != got {
        let mut diff = String::new();
        for i in 0..want.len().max(got.len()) {
            let (w, g) = (want.get(i), got.get(i));
            if w != g {
                let _ = writeln!(diff, "recorded: {w:?}\nreplayed: {g:?}");
            }
        }
        return Err(format!("the replay differs from the recording:\n{diff}"));
    }
    if !run.plumbing.is_empty() {
        return Err(format!("replay plumbing: {}", run.plumbing.join("; ")));
    }
    Ok(())
}

//! `arc build` (D53): input files, the store path checks (D53 d, then G5: not at, in or around
//! the serve log, M5/08g), the embedder (D63 g: before anything
//! that can start a container or send), for a live build the container build
//! environment (D60, replacing D58 b's opt-in) and the sweep of containers a killed `arc` left
//! (D60 d; M5/02's A10 refusal was lifted by M5/02b), the client (the live gate refuses here),
//! the toolchain check (replayed builds, which compile on the host), then the store key, the
//! store-vs-key-directory check (D58 c), then
//! [`build_cache`] (paper §2.2.1, via the 06a driver, D46). So an argument, input,
//! environment, store-path, embedder, container, client or toolchain error leaves no store
//! directory and no key file behind, and nothing is sent; a store holding the key directory is refused after
//! the key exists but before anything is sent or created.
//!
//! The only paid path is [`LlmClient::live_from_env`] (the M2 guard, D48) passed into
//! [`build_cache`], whose D43 cap applies on top; `--replay` builds [`LlmClient::replay`] and
//! never reads `ARC_LIVE`. No flag changes either cap. After the build the client is ended
//! ([`LlmClient::finish`]), so an incomplete recording is reported. The first SIGINT or SIGTERM
//! drops the build future, so the driver's cleanup and the guest build's limits still run; a
//! second one exits at once (exit 130 either way).

use std::future::Future;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use arc_build::store::MANIFEST_FILE;
use arc_build::{
    BuildEnv, BuildError, BuildFailure, BuildOutcome, BuildSummary, BuilderConfig,
    EmbedderIdentity, FunctionTests, RootTexts, StoreKey, SummaryHandle, build_cache, display_safe,
};
use arc_embed::Embedder;
use arc_host::{
    ContainerBuild, ContainerError, ContainerJobs, FunctionBuildConfig, LlmPrimitivesConfig,
};
use arc_llm::{BudgetError, LlmClient, LlmError, MicroUsd, RoleConfigs, SetupError};
use sha2::{Digest as _, Sha256};

use crate::args::BuildArgs;
use crate::embedder;
use crate::input::read_bounded;
use crate::note;

fn safe(e: &impl std::fmt::Display) -> String {
    display_safe(&e.to_string())
}

/// `e` and its sources, each escaped, joined by `: `.
pub(crate) fn safe_chain(e: &dyn std::error::Error) -> String {
    let mut text = display_safe(&e.to_string());
    let mut source = e.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&display_safe(&cause.to_string()));
        source = cause.source();
    }
    text
}

pub(crate) fn safe_path(path: &Path) -> String {
    display_safe(&path.display().to_string())
}

/// The base of the default store directory: the state dir `StoreKey::user` and the D18 ledger
/// use (`dirs::state_dir()`, else `dirs::data_dir()`).
pub(crate) fn state_base() -> Option<PathBuf> {
    dirs::state_dir().or_else(dirs::data_dir)
}

/// `<base>/reasoning-cache/caches/<first 16 lower hex of sha256(query)>` (D53 d): it depends only
/// on the query bytes.
pub(crate) fn default_store_dir(base: &Path, query: &str) -> PathBuf {
    let digest = hex::encode(Sha256::digest(query.as_bytes()));
    let name = digest.get(..16).unwrap_or(&digest);
    base.join("reasoning-cache").join("caches").join(name)
}

/// The store path must be UTF-8 without control characters (D53 d), both as given (made
/// absolute against the working directory) and as arc-host will see it after canonicalizing
/// (symlinks resolved): the guest build passes the canonical path to the compiler inside
/// `CARGO_ENCODED_RUSTFLAGS`, where U+001F separates arguments. A `..` component is refused,
/// since nothing after a missing component is resolved here.
pub(crate) fn check_store_path(store: &Path) -> Result<(), String> {
    if store.components().any(|c| c == Component::ParentDir) {
        return Err(format!(
            "store directory {}: the path has a `..` component; pass another --store DIR",
            safe_path(store)
        ));
    }
    let absolute = std::path::absolute(store)
        .map_err(|e| format!("store directory {}: {}", safe_path(store), safe(&e)))?;
    check_path_text(&absolute, "")?;
    let canonical = canonical_prefix(&absolute);
    if canonical != absolute {
        check_path_text(&canonical, " (resolved)")?;
    }
    Ok(())
}

/// The serve log's directory (D67 e), `ServeLog::user`'s; `None` when there is no state or
/// data directory (then there is no log to protect).
pub(crate) fn user_serve_log_dir() -> Option<PathBuf> {
    arc_serve::ServeLog::user()
        .ok()
        .map(|log| log.dir().to_owned())
}

/// `path` made absolute against the working directory, `.` and trailing separators dropped
/// (as `arc_serve::check_store_path` normalizes before resolving).
fn normalized(path: &Path) -> Option<PathBuf> {
    std::path::absolute(path)
        .ok()
        .map(|p| p.components().collect())
}

/// Whether `part` is an ancestor-or-self of `base` (normalized).
fn is_part_of(base: &Path, part: &Path) -> bool {
    normalized(base).is_some_and(|b| b.starts_with(part))
}

/// The most dangling links followed by [`dangling_log_overlap`].
const MAX_LINK_HOPS: usize = 8;

/// 08g Codex r1a 5: when the log path cannot be resolved because `link`, a part of it, is a
/// dangling symlink, the directory the log would be is the link's target joined with the rest
/// of the log path; if that target is (or is around) the still-missing store, creating the
/// store would make the log and the store one directory. Follows up to [`MAX_LINK_HOPS`]
/// dangling links textually (a relative target from the link's directory, `..` popped
/// lexically: only ever used to refuse more) and returns the overlapping log path, if any.
fn dangling_log_overlap(store: &Path, log_dir: &Path, link: &Path) -> Option<PathBuf> {
    let (mut log, mut link) = (normalized(log_dir)?, link.to_owned());
    for _ in 0..MAX_LINK_HOPS {
        let target = std::fs::read_link(&link).ok()?;
        let rest = log.strip_prefix(&link).ok()?;
        let joined = link.parent()?.join(target).join(rest);
        let mut next = PathBuf::new();
        for c in joined.components() {
            match c {
                Component::ParentDir => {
                    next.pop();
                }
                Component::CurDir => {}
                c => next.push(c),
            }
        }
        match arc_serve::check_store_path(store, &next) {
            Err(arc_serve::StorePathError::Overlaps { .. }) => return Some(next),
            Err(arc_serve::StorePathError::Unresolved { path, .. })
                if is_part_of(&next, &path) && !is_part_of(store, &path) =>
            {
                (log, link) = (next, path);
            }
            _ => return None,
        }
    }
    None
}

/// G5 (M5/08g, D67 e and f): the store must not be the serve log's directory `log_dir`, lie
/// inside it or contain it (`arc_serve::check_store_path`, called right after D53 d's
/// [`check_store_path`]). `Ok(None)`: no overlap, or no log directory. `Ok(Some(note))`: a
/// part of the **log** path exists but cannot be resolved (a dangling symlink at the log
/// directory, say): a log failure, not a refusal (Codex spec M2); `arc serve` serves without a
/// log and `arc build`, which writes none, proceeds. `Err`: a proven overlap, a `..`, or a
/// store path that cannot be resolved; both paths escaped, never the error's `Debug`.
///
/// The function resolves the store before the log, so an unresolvable part that is an
/// ancestor-or-self of the log path and not of the store path is the log's.
pub(crate) fn check_store_vs_serve_log(
    store: &Path,
    log_dir: Option<&Path>,
) -> Result<Option<String>, String> {
    use arc_serve::StorePathError;
    let Some(log_dir) = log_dir else {
        return Ok(None);
    };
    let refusal = |why: String| {
        format!(
            "store directory {}: {why}; pass another --store DIR",
            safe_path(store)
        )
    };
    match arc_serve::check_store_path(store, log_dir) {
        Ok(()) => Ok(None),
        Err(StorePathError::Overlaps { .. }) => Err(refusal(format!(
            "it is, lies inside or contains the serve log directory {}, and a store must stay \
             outside it",
            safe_path(log_dir)
        ))),
        Err(StorePathError::ParentTraversal { .. }) => Err(refusal(
            "the path has a `..` component, which is not allowed".to_owned(),
        )),
        Err(StorePathError::Unresolved { path, source }) => {
            if is_part_of(log_dir, &path) && !is_part_of(store, &path) {
                if let Some(target) = dangling_log_overlap(store, log_dir, &path) {
                    return Err(refusal(format!(
                        "the serve log directory {} leads through a dangling link to {}, which the store \
                         would create or overlap",
                        safe_path(log_dir),
                        safe_path(&target)
                    )));
                }
                Ok(Some(format!(
                    "the serve log directory {} cannot be resolved ({}: {}), so it was not \
                     compared with the store",
                    safe_path(log_dir),
                    safe_path(&path),
                    safe(&source)
                )))
            } else {
                Err(refusal(format!(
                    "cannot resolve {} to compare it with the serve log directory {}: {}",
                    safe_path(&path),
                    safe_path(log_dir),
                    safe(&source)
                )))
            }
        }
        Err(e) => Err(refusal(format!(
            "cannot compare it with the serve log directory {}: {}",
            safe_path(log_dir),
            safe(&e)
        ))),
    }
}

/// The store must not be the per-user signing key's directory or an ancestor of it (D58 c):
/// checked once the key exists (after `StoreKey::user`, before the build) by arc-build's one
/// rule, `StoreKey::check_store_dir` (directory identity against the key's directory as opened;
/// a store that does not exist is accepted; any other error looking is a refusal).
pub(crate) fn check_store_holds_no_key(store: &Path, key: &StoreKey) -> Result<(), String> {
    let why = match key.check_store_dir(store) {
        Ok(()) => return Ok(()),
        Err(arc_build::StoreError::HoldsKey { .. }) => {
            "it is or contains the directory of the per-user \
            signing key, so the store would contain the signing key"
                .to_owned()
        }
        Err(arc_build::StoreError::ParentTraversal { .. }) => {
            "the path has a `..` component, which is not allowed".to_owned()
        }
        Err(e) => format!(
            "cannot check that it does not hold the signing key: {}",
            safe(&e)
        ),
    };
    Err(format!(
        "store directory {}: {why}; pass another --store DIR",
        safe_path(store)
    ))
}

fn check_path_text(path: &Path, what: &str) -> Result<(), String> {
    match path.to_str() {
        None => Err(format!(
            "store directory{what} {}: the path is not valid UTF-8",
            safe_path(path)
        )),
        Some(text) if text.chars().any(char::is_control) => Err(format!(
            "store directory{what} {}: the path contains a control character, which the guest \
             build cannot pass to the compiler; pass another --store DIR",
            safe_path(path)
        )),
        Some(_) => Ok(()),
    }
}

/// `absolute` canonicalized: the path itself if it exists, else its nearest existing ancestor
/// canonicalized and joined with the rest (the store directory is created later; the path has
/// no `..`, see [`check_store_path`]).
pub(crate) fn canonical_prefix(absolute: &Path) -> PathBuf {
    let mut existing = absolute;
    let mut rest = Vec::new();
    loop {
        if let Ok(mut canonical) = existing.canonicalize() {
            canonical.extend(rest.iter().rev());
            return canonical;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return absolute.to_path_buf(),
        }
    }
}

/// The build environment `arc build` uses (D53 b, c; D63): `client` serves B, J and T; with
/// `primitives` it also serves the dispatched functions' `lm`/`extract`/`smart-convert`
/// (metered by the build cap, D46 f); `embedder` (the run's one, D63 a) serves B's reuse
/// search, registration, the store loader and the guests' `do`/`load`. The builder config is
/// [`BuilderConfig::default`] (the D43 $10 cap).
pub fn build_env(
    client: Arc<LlmClient>,
    embedder: Arc<dyn Embedder>,
    identity: EmbedderIdentity,
    function_build: FunctionBuildConfig,
    primitives: bool,
) -> BuildEnv {
    let mut env = BuildEnv::new(
        Arc::clone(&client),
        Arc::clone(&client),
        embedder,
        identity,
        function_build,
    );
    env.primitives = primitives.then(|| (client, LlmPrimitivesConfig::default()));
    env
}

/// The three texts, read with the builder's caps (D53 a).
pub(crate) struct Inputs {
    pub(crate) query: String,
    pub(crate) transcript: String,
    pub(crate) golden: String,
}

impl Inputs {
    /// Reads the input files and checks `--replay` names a directory.
    fn read(args: &BuildArgs) -> Result<Self, String> {
        let caps = BuilderConfig::default();
        let read = |flag: &str, path: &Path, cap: usize| {
            read_bounded(path, cap).map_err(|e| format!("{flag} {}: {e}", safe_path(path)))
        };
        let inputs = Self {
            query: read("--query", &args.query, caps.max_query_bytes)?,
            transcript: read("--transcript", &args.transcript, caps.max_transcript_bytes)?,
            golden: read("--golden", &args.golden, caps.max_text_bytes)?,
        };
        if let Some(dir) = &args.replay
            && !std::fs::metadata(dir).is_ok_and(|m| m.is_dir())
        {
            return Err(format!("--replay {}: not a directory", safe_path(dir)));
        }
        Ok(inputs)
    }
}

/// The message for a paid client that could not be built: the "how to run live" hint only when
/// the live gate or one of the variables it names is missing; any other setup error is printed
/// as itself, with its causes (D53 b).
pub(crate) fn live_setup_error(e: &LlmError) -> String {
    let gate = matches!(
        e,
        LlmError::Setup(SetupError::NotLive | SetupError::MissingKey)
            | LlmError::Budget(BudgetError::NoRunCap)
    );
    if gate {
        format!(
            "live runs need ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD (or pass --replay \
             DIR for a free replayed build): {}",
            safe_chain(e)
        )
    } else {
        format!("live client: {}", safe_chain(e))
    }
}

/// The host-build opt-in that M5/02 removed (D58 b, replaced by D60).
const REMOVED_HOST_BUILD_ENV: &str = "ARC_ALLOW_HOST_BUILD";

/// Checks the container environment of a live build for a config, its probe registered in the
/// job table (D60): `ContainerBuild::check` in `arc build`, a fake engine in tests.
pub(crate) type ContainerCheck<'a> =
    &'a dyn Fn(&FunctionBuildConfig, &ContainerJobs) -> Result<ContainerBuild, ContainerError>;

/// Installs the signal handlers and returns the receiver of the first signal's name
/// ([`watch_signals`] in `arc build`; a scripted channel in tests).
pub(crate) type Signals<'a> =
    &'a dyn Fn() -> io::Result<tokio::sync::oneshot::Receiver<&'static str>>;

/// Polls for the first signal: `Some(name)` once it arrived (consumed), else `None`.
pub(crate) type SignalPoll<'a> = &'a (dyn Fn() -> Option<&'static str> + Sync);

/// [`live_build_config`] while `signal` is polled on another thread (C4): on the first signal
/// the job table is stopped, which cancels and removes the probe container, and the run ends
/// with exit 130 naming any removal that was not confirmed.
pub(crate) fn preflight(
    store_dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    check: ContainerCheck<'_>,
    signal: SignalPoll<'_>,
) -> Result<FunctionBuildConfig, RunError> {
    let jobs = ContainerJobs::default();
    let done = std::sync::atomic::AtomicBool::new(false);
    let stopped = std::sync::Mutex::new(None);
    let result = std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(name) = signal() {
                    let note = unconfirmed_note(&jobs.stop_all());
                    *stopped
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((name, note));
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        let result = live_build_config(store_dir, lookup, check, &jobs);
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        result
    });
    let stopped = stopped
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((name, note)) = stopped {
        return Err(RunError {
            message: format!(
                "interrupted ({name}) during the container checks; nothing was sent{}",
                note.unwrap_or_default()
            ),
            code: INTERRUPTED,
        });
    }
    result.map_err(RunError::from)
}

/// A live build's config (D60; M5/02 A1, A3 to A9), before the client: the removed opt-in, set
/// to any value, is an error; then `check` checks the container environment for the container
/// defaults (no host toolchain is resolved), and every build of the run compiles in it. A
/// failure names the problem and the fix; nothing is sent or created.
pub(crate) fn live_build_config(
    store_dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    check: ContainerCheck<'_>,
    jobs: &ContainerJobs,
) -> Result<FunctionBuildConfig, String> {
    if lookup(REMOVED_HOST_BUILD_ENV).is_some() {
        return Err(format!(
            "{REMOVED_HOST_BUILD_ENV} was removed in M5/02: live builds now always compile in \
             the container build environment; unset it (setup: {})",
            arc_host::container::SETUP_COMMAND
        ));
    }
    let config = FunctionBuildConfig::for_container(store_dir);
    let container = check(&config, jobs).map_err(|e| {
        format!(
            "a live build compiles model-written Rust in the container build environment, which \
             is not ready (nothing was sent): {}",
            safe_chain(&e)
        )
    })?;
    Ok(config.with_container(container))
}

/// Removes the exited build containers that an `arc` which no longer runs left behind
/// (D60 d, M5/02b D2), before the first build; an engine error is a one-line warning and never
/// fails the build (the sweep's calls are bounded).
pub(crate) fn sweep_leftovers(container: &ContainerBuild) {
    match container.sweep_leftovers() {
        Ok(removed) if removed.is_empty() => {}
        Ok(removed) => note(&format!(
            "arc build: removed {} stopped build container(s) left by an earlier, killed arc",
            removed.len()
        )),
        Err(e) => note(&format!(
            "warning: arc build: could not sweep leftover build containers: {}",
            safe_chain(&e).replace('\n', " ")
        )),
    }
}

/// A note naming containers whose removal was not confirmed, if any.
fn unconfirmed_note(unconfirmed: &[String]) -> Option<String> {
    (!unconfirmed.is_empty()).then(|| {
        format!(
            "; removing container(s) {} was not confirmed: they may still be running",
            unconfirmed.join(", ")
        )
    })
}

/// After an interrupt (C4): kills and removes the containers of this run's builds and refuses
/// new ones, **then** drops `runtime` (which waits for its blocking tasks, so a build thread
/// blocked on a container must have been released first). A note naming any container whose
/// removal was not confirmed.
pub(crate) fn stop_then_drain(
    runtime: tokio::runtime::Runtime,
    container: Option<&ContainerBuild>,
) -> Option<String> {
    let mut jobs = container.map_or_else(Vec::new, ContainerBuild::stop_all);
    drop(runtime);
    jobs.extend(container.map_or_else(Vec::new, ContainerBuild::take_unconfirmed));
    unconfirmed_note(&jobs)
}

/// Without an interrupt: drops `runtime` (waiting for its blocking tasks, so a build abandoned
/// at the deadline has finished removing its container), then a note naming any container
/// whose removal was not confirmed, whoever received that error (M5/02b B2, Codex M2).
pub(crate) fn drain_then_report(
    runtime: tokio::runtime::Runtime,
    container: Option<&ContainerBuild>,
) -> Option<String> {
    drop(runtime);
    unconfirmed_note(&container.map_or_else(Vec::new, ContainerBuild::take_unconfirmed))
}

/// The one client of the build (D53 b): replay with `--replay`, else the paid client, which
/// only the live gating can construct.
pub(crate) fn client(
    replay: Option<&Path>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Arc<LlmClient>, String> {
    let client = match replay {
        Some(dir) => {
            let roles = RoleConfigs::resolve(lookup)
                .map_err(|e| format!("model roles: {}", safe_chain(&e)))?;
            LlmClient::replay(roles, dir)
        }
        None => LlmClient::live_from_env(lookup).map_err(|e| live_setup_error(&e))?,
    };
    Ok(Arc::new(client))
}

/// A config whose toolchain cannot be used is refused before the build: otherwise B would be
/// paid for Phases 1–4 and a first candidate that can never compile (D53 b).
pub(crate) fn check_toolchain(function_build: &FunctionBuildConfig) -> Result<(), String> {
    function_build.toolchain().map(|_| ()).map_err(|e| {
        format!(
            "the guest toolchain cannot be used, so no function could be built (nothing was \
             sent): {}",
            safe_chain(e)
        )
    })
}

/// Why `arc build` failed, and its exit code: 1 for a setup or build failure, 3 for a saved cache
/// whose stop-rule verdict is `stop` (D66), 130 after an interrupt.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RunError {
    pub(crate) message: String,
    pub(crate) code: u8,
}

impl RunError {
    /// The same, with `note` appended to the message (same exit code).
    fn noting(mut self, note: Option<String>) -> Self {
        self.message.extend(note);
        self
    }
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The exit code of a saved cache whose stop-rule verdict is `stop` (D66 A8).
pub(crate) const STOPPED: u8 = 3;

/// Printed after the summary when the stop rule says `stop` (D66 A8, `docs/PLAN.md` roadmap
/// item 3).
pub(crate) const STOP_ADVICE: &str = "arc build: the stop rule says stop: run no further live \
    builds until B's Phase 5 prompt (or the agentic-B proposal) has been revisited";

/// D66 A8's exit status of a saved cache (130 after a signal and 1 for a failed build, whatever
/// its verdict, are the caller's): 1 when its run could not be ended or its outcome written
/// (`after_ok` false), 3 when its verdict is `stop`, else 0.
pub(crate) fn exit_code(after_ok: bool, stop: bool) -> u8 {
    match (after_ok, stop) {
        (false, _) => 1,
        (true, true) => STOPPED,
        (true, false) => 0,
    }
}

/// The summary for stderr (D66 A8) after a build that reached a model call (an attempt
/// started), with [`STOP_ADVICE`] when the verdict is `stop`; `None` for a build refused before.
pub(crate) fn summary_text(summary: &BuildSummary) -> Option<String> {
    if summary.attempts.is_empty() {
        return None;
    }
    let mut text = summary.to_string();
    if summary.verdict.is_stop() {
        text.push('\n');
        text.push_str(STOP_ADVICE);
    }
    Some(text)
}

impl From<String> for RunError {
    fn from(message: String) -> Self {
        Self { message, code: 1 }
    }
}

impl From<&str> for RunError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// The exit code after SIGINT or SIGTERM, cleaned up or not.
pub(crate) const INTERRUPTED: u8 = 130;

/// Printed as soon as the first signal arrives.
pub(crate) const STOPPING: &str =
    "arc build: stopping: cleaning up the build; press Ctrl-C again to exit now";

/// `arc build` in the order of D53 (amended by D58 c, D60 and D63 g): inputs, store path,
/// signal handlers, the embedder, then for a live build the container environment and the
/// leftover sweep (D60 d), client, toolchain (replay only: a live build needs none, A9), store
/// key, store vs key directory, build.
pub(crate) fn run(
    args: &BuildArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(), RunError> {
    let check = |config: &FunctionBuildConfig, jobs: &ContainerJobs| {
        ContainerBuild::check(lookup, config, jobs)
    };
    run_with_key(
        args,
        lookup,
        user_serve_log_dir().as_deref(),
        &user_key,
        &check,
        &watch_signals,
        &embedder::setup,
    )
}

/// The store directory (`--store`, else D53 d's default), checked by D53 d's rule and then
/// G5's (M5/08g): never a store at, in or around the serve log `serve_log`. A build writes no
/// log, so a log path that cannot be resolved is only noted.
fn checked_store_dir(
    args: &BuildArgs,
    inputs: &Inputs,
    serve_log: Option<&Path>,
) -> Result<PathBuf, String> {
    let store_dir = match &args.store {
        Some(dir) => dir.clone(),
        None => default_store_dir(
            &state_base()
                .ok_or("no state or data directory for the default store; pass --store DIR")?,
            &inputs.query,
        ),
    };
    check_store_path(&store_dir)?;
    if let Some(log_note) = check_store_vs_serve_log(&store_dir, serve_log)? {
        note(&format!("note: {log_note}"));
    }
    Ok(store_dir)
}

/// The per-user store key (`StoreKey::user`).
fn user_key() -> Result<StoreKey, String> {
    StoreKey::user().map_err(|e| format!("store key: {}", safe(&e)))
}

/// [`run`] with the serve log's directory (G5; `None`: no log to protect), the key step, the
/// container check, the signal source and the embedder setup injected (tests use a key in a
/// temp directory, never the user's, a fake engine, a scripted first signal and an embedder
/// that loads without weights).
pub(crate) fn run_with_key(
    args: &BuildArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
    serve_log: Option<&Path>,
    key: &dyn Fn() -> Result<StoreKey, String>,
    containers: ContainerCheck<'_>,
    signals: Signals<'_>,
    embedder: embedder::Setup<'_>,
) -> Result<(), RunError> {
    let inputs = Inputs::read(args)?;
    let store_dir = checked_store_dir(args, &inputs, serve_log)?;
    // Installed before the container checks, so a Ctrl-C during the probe removes it (C4).
    let first_signal =
        std::sync::Mutex::new(signals().map_err(|e| format!("signal handlers: {}", safe(&e)))?);
    let poll = || {
        let mut rx = first_signal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rx.try_recv().ok()
    };
    // D63 g: the embedder before the container probe, the client, the toolchain and the key,
    // so missing or tampered weights stop the run with nothing sent or created. The model load
    // is not interruptible; a signal during it is honoured as soon as it returns.
    let selected = embedder(args, &store_dir, lookup);
    // A signal during the load wins over the load's own failure (Codex r1 M1).
    if let Some(name) = poll() {
        return Err(RunError {
            message: format!(
                "interrupted ({name}) while the embedder was set up; nothing was sent"
            ),
            code: INTERRUPTED,
        });
    }
    let selected = selected.map_err(|e| format!("{e}; nothing was sent"))?;
    note(&selected.line);
    let live = match args.replay {
        Some(_) => None,
        None => Some(preflight(&store_dir, lookup, containers, &poll)?),
    };
    if let Some(container) = live.as_ref().and_then(FunctionBuildConfig::container) {
        sweep_leftovers(container);
    }
    let client = client(args.replay.as_deref(), lookup)?;
    let function_build = if let Some(config) = live {
        config
    } else {
        let config = FunctionBuildConfig::new(&store_dir);
        check_toolchain(&config)?;
        config
    };
    let container = function_build.container().cloned();
    let key = key()?;
    check_store_holds_no_key(&store_dir, &key)?;
    let had_manifest = store_dir.join(MANIFEST_FILE).exists();
    let first_signal = first_signal
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // D66: `--trace` / `ARC_TRACE` for this invocation only, on every thread of its runtime.
    let dispatch = crate::trace::dispatch(args.trace);
    // A multi-thread runtime: the driver refuses a current-thread one with primitives (D46 d).
    let runtime = crate::trace::runtime(dispatch.clone())
        .map_err(|e| format!("tokio runtime: {}", safe(&e)))?;
    let summary = SummaryHandle::default();
    let parts = Built {
        client,
        embedder: selected.embedder,
        identity: selected.identity,
        key,
        function_build,
        summary: summary.clone(),
    };
    let outcome = crate::trace::scoped(dispatch.as_ref(), || {
        runtime.block_on(async {
            let stop = async move {
                match first_signal.await {
                    Ok(signal) => signal,
                    // The signal thread is gone: nothing can stop the build any more.
                    Err(_) => std::future::pending().await,
                }
            };
            let mut stdout = io::stdout().lock();
            let build = execute(args, &inputs, &store_dir, parts, &mut stdout);
            until_stopped(Box::pin(build), stop).await
        })
    });
    // After an interrupt, a container build's container is killed and removed first (C4), so
    // its blocked build thread returns. Dropping the runtime waits for its blocking tasks: a
    // host guest build still running ends under its own timeout and watchdog, not orphaned (a
    // second signal exits at once instead, `watch_signals`).
    let unconfirmed = if outcome.is_err() {
        stop_then_drain(runtime, container.as_ref())
    } else {
        drain_then_report(runtime, container.as_ref())
    };
    match outcome {
        Ok(Ok(())) => {
            if let Some(unconfirmed) = unconfirmed {
                note(&format!("warning: arc build{unconfirmed}"));
            }
            Ok(())
        }
        Ok(Err(e)) => Err(e.noting(unconfirmed)),
        Err(signal) => {
            // The build's future was dropped: its summary so far, from the handle (D66 A8).
            if let Some(text) = summary_text(&summary.snapshot()) {
                note(&text);
            }
            let mut e = interrupted(signal, &store_dir, had_manifest);
            e.message.extend(unconfirmed);
            Err(e)
        }
    }
}

/// The error after an interrupt, once the runtime has drained: the save may have finished
/// even though the build future was dropped (D46 e), so the store is looked at.
pub(crate) fn interrupted(signal: &str, store_dir: &Path, had_manifest: bool) -> RunError {
    let message = if !had_manifest && store_dir.join(MANIFEST_FILE).exists() {
        format!(
            "interrupted ({signal}) after the cache was saved in {}",
            safe_path(store_dir)
        )
    } else {
        format!("interrupted ({signal}); the build was stopped and its new components removed")
    };
    RunError {
        message,
        code: INTERRUPTED,
    }
}

/// Installs the SIGINT and SIGTERM handlers on a thread of their own (with its own
/// current-thread runtime, so it keeps listening while the build's runtime drains or is blocked)
/// and returns a receiver that gets the first signal's name. The first signal prints
/// [`STOPPING`] at once; a second one exits the process with [`INTERRUPTED`] immediately,
/// skipping the remaining cleanup (like `kill`: the store's lock file and swept components may
/// be left behind).
pub(crate) fn watch_signals() -> io::Result<tokio::sync::oneshot::Receiver<&'static str>> {
    watch_signals_with(BUILD_SIGNALS)
}

/// What the signal thread prints: the line on the first signal, and the line on a second one
/// (given its name) before exiting.
#[derive(Clone, Copy)]
pub(crate) struct SignalText {
    pub(crate) stopping: &'static str,
    pub(crate) again: fn(&str) -> String,
}

/// `arc build`'s signal lines.
pub(crate) const BUILD_SIGNALS: SignalText = SignalText {
    stopping: STOPPING,
    again: build_again,
};

fn build_again(second: &str) -> String {
    format!(
        "arc build: {second} again: exiting now without cleanup; the store's lock file and new \
         components may be left behind (a later build into that store is refused until its \
         .wasm files are removed), and a running guest build may keep going in the background, \
         bounded by its CPU limit"
    )
}

/// [`watch_signals`] printing `text` (M5/08g: `arc serve` has its own lines).
pub(crate) fn watch_signals_with(
    text: SignalText,
) -> io::Result<tokio::sync::oneshot::Receiver<&'static str>> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<io::Result<()>>();
    let (first_tx, first_rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("arc-signals".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            runtime.block_on(async move {
                use tokio::signal::unix::{SignalKind, signal};
                let (mut interrupt, mut terminate) = match (
                    signal(SignalKind::interrupt()),
                    signal(SignalKind::terminate()),
                ) {
                    (Ok(i), Ok(t)) => (i, t),
                    (Err(e), _) | (_, Err(e)) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                let (names_tx, names_rx) = tokio::sync::mpsc::channel(4);
                let forward = async move {
                    loop {
                        let name = tokio::select! {
                            Some(()) = interrupt.recv() => "SIGINT",
                            Some(()) = terminate.recv() => "SIGTERM",
                            else => std::future::pending().await,
                        };
                        if names_tx.send(name).await.is_err() {
                            break;
                        }
                    }
                };
                let exit = |code| std::process::exit(code);
                let relay = relay_signals_with(text, names_rx, first_tx, note, exit);
                tokio::join!(forward, relay);
            });
        })?;
    ready_rx
        .recv()
        .map_err(|_| io::Error::other("the signal thread ended"))??;
    Ok(first_rx)
}

/// What [`watch_signals`] does with the signal names in `names`: the first prints [`STOPPING`]
/// at once (`say`) and is handed to `first`; a second prints that `arc` exits without cleanup
/// and calls `exit` with [`INTERRUPTED`] (in `arc build`, `std::process::exit`).
#[cfg(test)]
pub(crate) async fn relay_signals(
    names: tokio::sync::mpsc::Receiver<&'static str>,
    first: tokio::sync::oneshot::Sender<&'static str>,
    say: impl Fn(&str),
    exit: impl FnOnce(i32),
) {
    relay_signals_with(BUILD_SIGNALS, names, first, say, exit).await;
}

/// [`relay_signals`] printing `text`.
pub(crate) async fn relay_signals_with(
    text: SignalText,
    mut names: tokio::sync::mpsc::Receiver<&'static str>,
    first: tokio::sync::oneshot::Sender<&'static str>,
    say: impl Fn(&str),
    exit: impl FnOnce(i32),
) {
    let Some(name) = names.recv().await else {
        return;
    };
    say(text.stopping);
    let _ = first.send(name);
    let Some(second) = names.recv().await else {
        return;
    };
    say(&(text.again)(second));
    exit(i32::from(INTERRUPTED));
}

/// `build`, unless `stop` completes first (checked first): then the build future is dropped
/// (the driver releases the store lock and removes the components it created, D46 e) and the
/// signal's name is returned.
pub(crate) async fn until_stopped<T>(
    build: impl Future<Output = T>,
    stop: impl Future<Output = &'static str>,
) -> Result<T, &'static str> {
    tokio::select! {
        biased;
        signal = stop => Err(signal),
        result = build => Ok(result),
    }
}

/// What a build runs with, once every check passed: the one client, the one embedder, the
/// store key and the function-build config.
pub(crate) struct Built {
    pub(crate) client: Arc<LlmClient>,
    pub(crate) embedder: Arc<dyn Embedder>,
    /// The embedder's identity (D67 b).
    pub(crate) identity: EmbedderIdentity,
    pub(crate) key: StoreKey,
    pub(crate) function_build: FunctionBuildConfig,
    /// Where the build records its summary, so a signal can still print it (D66 A8).
    pub(crate) summary: SummaryHandle,
}

/// Builds and prints: the outcome on `out`, or the failure as the error (D53 f), with the
/// build's summary on stderr first (D66 A8) and the exit code of [`exit_code`]. The client is
/// ended after the build, so a recording that could not be written is an error.
pub(crate) async fn execute(
    args: &BuildArgs,
    inputs: &Inputs,
    store_dir: &Path,
    built: Built,
    out: &mut dyn Write,
) -> Result<(), RunError> {
    let Built {
        client,
        embedder,
        identity,
        key,
        function_build,
        summary,
    } = built;
    let mut env = build_env(
        Arc::clone(&client),
        embedder,
        identity,
        function_build,
        args.primitives,
    );
    env.summary = Some(summary);
    // M5/10b2 B9: J members per check (D38), 1 unless `--judge-committee 2`.
    env.builder.judge_committee_size = args.judge_committee;
    // G3 (M5/08g): S's model as `--source-model` declared it (checked at parse time), else
    // `unknown` in the provenance (D67 b).
    env.source_model.clone_from(&args.source_model);
    note(&format!("building into {}", safe_path(store_dir)));
    let texts = RootTexts {
        query: &inputs.query,
        transcript: &inputs.transcript,
        golden: &inputs.golden,
    };
    let result = build_cache(texts, store_dir, key, &env).await;
    drop(env);
    // M5/10b2 B5: a saved cache's test lines, scanned with the build's client before it ends.
    let test_lines = match &result {
        Ok(outcome) if args.print_tests => {
            let secret = |t: &str| arc_llm::has_secret_marker(t) || client.may_contain_secret(t);
            let mut lines = Vec::new();
            write_tests(outcome.tests(), &secret, &mut lines)
                .map(|()| lines)
                .ok()
        }
        _ => None,
    };
    let finished = finish(client).await;
    let summary = match &result {
        Ok(outcome) => &outcome.summary,
        Err(failure) => &failure.summary,
    };
    if let Some(text) = summary_text(summary) {
        note(&text);
    }
    match result {
        Ok(outcome) => {
            let printed = write_outcome(&outcome, out).and_then(|()| match &test_lines {
                Some(lines) => out.write_all(lines).and_then(|()| out.flush()),
                None => Ok(()),
            });
            let written = match printed {
                // The reader went away (`arc build … | head`): nothing left to tell it.
                Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
                    Err(format!("writing the outcome failed: {}", safe(&e)))
                }
                _ => Ok(()),
            };
            let after = finished.and(written);
            let stop = outcome.summary.verdict.is_stop();
            let code = exit_code(after.is_ok(), stop);
            let message = match after {
                Err(e) => unfinished(Ok(&outcome.store_dir), &e),
                Ok(()) if code == 0 => return Ok(()),
                Ok(()) => format!(
                    "the cache was saved in {}, but the stop rule says stop (D66)",
                    safe_path(&outcome.store_dir)
                ),
            };
            Err(RunError { message, code })
        }
        Err(failure) => {
            let text = failure_text(&failure);
            Err(RunError::from(match finished {
                Ok(()) => text,
                Err(e) => unfinished(Err(&text), &e),
            }))
        }
    }
}

/// Ends the run of the build's one client: every other handle was dropped with the build
/// environment. A free client ends with nothing to report.
pub(crate) async fn finish(client: Arc<LlmClient>) -> Result<(), String> {
    let client = Arc::try_unwrap(client).map_err(|_| {
        "internal error: the model client is still in use after the build, so the run could \
         not be ended (a recording may be incomplete)"
            .to_owned()
    })?;
    client
        .finish()
        .await
        .map(|_| ())
        .map_err(|e| finish_error(&e))
}

/// Why ending the run failed.
pub(crate) fn finish_error(e: &LlmError) -> String {
    match e {
        LlmError::Record { .. } => format!("the recording is incomplete: {}", safe_chain(e)),
        _ => format!("ending the run failed: {}", safe_chain(e)),
    }
}

/// The error when something failed after the build: `build` is the saved store, or the
/// build's own failure text.
pub(crate) fn unfinished(build: Result<&Path, &str>, error: &str) -> String {
    match build {
        Ok(store) => format!("the cache was saved in {}, but {error}", safe_path(store)),
        Err(failure) => format!("{failure}\nalso: {error}"),
    }
}

/// A run's result and how ending its client went (M5/10b2, rust r1 m1/m2): the run's error
/// stands, followed by the ending's after `also:` when both failed (as [`unfinished`] reports a
/// failed build); `after_ok` words an ending error after a run that succeeded.
pub(crate) fn settle<T>(
    result: Result<T, String>,
    finished: Result<(), String>,
    after_ok: impl FnOnce(&str) -> String,
) -> Result<T, String> {
    match (result, finished) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(e)) => Err(after_ok(&e)),
        (Err(run), Ok(())) => Err(run),
        (Err(run), Err(e)) => Err(unfinished(Err(&run), &e)),
    }
}

fn write_outcome(o: &BuildOutcome, out: &mut dyn Write) -> io::Result<()> {
    write_outcome_lines(
        &o.store_dir,
        &o.entry_keys,
        &o.functions,
        o.attempts,
        o.spent,
        o.secret_tuples_dropped,
        out,
    )
}

/// The success lines (D53 f), every untrusted string escaped; a last line counts the Stage 2
/// tuples dropped because they may hold a secret (D68 b), only when there were any.
pub(crate) fn write_outcome_lines(
    store_dir: &Path,
    entry_keys: &[String],
    functions: &[String],
    attempts: u8,
    spent: MicroUsd,
    dropped: usize,
    out: &mut dyn Write,
) -> io::Result<()> {
    writeln!(out, "cache built (paper §2.2.1)")?;
    writeln!(out, "store: {}", safe_path(store_dir))?;
    for key in entry_keys {
        writeln!(out, "entry key: {}", display_safe(key))?;
    }
    for description in functions {
        writeln!(out, "function: {}", display_safe(description))?;
    }
    writeln!(out, "attempts: {attempts}")?;
    writeln!(out, "spent: {spent} (bundled prices)")?;
    if dropped > 0 {
        writeln!(
            out,
            "stage 2 tuples dropped (they may hold a secret): {dropped}"
        )?;
    }
    out.flush()
}

/// Most test cases `--print-tests` prints per function (B5); a line then counts the rest.
pub(crate) const MAX_TEST_CASES: usize = 32;

/// Most escaped bytes of one printed test value (B5).
pub(crate) const MAX_TEST_BYTES: usize = 1024;

/// `--print-tests` (M5/10b2 B5): per function in `tests`' order `function K: ID`, then per case
/// `  test I input: JSON` and `  test I output: JSON`, each value compact JSON escaped with D46
/// g's rule and cut at [`MAX_TEST_BYTES`] ([`crate::serve::escaped_cut`]), at most
/// [`MAX_TEST_CASES`] cases then a count line. A case for which `secret` holds, on the whole
/// serialised case before any cut or escape (D68 b's scan: these cases never reach the
/// manifest's save-time scan), is printed as `  test I: withheld (secret marker)`.
pub(crate) fn write_tests(
    tests: &[FunctionTests],
    secret: &dyn Fn(&str) -> bool,
    out: &mut dyn Write,
) -> io::Result<()> {
    let cut = |text: &str| crate::serve::escaped_cut(text, MAX_TEST_BYTES);
    for (k, f) in tests.iter().enumerate() {
        writeln!(out, "function {}: {}", k + 1, cut(&f.function))?;
        for (i, case) in f.cases.iter().take(MAX_TEST_CASES).enumerate() {
            let i = i + 1;
            let whole = serde_json::json!([&case.input, &case.output]).to_string();
            if secret(&whole) {
                writeln!(out, "  test {i}: withheld (secret marker)")?;
                continue;
            }
            writeln!(out, "  test {i} input: {}", cut(&case.input.to_string()))?;
            writeln!(out, "  test {i} output: {}", cut(&case.output.to_string()))?;
        }
        if let Some(rest) = f.cases.len().checked_sub(MAX_TEST_CASES).filter(|n| *n > 0) {
            writeln!(out, "  more tests not shown: {rest}")?;
        }
    }
    out.flush()
}

/// The failure (06a's escaping `Display`, never `Debug`, D46 g) and, for a refused store, how to
/// proceed (D53 d).
pub(crate) fn failure_text(failure: &BuildFailure) -> String {
    let hint = match &failure.error {
        BuildError::ManifestExists { dir } => format!(
            "\nto proceed, pass another --store DIR, or remove {} to rebuild it",
            safe_path(dir)
        ),
        BuildError::LeftoverComponents { dir, .. } => format!(
            "\nto proceed, pass another --store DIR, or remove {} (or its .wasm files)",
            safe_path(dir)
        ),
        BuildError::Locked { .. } => "\nanother build is using this store: wait for it to \
            finish, or pass another --store DIR"
            .to_owned(),
        BuildError::StoreDir(_) => "\npass another --store DIR (a directory you own that is not \
            group or world writable), or remove this one"
            .to_owned(),
        _ => String::new(),
    };
    format!("{failure}{hint}")
}

#[cfg(test)]
mod tests;

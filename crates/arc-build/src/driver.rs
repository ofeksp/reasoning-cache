//! [`build_cache`]: the whole construction pipeline of §2.2.1 in one call (D46).
//!
//! Phases 1–4, Phase 5 for every planned function bottom-up (callees first, root last), root
//! validation (Stage 1 against the golden label, Stage 2 extraction round trips by T), both entry
//! keys `q(•1…•n)` and `q(o)` registered (§2.2.1 registration, matched by §2.2.2 IS1/IS2), and
//! the signed [`CacheStore`] manifest saved in the store directory. The paper gives no driver,
//! retry policy, store location, concurrency rule or primitive metering: those are D46.
//!
//! The driver builds the [`Executor`], [`HostEnv`], primitives, [`Builder`], [`Judge`] and the
//! one [`BuildBudget`] itself, so no caller can hand in primitives or a budget that skip the
//! cap: every B, J and T call and every model call of a dispatched function is metered.
//!
//! Only a [`BuildEnv`] is accepted:
//!
//! ```no_run
//! async fn build(env: arc_build::BuildEnv, key: arc_build::StoreKey, texts: arc_build::RootTexts<'_>) {
//!     let _ = arc_build::build_cache(texts, std::path::Path::new("store"), key, &env).await;
//! }
//! ```
//!
//! not a [`HostEnv`], an [`Executor`] or [`Primitives`] (the same call, another type):
//!
//! ```compile_fail,E0308
//! async fn bypass(env: arc_build::HostEnv, key: arc_build::StoreKey, texts: arc_build::RootTexts<'_>) {
//!     let _ = arc_build::build_cache(texts, std::path::Path::new("store"), key, &env).await;
//! }
//! ```
//!
//! ```compile_fail,E0308
//! async fn bypass(env: arc_host::Executor, key: arc_build::StoreKey, texts: arc_build::RootTexts<'_>) {
//!     let _ = arc_build::build_cache(texts, std::path::Path::new("store"), key, &env).await;
//! }
//! ```
//!
//! ```compile_fail,E0308
//! async fn bypass(env: std::sync::Arc<dyn arc_host::Primitives>, key: arc_build::StoreKey, texts: arc_build::RootTexts<'_>) {
//!     let _ = arc_build::build_cache(texts, std::path::Path::new("store"), key, &env).await;
//! }
//! ```

use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_core::{ContextConfig, Value};
use arc_embed::Embedder;
use arc_host::{
    CallMeter, Executor, FunctionBuildConfig, HostConfig, LlmPrimitives, LlmPrimitivesConfig,
    NoPrimitives, Primitives, SourceGate, build_component, function_build::is_component_file_name,
};
use arc_llm::{LlmClient, MicroUsd};
use rustix::fs::{AtFlags, FlockOperation, Mode, OFlags};
use rustix::io::Errno;
use tracing::Instrument as _;

use crate::artifacts::{Analysis, Plan};
use crate::cost::{
    BuildBudget, Cap, CapExceeded, CostCapError, PipelineUsage, PrimitiveMeter, SpendSnapshot, ms,
};
use crate::display::display_safe;
use crate::error::{Phase, PhaseError};
use crate::implement::{BuildFn, HostEnv, ImplementError, host_compile_refusal};
use crate::judge::Judge;
use crate::library::FunctionLibrary;
use crate::phases::Builder;
use crate::root::{
    EntryPointError, EntryPoints, RootError, RootFailReason, RootFailure, RootStage, RootTexts,
    RootValidation,
};
use crate::store::{
    self, CacheStore, Dir, EmbedderIdentity, FileProblem, MANIFEST_FILE, Provenance, StoreError,
    StoreKey, io_at,
};
use crate::summary::{BuildSummary, FunctionOutcome, Recorder, RootResult, SummaryHandle};
use crate::{BuilderConfig, ConfigError};

/// The lock file in the store directory (D46 d): empty, never listed in or read by a manifest.
pub const LOCK_FILE: &str = ".arc-build.lock";

/// Configuration and clients of one build (D46 a): no executor, host environment, primitives,
/// builder, judge or budget, which [`build_cache`] makes itself. Start from [`BuildEnv::new`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct BuildEnv {
    /// B's, J's and T's settings, including the cost cap and `build_attempts`.
    pub builder: BuilderConfig,
    /// The executor's limits (D29); its `do_min_score` is the library's threshold.
    pub host: HostConfig,
    /// Every candidate source is checked with it (D30).
    pub gate: SourceGate,
    /// How candidates are built (D35, D40); components land in the store directory. With a
    /// paid [`Self::models`] it must carry a checked container build
    /// (`FunctionBuildConfig::with_container`, D60, D74 a), or the build is refused.
    pub function_build: FunctionBuildConfig,
    /// Each dispatch's fresh `Context`.
    pub context: ContextConfig,
    /// Embeds descriptions and entry keys (D10, D13).
    pub embedder: Arc<dyn Embedder>,
    /// `embedder`'s identity, recorded in the manifest's provenance (D67 b); its dimension
    /// must be the embedder's.
    pub embedder_identity: EmbedderIdentity,
    /// S's model id as the caller declares it, recorded in the provenance; `None` records
    /// [`store::UNKNOWN_SOURCE`], never S's default (D67 b).
    pub source_model: Option<String>,
    /// The entry points' IS1 threshold (§2.2.2, D8).
    pub entry_min_score: f32,
    /// B's and T's client (`Role::Builder`, `Role::Target`).
    pub models: Arc<LlmClient>,
    /// J's client (`Role::Judge`); may be the same client as `models`.
    pub judge: Arc<LlmClient>,
    /// The client and settings of dispatched functions' `lm`/`extract`/`smart-convert`, metered
    /// against the build cap (D46 f). `None`: every primitive is `unsupported`.
    pub primitives: Option<(Arc<LlmClient>, LlmPrimitivesConfig)>,
    /// Where the build records its summary (D66): a caller that may drop the build's future
    /// (a signal) keeps a clone and reads it afterwards. `None`: a summary of its own, read
    /// only from the outcome or failure.
    pub summary: Option<SummaryHandle>,
    build_fn: BuildFn,
    /// Tests only: the blocking save waits on this barrier twice after `CacheStore::save`
    /// returns, so a test can drop the build future during the save.
    #[cfg(test)]
    after_save: Option<Arc<std::sync::Barrier>>,
    /// Tests only: handed to the host environment's publications (`HostEnv::hooks`).
    #[cfg(test)]
    hooks: crate::implement::PublishHooks,
    /// Tests only: receives the build's host environment (its metered executor), so a test
    /// can make a primitive call through it after `build_cache` returned.
    #[cfg(test)]
    host_out: Option<HostOut>,
    /// Tests only: skips D68's pre-save secret scan, so a test can show the save's own scan
    /// still refuses a manifest that holds a secret.
    #[cfg(test)]
    skip_secret_scan: bool,
    /// Tests only (D74 a, A4): set where a test injects its own build function
    /// ([`Self::with_build_fn`]), so a paid fake B may still build candidates on the host.
    /// Nothing outside `#[cfg(test)]` sets or reads it.
    #[cfg(test)]
    pub(crate) paid_host_compile: bool,
}

impl BuildEnv {
    /// Defaults for everything but the clients, the embedder (and its identity) and the build
    /// config; IS1 threshold 0.5 (as `ContextConfig::load_min_score`, D8), no primitives
    /// client, no declared S model.
    pub fn new(
        models: Arc<LlmClient>,
        judge: Arc<LlmClient>,
        embedder: Arc<dyn Embedder>,
        embedder_identity: EmbedderIdentity,
        function_build: FunctionBuildConfig,
    ) -> Self {
        Self {
            builder: BuilderConfig::default(),
            host: HostConfig::default(),
            gate: SourceGate::default(),
            function_build,
            context: ContextConfig::default(),
            embedder,
            embedder_identity,
            source_model: None,
            entry_min_score: 0.5,
            models,
            judge,
            primitives: None,
            summary: None,
            build_fn: build_component,
            #[cfg(test)]
            after_save: None,
            #[cfg(test)]
            hooks: crate::implement::PublishHooks::default(),
            #[cfg(test)]
            host_out: None,
            #[cfg(test)]
            skip_secret_scan: false,
            #[cfg(test)]
            paid_host_compile: false,
        }
    }

    /// The same, building candidates with `build_fn` (tests); a paid B may then build on the
    /// host ([`Self::paid_host_compile`]).
    #[cfg(test)]
    pub(crate) fn with_build_fn(mut self, build_fn: BuildFn) -> Self {
        self.build_fn = build_fn;
        self.paid_host_compile = true;
        self
    }
}

/// Tests only: where `build_cache` hands its host environment and executor.
#[cfg(test)]
type HostOut = Arc<std::sync::Mutex<Option<(HostEnv, Arc<Executor>)>>>;

/// A saved, loadable cache (D46 h).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct BuildOutcome {
    /// Where it was saved.
    pub store_dir: PathBuf,
    /// Both entry keys: the template and the raw query.
    pub entry_keys: Vec<String>,
    /// The registered function descriptions.
    pub functions: Vec<String>,
    /// Attempts made (D46 c).
    pub attempts: u8,
    /// The build budget's final `spent()` (D43 g).
    pub spent: MicroUsd,
    /// What the build used of its pipeline caps (D52 e).
    pub usage: PipelineUsage,
    /// What the build did: tries per function, wall times and the stop rule's verdict (D66).
    /// A `stop` verdict never changes what was saved.
    pub summary: BuildSummary,
    /// Stage 2 tested tuples left out of the saved entry because they may hold a secret
    /// (D68 b): a count, never the values.
    pub secret_tuples_dropped: usize,
    /// Each accepted function's Phase 5 test cases (M5/10b2 B5), read through
    /// [`BuildOutcome::tests`].
    tests: Vec<FunctionTests>,
}

impl BuildOutcome {
    /// Each accepted function's Phase 5 test cases (§2.2.1 Phase 5; M5/10b2 B5), in the saved
    /// registry's order (the order of [`BuildOutcome::functions`]). Read-only: the cases are not
    /// in the manifest (v3 stores no per-function tests), so they are model-written text no
    /// save-time scan has seen; a caller that prints them scans them first (D68 b).
    pub fn tests(&self) -> &[FunctionTests] {
        &self.tests
    }
}

/// One accepted function's Phase 5 test cases (§2.2.1 Phase 5; M5/10b2 B5): what J judged for
/// the accepted candidate. Today one case per function (Phase 5 runs each candidate once).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FunctionTests {
    /// The planned function's id (Phase 4's, validated, D37).
    pub function: String,
    /// Its description (its registry key).
    pub description: String,
    /// Its cases, in the order they ran.
    pub cases: Vec<TestCase>,
}

impl FunctionTests {
    /// The cases of `function` (`description`).
    pub fn new(function: String, description: String, cases: Vec<TestCase>) -> Self {
        Self {
            function,
            description,
            cases,
        }
    }
}

/// One Phase 5 test case: the input the function ran with (the root's Phase 3 values, a
/// helper's `test_inputs`), by input description, and the outputs J accepted, by output
/// description.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TestCase {
    /// The inputs, by description.
    pub input: Value,
    /// The outputs it stored, by description.
    pub output: Value,
}

impl TestCase {
    /// A case of `input` and `output`.
    pub fn new(input: Value, output: Value) -> Self {
        Self { input, output }
    }
}

impl fmt::Display for BuildOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let list = |items: &[String]| {
            let safe: Vec<String> = items.iter().map(|s| display_safe(s)).collect();
            safe.join("; ")
        };
        write!(
            f,
            "cache saved in {} after {} attempt(s), spent {} ({}); entry keys: {}; functions: {}",
            display_safe(&self.store_dir.display().to_string()),
            self.attempts,
            self.spent,
            self.usage,
            list(&self.entry_keys),
            list(&self.functions)
        )?;
        if self.secret_tuples_dropped > 0 {
            let n = self.secret_tuples_dropped;
            write!(
                f,
                "; {n} Stage 2 tested tuple(s) dropped: they may hold a secret"
            )?;
        }
        Ok(())
    }
}

/// Why [`build_cache`] saved no cache (D46 h). Untrusted text in `Display` is escaped and cut
/// ([`display_safe`]). A variant that prints a wrapped error has no `source()`: the raw inner
/// error would reach a caller walking the chain unescaped; it stays a field.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BuildError {
    /// The builder config is invalid; nothing was sent.
    #[error("build: {0}")]
    Config(#[source] ConfigError),
    /// A text, the host config, the IS1 threshold or the primitives settings are invalid, or a
    /// paid B has no checked container build (D74 a); nothing was sent.
    #[error("build: invalid input: {}", safe_list(problems))]
    InvalidInput {
        /// What is wrong.
        problems: Vec<String>,
    },
    /// The store directory or its lock file is unsafe or unusable; nothing was sent.
    #[error("build: store directory: {}", safe(.0))]
    StoreDir(Box<StoreError>),
    /// Another build holds the store directory's lock; nothing was sent.
    #[error("build: another build holds the lock of {}", safe(&dir.display()))]
    Locked {
        /// The store directory.
        dir: PathBuf,
    },
    /// The store directory already holds a manifest (one cache per directory); nothing was
    /// sent.
    #[error("build: {} already holds a cache manifest", safe(&dir.display()))]
    ManifestExists {
        /// The store directory.
        dir: PathBuf,
    },
    /// The store directory holds component files but no manifest (left by an earlier build
    /// that saved nothing, or copied in): this build never trusts or reuses them (M5/02b A3);
    /// nothing was sent.
    #[error(
        "build: {} holds {count} component file(s) (`<sha256>.wasm`) but no manifest; they were \
         not built by this build and are never reused",
        safe(&dir.display())
    )]
    LeftoverComponents {
        /// The store directory.
        dir: PathBuf,
        /// How many component files it holds.
        count: usize,
    },
    /// One of B's Phases 1–4 failed.
    #[error("build: {}", safe(.0))]
    Phase(Box<PhaseError>),
    /// Phase 5 found no function (the error names it).
    #[error("build: {}", safe(.0))]
    Implement(Box<ImplementError>),
    /// The build cost cap refused a B, J, T or primitive call; nothing more was sent (D43 f,
    /// D46 f).
    #[error(
        "build: {phase}{}: {}",
        function.as_ref().map_or_else(String::new, |f| format!(", function {}", display_safe(f))),
        safe(refusal)
    )]
    CostCap {
        /// Whose call ([`Phase::Primitive`] for a dispatched function's, naming the root stage).
        phase: Phase,
        /// The Phase 5 function, when the refusal came from its loop.
        function: Option<String>,
        /// The refusal.
        refusal: Box<CostCapError>,
    },
    /// The root failed validation in every attempt: the last failure (D44 g, D46 c).
    #[error(
        "build: root validation failed in {attempts} attempt(s): {}",
        failure_text(failure)
    )]
    RootFailed {
        /// The last attempt's failure.
        failure: Box<RootFailure>,
        /// Attempts made.
        attempts: u8,
    },
    /// Text B wrote that the manifest would carry may hold a secret (an API key), in the last
    /// attempt (D68 b): named, never echoed; found before the save, so nothing was saved.
    #[error(
        "build: {} may hold a secret (an API key) in attempt {attempts}, the last; nothing was \
         saved",
        display_safe(artifact)
    )]
    Secret {
        /// What holds it: the artifact kind, with the function id or slot where one applies.
        artifact: String,
        /// Attempts made.
        attempts: u8,
    },
    /// Root validation ended with a model or host error (not a failure value).
    #[error("build: {}", safe(.0))]
    Root(Box<RootError>),
    /// Registering the entry keys failed.
    #[error("build: {}", safe(.0))]
    EntryPoints(Box<EntryPointError>),
    /// Saving the manifest failed.
    #[error("build: saving the cache: {}", safe(.0))]
    Store(Box<StoreError>),
    /// The blocking save task panicked or was cancelled.
    #[error("build: the save task failed: {}", safe(.0))]
    Task(tokio::task::JoinError),
    /// A pipeline cap ended the build (D52 e): nothing over it was sent or built, and nothing
    /// is sent after it. Never retried, never feedback.
    #[error("build: {0}")]
    Cap(CapExceeded),
}

/// A failed build: the error, the attempts started, what the build spent (and still had
/// reserved) and what it used of its pipeline caps (D46 h, D52 e, D57 j).
#[derive(Debug, thiserror::Error)]
#[error(
    "{error} (attempts started: {attempts}, spent {spent}{}, used {usage})",
    reserved_note(*reserved)
)]
pub struct BuildFailure {
    /// Why.
    pub error: BuildError,
    /// Attempts started.
    pub attempts: u8,
    /// The build budget's settled `spent()` when it ended.
    pub spent: MicroUsd,
    /// The build budget's amount still reserved by calls in flight when it ended (a primitive
    /// call held in a blocking dispatch past the wall-time cap, D52 i(1)), read with `spent`
    /// as one snapshot after the budget was closed: `spent + reserved` bounds what the build
    /// can still be charged. Zero when nothing was in flight (D57 j).
    pub reserved: MicroUsd,
    /// What the build used of its pipeline caps when it ended.
    pub usage: PipelineUsage,
    /// What the build did until it ended (D66): empty for a build refused before the store
    /// lock (no model call).
    pub summary: Box<BuildSummary>,
}

/// The reserved figure for [`BuildFailure`]'s `Display`: shown only when non-zero.
pub(crate) fn reserved_note(reserved: MicroUsd) -> String {
    if reserved == MicroUsd::ZERO {
        String::new()
    } else {
        format!(" (+{reserved} still reserved by calls in flight)")
    }
}

fn safe(e: &impl fmt::Display) -> String {
    display_safe(&e.to_string())
}

fn safe_list(items: &[String]) -> String {
    let safe: Vec<String> = items.iter().map(|s| display_safe(s)).collect();
    safe.join("; ")
}

/// A [`RootFailure`] for `Display`: its stage and every untrusted field escaped and cut.
fn failure_text(failure: &RootFailure) -> String {
    let stage = match failure.stage {
        RootStage::Correctness => "stage 1 (correctness)".to_owned(),
        RootStage::Extraction { round } => format!("stage 2 (round {round})"),
    };
    let reason = match &failure.reason {
        RootFailReason::ExtractionInvalid { problems } => {
            format!("T's reply stayed invalid: {}", safe_list(problems))
        }
        RootFailReason::ContractBroken { violations } => {
            let messages: Vec<String> = violations.iter().map(|v| v.message.clone()).collect();
            format!(
                "T's values break Phase 3's contracts: {}",
                safe_list(&messages)
            )
        }
        RootFailReason::RunFailed { feedback } => {
            let messages: Vec<String> = feedback.iter().map(|f| f.message.clone()).collect();
            format!("the run failed: {}", safe_list(&messages))
        }
        RootFailReason::OutputsRefused { feedback } => {
            let messages: Vec<String> = feedback.iter().map(|f| f.message.clone()).collect();
            format!("the root's outputs were refused: {}", safe_list(&messages))
        }
        RootFailReason::JudgeFailed { member, critiques } => {
            format!("judge member {member} failed it: {}", safe_list(critiques))
        }
    };
    format!("{stage}: {reason}")
}

/// What one build runs with, made by the driver (D46 a, b).
struct Prepared {
    budget: Arc<BuildBudget>,
    recorder: Arc<Recorder>,
    builder: Builder,
    judge: Judge,
    host: HostEnv,
    executor: Arc<Executor>,
    entry_points: EntryPoints,
    /// What the manifest records the build was made with (D67 b), checked before any call.
    provenance: Provenance,
}

/// The locked store directory (D46 d, e). Dropping it removes, through the locked directory's
/// handle, every `<64 hex>.wasm` that was not there at the start and is not in `keep`, then
/// releases the lock. It is dropped when the build returns or its future is dropped, except
/// that a started save owns it: it is then dropped in the blocking save task after the
/// manifest is written (or not), so the kept files are exactly the saved manifest's. Removal is
/// best-effort and never changes the result.
struct StoreGuard {
    dir: Dir,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "held for its flock until dropped")
    )]
    lock: File,
    before: BTreeSet<String>,
    keep: BTreeSet<String>,
}

impl Drop for StoreGuard {
    fn drop(&mut self) {
        let Ok(now) = components(&self.dir.fd) else {
            return;
        };
        for name in now.difference(&self.before) {
            if !self.keep.contains(name) {
                rustix::fs::unlinkat(&self.dir.fd, name.as_str(), AtFlags::empty()).ok();
            }
        }
    }
}

/// The `<64 lower hex>.wasm` names (D35) in the directory open as `dir`.
fn components(dir: &File) -> std::io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_str().unwrap_or_default();
        if is_component_file_name(name) {
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}

/// §2.2.1 end to end for `(query, transcript, golden)` (D46): builds the cache and saves it,
/// signed with `key`, in `store_dir`. Caller errors, an unsafe store directory, a held lock or
/// an existing manifest are refused before any model call, and so is a paid B
/// ([`BuildEnv::models`]) whose [`BuildEnv::function_build`] has no checked container build:
/// a live build compiles B's source only in the container (D74 a, D60). A failed root
/// validation or an
/// [`ImplementError::Exhausted`] function starts the next attempt while attempts remain
/// (`build_attempts`, D52 h), from Phase 1 with a fresh library (blind: B is not shown the
/// failure); every other error ends the build. Every B, J, T and primitive call is metered
/// against one [`BuildBudget`], and the build's B, J and T calls, their bytes, its candidate
/// builds and its wall time until the save starts are capped ([`BuilderConfig::caps`], D52 e).
/// The wall-time cap needs a runtime with tokio's time driver (refused as invalid input
/// otherwise).
///
/// # Errors
/// [`BuildFailure`]: the [`BuildError`], the attempts started, the spend and the usage.
pub async fn build_cache(
    texts: RootTexts<'_>,
    store_dir: &Path,
    key: StoreKey,
    env: &BuildEnv,
) -> Result<BuildOutcome, BuildFailure> {
    let start = Instant::now();
    // D66: the build's span lives on its future.
    let build = build(texts, store_dir, key, env, start);
    build.instrument(tracing::info_span!("build")).await
}

/// [`build_cache`] from `start`.
async fn build(
    texts: RootTexts<'_>,
    store_dir: &Path,
    key: StoreKey,
    env: &BuildEnv,
    start: Instant,
) -> Result<BuildOutcome, BuildFailure> {
    let rule = env.builder.stop_rule;
    let failure = |error, attempts, (spent, reserved), usage, summary| BuildFailure {
        error,
        attempts,
        spent,
        reserved,
        usage,
        summary: Box::new(summary),
    };
    let refused = |e| {
        let usage = PipelineUsage {
            elapsed: start.elapsed(),
            ..PipelineUsage::default()
        };
        let summary = BuildSummary::empty(rule, start.elapsed());
        failure(e, 0, (MicroUsd::ZERO, MicroUsd::ZERO), usage, summary)
    };
    check_inputs(texts, env).map_err(refused)?;
    let recorder = (env.summary.as_ref()).map_or_else(
        || Arc::new(Recorder::new(start, rule)),
        |h| Arc::clone(&h.0),
    );
    let mut p = prepare(env, recorder).map_err(refused)?;
    p.recorder.begin(start, rule, Arc::clone(&p.budget));
    // No reservation is admitted past the deadline, even inside one poll of the pipeline (C7).
    p.budget.set_deadline(start, env.builder.caps.max_wall_time);
    // However the build ends (returned, or its future dropped), it is over: a dispatch still
    // running in a blocking task gets no further model call (D52 e). Dropped after the save.
    let _ended = EndOnDrop(Arc::clone(&p.budget), start);
    // Before the store directory or its lock file is created (D58 c).
    (key.check_store_dir(store_dir)).map_err(|e| refused(BuildError::StoreDir(Box::new(e))))?;
    let guard = lock_store(store_dir, &key).map_err(refused)?;
    let store_dir = guard.dir.path.clone();
    p.host = p.host.in_dir(store_dir.clone());
    #[cfg(test)]
    if let Some(out) = &env.host_out {
        let host = (p.host.clone(), Arc::clone(&p.executor));
        *out.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(host);
    }
    let mut attempts = 0;
    let built = within_wall_time(start, env, &p, run(texts, env, &p, &mut attempts)).await;
    // The deadline ends here: a started save always finishes (D46 e, D52 e).
    let (saved, secret_tuples_dropped, phase5) = match built {
        Ok((library, entries, dropped, phase5)) => {
            p.recorder.save_started();
            let saving = save(env, &p, guard, key, library, entries);
            let saved = saving.instrument(tracing::info_span!("save")).await;
            p.recorder.save_ended();
            (saved, dropped, phase5)
        }
        Err(e) => (Err(e), 0, Vec::new()),
    };
    // The build is over: close the budget, then read spent and reserved as one snapshot, so a
    // primitive call still settling is counted once, in one of the two (D57 j).
    p.budget.close(ended(start));
    let SpendSnapshot { spent, reserved } = p.budget.spent_and_reserved();
    let mut usage = p.budget.usage();
    usage.elapsed = start.elapsed();
    let summary = p.recorder.summary();
    let (library, entries) = match saved {
        Ok(saved) => saved,
        Err(e) => return Err(failure(e, attempts, (spent, reserved), usage, summary)),
    };
    let functions: Vec<String> = library.entries().map(|(d, _)| d.to_owned()).collect();
    // The saved registry's order (B5).
    let mut phase5 = phase5;
    phase5.sort_by_key(|t| functions.iter().position(|d| *d == t.description));
    Ok(BuildOutcome {
        store_dir,
        entry_keys: (entries.registry().iter())
            .map(|(k, _)| k.to_owned())
            .collect(),
        functions,
        attempts,
        spent,
        usage,
        summary,
        secret_tuples_dropped,
        tests: phase5,
    })
}

/// Runs `pipeline` until `max_wall_time` after `start` (D52 e). Past the deadline the pipeline
/// future is dropped (an in-flight model call is abandoned; an in-flight build is cancelled,
/// its lock wait ended and its compiler killed, and a publication not yet started never
/// writes, D60 d), the budget is closed so a dispatched function still running in a blocking
/// task gets no further model call, and the wall-time cap error is returned.
async fn within_wall_time<T>(
    start: Instant,
    env: &BuildEnv,
    p: &Prepared,
    pipeline: impl Future<Output = Result<T, BuildError>>,
) -> Result<T, BuildError> {
    let wall = env.builder.caps.max_wall_time;
    // Past what `Instant` holds there is no deadline (`validate` caps it at a week).
    let Some(deadline) = start.checked_add(wall) else {
        return pipeline.await;
    };
    // Setup that already used the wall time admits no model work (the timeout polls the
    // pipeline once before it looks at the clock).
    if Instant::now() < deadline {
        let deadline = tokio::time::Instant::from_std(deadline);
        if let Ok(done) = tokio::time::timeout_at(deadline, pipeline).await {
            return done;
        }
    }
    let refusal = CapExceeded {
        cap: Cap::WallTime,
        limit: ms(wall),
        used: ms(start.elapsed()),
    };
    p.budget.close(refusal);
    Err(BuildError::Cap(refusal))
}

/// Closes the build's budget when dropped ([`Cap::Ended`], elapsed ms since the call): after
/// `build_cache` returned or was dropped no primitive call of the build is sent (D52 e). A
/// refusal already latched (a cap, the wall time) is kept.
struct EndOnDrop(Arc<BuildBudget>, Instant);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.close(ended(self.1));
    }
}

/// The build's end ([`Cap::Ended`]) after `start`, as the refusal that closes its budget.
fn ended(start: Instant) -> CapExceeded {
    let used = ms(start.elapsed());
    CapExceeded {
        cap: Cap::Ended,
        limit: used,
        used,
    }
}

/// Whether the current runtime has tokio's time driver, which the wall-time cap needs. Tokio
/// has no non-panicking way to ask: creating a sleep panics without it, so the probe catches
/// that panic (as `arc-llm`'s D48 probe; the panic hook runs and prints on such a runtime).
fn timer_enabled() -> bool {
    std::panic::catch_unwind(|| drop(tokio::time::sleep(Duration::ZERO))).is_ok()
}

/// Config, texts (D46 a, D44 b caps) and the context config (D57 i), before anything is
/// created or sent.
fn check_inputs(texts: RootTexts<'_>, env: &BuildEnv) -> Result<(), BuildError> {
    let cfg = &env.builder;
    cfg.validate().map_err(BuildError::Config)?;
    // As sent (escaped, D52 g), as every phase measures them.
    let mut problems = texts.problems(cfg);
    // D67 b (security r2 L3; amended by M5/08g): a text that may hold a secret is refused here,
    // before any paid call; named, never echoed. Each text is scanned as prose (the markers and
    // a live client's own key, literal, JSON-unescaped or wherever the response-body scan finds
    // them), so LaTeX's backslashes alone do not refuse it; the save's whole-manifest scan
    // stays the backstop. A text over its cap (as `problems` measures it) is not scanned.
    let secret = |t: &str| {
        arc_llm::has_secret_marker(t)
            || env.models.may_contain_secret_in_prose(t)
            || env.judge.may_contain_secret_in_prose(t)
            || (env.primitives.as_ref()).is_some_and(|(c, _)| c.may_contain_secret_in_prose(t))
    };
    let golden_cap = cfg.max_text_bytes.min(cfg.max_query_bytes);
    for (what, text, cap) in [
        ("query", texts.query, cfg.max_query_bytes),
        ("transcript", texts.transcript, cfg.max_transcript_bytes),
        ("golden label", texts.golden, golden_cap),
    ] {
        if crate::prompts::over_cap(text, cap).is_none() && secret(text) {
            problems.push(format!("the {what} may hold a secret (an API key)"));
        }
    }
    // D74 a: B's source (B's client only, not J's or the primitives') compiles on the host
    // only for a free client; a paid B needs a checked container build (D60).
    #[cfg(test)]
    let seam = env.paid_host_compile;
    #[cfg(not(test))]
    let seam = false;
    problems.extend(host_compile_refusal(&env.models, &env.function_build, seam));
    if let Err(e) = env.host.validate() {
        problems.push(e.to_string());
    }
    // The rule `Context::new` applies at the first dispatch, here before any paid phase (C9).
    if let Err(e) = env.context.validate() {
        problems.push(format!("invalid context config: {e}"));
    }
    if !timer_enabled() {
        problems.push("the wall-time cap needs a tokio runtime with its time driver".to_owned());
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(BuildError::InvalidInput { problems })
    }
}

/// Creates the store directory if missing (`0700`, missing ancestors `0700`), checks it like
/// D45 (not a symlink, owned by this user, not group/world writable), takes the exclusive,
/// non-blocking, per-open-file lock on [`LOCK_FILE`] (opened without following symlinks,
/// `0600`, a regular file owned by this user), refuses a directory that holds a manifest or
/// any component file (M5/02b A3) and
/// records its components for the sweep (D46 d, e); a listing error refuses the build. The
/// manifest check and the listing go through the directory handle.
fn lock_store(store_dir: &Path, key: &StoreKey) -> Result<StoreGuard, BuildError> {
    let dir_error = |e| BuildError::StoreDir(Box::new(e));
    (fs::DirBuilder::new().recursive(true).mode(0o700))
        .create(store_dir)
        .map_err(|e| dir_error(io_at(store_dir)(e)))?;
    let dir = store::open_dir(store_dir, false).map_err(dir_error)?;
    // The directory as opened, before the lock file is created in it (D58 c).
    key.check_open_store(&dir.fd, &dir.path)
        .map_err(dir_error)?;
    let path = dir.path.join(LOCK_FILE);
    let unsafe_file = |problem| {
        dir_error(StoreError::UnsafeFile {
            path: path.clone(),
            problem,
        })
    };
    let flags =
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let lock = match rustix::fs::openat(&dir.fd, LOCK_FILE, flags, Mode::from_raw_mode(0o600)) {
        Ok(fd) => File::from(fd),
        Err(Errno::LOOP) => return Err(unsafe_file(FileProblem::Symlink)),
        Err(e) => return Err(dir_error(io_at(&path)(e.into()))),
    };
    let meta = lock.metadata().map_err(|e| dir_error(io_at(&path)(e)))?;
    if !meta.is_file() {
        return Err(unsafe_file(FileProblem::NotRegular));
    }
    if let Some(problem) = store::owner_mode_problem(&meta, 0o022) {
        return Err(unsafe_file(problem));
    }
    match rustix::fs::flock(&lock, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(Errno::WOULDBLOCK) => return Err(BuildError::Locked { dir: dir.path }),
        Err(e) => return Err(dir_error(io_at(&path)(e.into()))),
    }
    match rustix::fs::statat(&dir.fd, MANIFEST_FILE, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => {}
        Err(e) => return Err(dir_error(io_at(&dir.path.join(MANIFEST_FILE))(e.into()))),
        Ok(_) => return Err(BuildError::ManifestExists { dir: dir.path }),
    }
    // Fail closed: a directory that cannot be listed is not treated as empty.
    let before = components(&dir.fd).map_err(|e| dir_error(io_at(&dir.path)(e)))?;
    // A component file this build did not publish is never trusted or reused (M5/02b A3):
    // refused here, before any paid call.
    if !before.is_empty() {
        let (dir, count) = (dir.path, before.len());
        return Err(BuildError::LeftoverComponents { dir, count });
    }
    Ok(StoreGuard {
        dir,
        lock,
        before,
        keep: BTreeSet::new(),
    })
}

/// The budget, the metered primitives, the executor, B, J (their reply schemas and
/// structured models, D61 b, c) and the host environment (D46 b, f), all checked before the
/// store directory is touched; the host environment's directory is set once the store is
/// locked.
fn prepare(env: &BuildEnv, recorder: Arc<Recorder>) -> Result<Prepared, BuildError> {
    let invalid = |problem: String| BuildError::InvalidInput {
        problems: vec![problem],
    };
    let cfg = &env.builder;
    let budget = Arc::new(BuildBudget::new(cfg).map_err(|e| invalid(e.to_string()))?);
    let entry_points = EntryPoints::new(Arc::clone(&env.embedder), env.entry_min_score)
        .map_err(|e| invalid(e.to_string()))?;
    let (primitives, meter): (Arc<dyn Primitives>, _) = match &env.primitives {
        None => (Arc::new(NoPrimitives), None),
        Some((client, settings)) => {
            let handle =
                tokio::runtime::Handle::try_current().map_err(|e| invalid(e.to_string()))?;
            let meter = Arc::new(PrimitiveMeter::new(Arc::clone(&budget)));
            let llm = LlmPrimitives::new(Arc::clone(client), handle, settings.clone())
                .map_err(|e| invalid(e.to_string()))?;
            (
                Arc::new(llm.with_meter(Arc::clone(&meter) as Arc<dyn CallMeter>)),
                Some(meter),
            )
        }
    };
    let executor = Executor::with_primitives(&env.host, primitives);
    let executor = Arc::new(executor.map_err(|e| invalid(e.to_string()))?);
    let builder = Builder::new(Arc::clone(&env.models), cfg.clone(), Arc::clone(&budget))
        .map(|b| b.with_recorder(Arc::clone(&recorder)));
    let judge = Judge::new(Arc::clone(&env.judge), cfg.clone(), Arc::clone(&budget));
    let host = HostEnv::new(
        Arc::clone(&executor),
        Arc::clone(&env.embedder),
        env.gate.clone(),
        env.function_build.clone(),
        PathBuf::new(),
    )
    .with_context_config(env.context)
    .metered(meter, env.build_fn);
    #[cfg(test)]
    let host = {
        let mut host = host;
        host.hooks = env.hooks.clone();
        host.paid_host_compile = env.paid_host_compile;
        host
    };
    let (builder, judge) = (
        builder.map_err(BuildError::Config)?,
        judge.map_err(BuildError::Config)?,
    );
    // B, T and J models support structured outputs (D61 c), checked before any paid call.
    (builder.check_models())
        .and_then(|()| judge.check_models())
        .map_err(phase_error)?;
    // D67 b: the embedder's identity and the provenance (model ids, secret scan), before any
    // call or file.
    let (dim, identity) = (env.embedder.dim(), &env.embedder_identity);
    if identity.dim() != dim {
        let want = identity.dim();
        return Err(invalid(format!(
            "the embedder identity has dimension {want}, the embedder {dim}"
        )));
    }
    let (source, primitives) = (env.source_model.as_deref(), env.primitives.is_some());
    let mut provenance = Provenance::new(source, &env.models, &env.judge, identity, primitives)
        .map_err(|e| invalid(e.to_string()))?;
    // The save scans with every configured client (Codex 5), the primitives' too.
    if let Some((client, _)) = &env.primitives {
        provenance = (provenance.also_scanned_by(client)).map_err(|e| invalid(e.to_string()))?;
    }
    Ok(Prepared {
        budget,
        recorder,
        builder,
        judge,
        host,
        executor,
        entry_points,
        provenance,
    })
}

/// What a passing attempt hands to the save: the library, the entry points, how many Stage 2
/// tuples were dropped (D68 b) and each accepted function's Phase 5 cases (B5).
type Built = (FunctionLibrary, EntryPoints, usize, Vec<FunctionTests>);

/// The attempts (D46 c, D52 h): the whole pipeline until the root passes, an error other than
/// a `RootFailure`, an `Exhausted` function or a secret in B-written text (D68 b), or
/// `build_attempts` of those. Each attempt has its span (field `attempt`, 1-based).
async fn run(
    texts: RootTexts<'_>,
    env: &BuildEnv,
    p: &Prepared,
    attempts: &mut u8,
) -> Result<Built, BuildError> {
    loop {
        let builder = p.builder.for_attempt(*attempts);
        *attempts += 1;
        let attempt = *attempts;
        p.recorder.attempt_started(attempt);
        let one = run_attempt(texts, env, p, &builder, attempt);
        let done = one
            .instrument(tracing::info_span!("attempt", attempt))
            .await;
        p.recorder.attempt_ended();
        if let Some(built) = done? {
            return Ok(built);
        }
    }
}

/// One attempt: Phases 1–4, Phase 5 for every planned function (each in its span, fields
/// `attempt` and `function`), root validation. `Ok(None)` starts the next attempt. D68 b: the
/// B-written text the manifest would carry is scanned after Phase 4 (the analysis, which the
/// entry record is made of), after each function's Phase 5 (its library entry) and once more
/// over the whole library; a hit fails the attempt like a failed root validation. T's Stage 2 tuples that may hold a secret are dropped and counted.
async fn run_attempt(
    texts: RootTexts<'_>,
    env: &BuildEnv,
    p: &Prepared,
    builder: &Builder,
    attempt: u8,
) -> Result<Option<Built>, BuildError> {
    let scan_secrets = !skip_secret_scan(env);
    let secret_found = |artifact: String| {
        // Host-written names only (a slot number or a Phase 4 id), never the text (D66 A9).
        tracing::warn!(
            artifact = %artifact,
            "built text may hold a secret (an API key); the attempt fails"
        );
        if attempt < env.builder.build_attempts {
            Ok(None)
        } else {
            Err(BuildError::Secret {
                artifact,
                attempts: attempt,
            })
        }
    };
    let analysis =
        (builder.analyze(texts.query, texts.transcript, &[]).await).map_err(phase_error)?;
    if let Some(artifact) = analysis_secret(env, &analysis).filter(|_| scan_secrets) {
        return secret_found(artifact);
    }
    let mut library = FunctionLibrary::new(Arc::clone(&env.embedder), &env.host).map_err(|e| {
        BuildError::InvalidInput {
            problems: vec![e.to_string()],
        }
    })?;
    let mut phase5 = Vec::with_capacity(analysis.plan.order.len());
    for id in &analysis.plan.order {
        let (transcript, host, judge) = (texts.transcript, &p.host, &p.judge);
        p.recorder.function_started(id);
        // The id is Phase 4's, validated (`[a-z][a-z0-9_]*`, D37): the only model-chosen
        // string in a trace field (D66 A9).
        let span = tracing::info_span!("implement", attempt, function = %id);
        let implemented = builder.implement(&analysis, transcript, id, host, judge, &mut library);
        let implemented = implemented.instrument(span).await;
        p.recorder.function_ended(FunctionOutcome::of(&implemented));
        if let Ok(candidate) = &implemented {
            let run = &candidate.run;
            let case = TestCase::new(run.inputs.clone(), run.outputs.clone());
            let (function, description) = (candidate.function.clone(), run.description.clone());
            phase5.push(FunctionTests::new(function, description, vec![case]));
        }
        match implemented {
            Ok(_) if scan_secrets => {
                if let Some(artifact) = function_secret(env, &analysis.plan, id, &library) {
                    return secret_found(artifact);
                }
            }
            Ok(_) => {}
            // B failed on feedback it was given: a fresh plan may decompose differently.
            // Blind, as a root failure: nothing of it reaches the next attempt (D52 h).
            Err(ImplementError::Exhausted { .. }) if attempt < env.builder.build_attempts => {
                return Ok(None);
            }
            Err(e) => return Err(implement_error(e)),
        }
    }
    if let Some(artifact) = library_secret(env, &analysis.plan, &library).filter(|_| scan_secrets) {
        return secret_found(artifact);
    }
    p.recorder.root_started();
    let validated = builder.validate_root(&analysis, texts, &p.host, &p.judge, &library);
    let validated = validated.await;
    p.recorder.root_ended(match &validated {
        Ok(RootValidation::Passed(_)) => RootResult::Passed,
        Ok(RootValidation::Failed(_)) => RootResult::Failed,
        Err(_) => RootResult::Ended,
    });
    match validated.map_err(root_error)? {
        RootValidation::Passed(mut root) => {
            let mut dropped = 0;
            // The rest of the entry is the analysis's text, scanned after Phase 4.
            //
            // Defence in depth (D68 b), untested through a build since 09c's witness rule
            // (D68 d): a kept Stage 2 tuple renders the seed query back, so it can differ from
            // the scanned seed values only where one rendering has two splits: whitespace at
            // the edge of a text value at the rendering's edge, or two text slots whose values
            // split the same text differently (`{{1}}-{{2}}` over `AB`, `CD-EF` and `AB-CD`,
            // `EF`). The drop fires only when a client's key matches such a tuple and not the
            // seed's values.
            if scan_secrets {
                dropped = root.drop_tested(|tuple| json_secret(env, tuple));
            }
            if dropped > 0 {
                tracing::warn!(
                    dropped,
                    "dropped {dropped} Stage 2 tested tuple(s) that may hold a secret (an API \
                     key); the entry keeps the others"
                );
            }
            let mut entries = p.entry_points.clone();
            let registered = entries.register(&root).await;
            registered.map_err(|e| BuildError::EntryPoints(Box::new(e)))?;
            Ok(Some((library, entries, dropped, phase5)))
        }
        RootValidation::Failed(mut failure) if attempt >= env.builder.build_attempts => {
            withhold_secrets(env, &mut failure);
            let failure = Box::new(failure);
            Err(BuildError::RootFailed {
                failure,
                attempts: attempt,
            })
        }
        RootValidation::Failed(_) => Ok(None),
    }
}

/// Whether D68's pre-save scan runs (always, outside tests).
#[cfg_attr(
    not(test),
    expect(unused_variables, reason = "only tests skip the scan")
)]
fn skip_secret_scan(env: &BuildEnv) -> bool {
    #[cfg(test)]
    return env.skip_secret_scan;
    #[cfg(not(test))]
    false
}

/// Whether `text` may hold a secret by the save's own check (D67 b, D68 b): the markers
/// ([`arc_llm::has_secret_marker`]) and every configured client's scan (B and T's, J's and
/// the primitives' when they have their own client).
fn may_hold_secret(env: &BuildEnv, text: &str) -> bool {
    arc_llm::has_secret_marker(text)
        || env.models.may_contain_secret(text)
        || env.judge.may_contain_secret(text)
        || (env.primitives.as_ref()).is_some_and(|(c, _)| c.may_contain_secret(text))
}

/// [`may_hold_secret`] on `value` serialised as the manifest writes it (JSON strings escaped
/// alike). Plain data, so serialising cannot fail; a failure counts as a secret (fail closed).
fn json_secret(env: &BuildEnv, value: &(impl serde::Serialize + ?Sized)) -> bool {
    serde_json::to_string(value).map_or(true, |text| may_hold_secret(env, &text))
}

/// The name of the first of `parts` (a name and its JSON text, `None` if it did not serialise)
/// that may hold a secret (D68 b).
fn first_secret(env: &BuildEnv, parts: Vec<(String, Option<String>)>) -> Option<String> {
    let hit = |text: &Option<String>| text.as_deref().is_none_or(|t| may_hold_secret(env, t));
    parts
        .into_iter()
        .find(|(_, t)| hit(t))
        .map(|(name, _)| name)
}

/// A named part for [`first_secret`]: `value` as the manifest serialises it.
fn part(name: String, value: &(impl serde::Serialize + ?Sized)) -> (String, Option<String>) {
    (name, serde_json::to_string(value).ok())
}

/// D68 b, after Phase 4: the template, each parameter's description, notes and seed value,
/// Phase 3's contracts, and each planned function's description, inputs and outputs (the
/// library and the entry carry them). Named by slot or Phase 4 id (`[a-z][a-z0-9_]*`, D37).
fn analysis_secret(env: &BuildEnv, a: &Analysis) -> Option<String> {
    let mut parts = vec![
        part("the template".to_owned(), &a.parameters.template),
        part("Phase 3's contracts".to_owned(), &a.contracts),
    ];
    for (i, param) in a.parameters.parameters.iter().enumerate() {
        let slot = format!("parameter {{{{{}}}}}", i + 1);
        parts.extend([
            part(format!("{slot} description"), &param.description),
            part(format!("{slot} format_example"), &param.format_example),
            part(format!("{slot} valid_range"), &param.valid_range),
            part(format!("{slot} seed value"), &param.value),
        ]);
    }
    // The seed tuple as one piece too (Codex pre-ready 5): a client's scan joins its strings.
    let seed: Vec<&Value> = a.parameters.parameters.iter().map(|p| &p.value).collect();
    parts.push(part("the seed tuple".to_owned(), &seed));
    for f in &a.plan.functions {
        let id = &f.id;
        parts.extend([
            part(format!("function `{id}` description"), &f.description),
            part(format!("function `{id}` inputs"), &f.inputs),
            part(format!("function `{id}` outputs"), &f.outputs),
        ]);
    }
    first_secret(env, parts)
}

/// What a failed root's error shows instead of a text that may hold a secret (D68 b).
const WITHHELD: &str = "(withheld: it may hold a secret)";

/// D68 b (Codex pre-ready 3): the last attempt's root failure carries T's values and texts
/// quoting them (a contract violation, run feedback, a critique); any that may hold a secret
/// is withheld from the error, and the extracted values are dropped if they may hold one.
fn withhold_secrets(env: &BuildEnv, failure: &mut RootFailure) {
    // A text is withheld when any scan form flags it (09a r3, C1): as it stands (a text that
    // is itself a response body can hold a key only that scan rebuilds, from the body's text
    // blocks with their escapes decoded), as the JSON string it is (a key written with escapes
    // in plain prose), or with its backslashes left out (valid JSON whose decoded text keeps a
    // backslash inside a key, Codex r3 2). Fail safe: raw prose with a backslash is not valid
    // JSON, which a live client's scan counts as a possible key, so a benign backslash
    // diagnostic may be withheld too (Codex 9's case, an accepted residual recorded in D68 b).
    let hit = |t: &str| {
        may_hold_secret(env, t)
            || json_secret(env, t)
            || (t.contains('\\') && may_hold_secret(env, &t.replace('\\', "")))
    };
    let scrub = |texts: &mut dyn Iterator<Item = &mut String>| {
        for text in texts.filter(|t| hit(t)) {
            WITHHELD.clone_into(text);
        }
    };
    match &mut failure.reason {
        RootFailReason::ExtractionInvalid { problems } => scrub(&mut problems.iter_mut()),
        RootFailReason::ContractBroken { violations } => {
            scrub(&mut violations.iter_mut().map(|v| &mut v.message));
        }
        RootFailReason::RunFailed { feedback } | RootFailReason::OutputsRefused { feedback } => {
            scrub(&mut feedback.iter_mut().map(|f| &mut f.message));
        }
        RootFailReason::JudgeFailed { critiques, .. } => scrub(&mut critiques.iter_mut()),
    }
    if failure
        .extracted
        .as_ref()
        .is_some_and(|e| json_secret(env, e))
    {
        failure.extracted = None;
    }
}

/// D68 b, after Phase 5: every library entry's source, description, inputs and outputs, named
/// by its Phase 4 id (the plan's function with that description). The backstop after the
/// per-function scan ([`function_secret`]): every entry Phase 5 registers is already scanned
/// there as its function returns, so no test reaches a hit here. It stays on purpose, as
/// defence in depth (09a r3, T-m3): an entry registered without that lookup finding it
/// (`function_secret` returns `None`) is still scanned before the save.
fn library_secret(env: &BuildEnv, plan: &Plan, library: &FunctionLibrary) -> Option<String> {
    let mut parts = Vec::new();
    for (description, entry) in library.entries() {
        let planned = plan.functions.iter().find(|f| f.description == description);
        let id = planned.map_or_else(
            || "a registered function".to_owned(),
            |f| format!("function `{}`", f.id),
        );
        parts.extend(entry_parts(&id, description, entry));
    }
    first_secret(env, parts)
}

/// D68 b (09a R2): the library entry of the planned function `id`, right after Phase 5
/// returned for it, so a hit fails the attempt before the next function is implemented (and
/// before its source goes back to B as a reuse candidate). `None` when `id` has no entry.
fn function_secret(
    env: &BuildEnv,
    plan: &Plan,
    id: &str,
    library: &FunctionLibrary,
) -> Option<String> {
    let f = plan.functions.iter().find(|f| f.id == id)?;
    let entry = library.entry(&f.description)?;
    let name = format!("function `{id}`");
    first_secret(env, entry_parts(&name, &f.description, entry).into())
}

/// A library entry's named parts for [`first_secret`]: its source, description, inputs and
/// outputs, under `id` (a host-written name).
fn entry_parts(
    id: &str,
    description: &str,
    entry: &crate::library::LibraryEntry,
) -> [(String, Option<String>); 4] {
    [
        part(format!("{id} source"), &entry.source),
        part(format!("{id} description"), description),
        part(format!("{id} inputs"), &entry.inputs),
        part(format!("{id} outputs"), &entry.outputs),
    ]
}

/// Saves the manifest in a blocking task (D45 e), which owns the store guard: the sweep and
/// the unlock run there after the save, keeping exactly the saved library's components, even
/// if this future is dropped meanwhile (D46 e). Returns the library and entry points.
async fn save(
    #[cfg_attr(
        not(test),
        expect(unused_variables, reason = "only the test hook reads it")
    )]
    env: &BuildEnv,
    p: &Prepared,
    mut guard: StoreGuard,
    key: StoreKey,
    library: FunctionLibrary,
    entries: EntryPoints,
) -> Result<(FunctionLibrary, EntryPoints), BuildError> {
    let (executor, provenance) = (Arc::clone(&p.executor), p.provenance.clone());
    #[cfg(test)]
    let after_save = env.after_save.clone();
    let saved = tokio::task::spawn_blocking(move || {
        let store = CacheStore::new(guard.dir.path.clone(), key);
        let saved = store.save(&library, &entries, &executor, &provenance);
        #[cfg(test)]
        if let Some(barrier) = after_save {
            barrier.wait();
            barrier.wait();
        }
        if saved.is_ok() {
            let names = (library.components())
                .filter_map(|c| c.file_name().and_then(|n| n.to_str()).map(str::to_owned));
            guard.keep = names.collect();
        }
        drop(guard);
        saved.map(|()| (library, entries))
    })
    .await;
    saved
        .map_err(BuildError::Task)?
        .map_err(|e| BuildError::Store(Box::new(e)))
}

/// A build-budget refusal: a pipeline cap's is [`BuildError::Cap`] (D52 e).
fn cost_cap(phase: Phase, function: Option<String>, refusal: Box<CostCapError>) -> BuildError {
    if let CostCapError::Pipeline(cap) = *refusal {
        return BuildError::Cap(cap);
    }
    BuildError::CostCap {
        phase,
        function,
        refusal,
    }
}

fn phase_error(e: PhaseError) -> BuildError {
    match e {
        PhaseError::CostCap { phase, source } => cost_cap(phase, None, Box::new(source)),
        e => BuildError::Phase(Box::new(e)),
    }
}

fn implement_error(e: ImplementError) -> BuildError {
    match e {
        ImplementError::CostCap {
            function,
            phase,
            source,
        } => cost_cap(phase, Some(function), source),
        e => BuildError::Implement(Box::new(e)),
    }
}

fn root_error(e: RootError) -> BuildError {
    match e {
        RootError::CostCap { phase, source } => cost_cap(phase, None, source),
        e => BuildError::Root(Box::new(e)),
    }
}

#[cfg(test)]
mod tests;

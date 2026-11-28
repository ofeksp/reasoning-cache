//! The serve session (paper §2.2.2, Figure 1's `serve`; D67 d, E1): a built cache loaded once
//! from its store, with the client, embedder, limits and calibration every serve of the session
//! shares. The paper's `serve` runs on a cache already in memory; how it is opened, and what
//! is refused at open, is this project's policy. Opening sends nothing.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_build::{
    BuilderConfig, CacheStore, EmbedderIdentity, EntryRecord, FunctionLibrary, HostEnv, LoadEnv,
    LoadedCache, Provenance, ServeMeter, StoreError, StoreKey,
};
use arc_core::{ContextConfig, ContextError, DescriptionRegistry};
use arc_embed::Embedder;
use arc_host::{
    Executor, FunctionBuildConfig, HostConfig, HostError, LlmPrimitives, LlmPrimitivesConfig,
    LlmPrimitivesError, SourceGate,
};
use arc_llm::client::RECORD_ENV;
use arc_llm::{LlmClient, MicroUsd, Role};

use crate::error::BoxError;
use crate::log::{ServeLog, StorePathError, check_store_path};
use crate::{Calibration, MaxServeCost};

/// What a serve session runs with (E1): one client for T and S (every call through its M2
/// guard), the embedder and its identity, the host's limits, the build's configuration (T's
/// role config for IS2, `max_query_bytes`, the load checks), the calibration and the per-serve
/// cap (E6).
#[derive(Debug, Clone)]
pub struct ServeEnv {
    /// T's and S's client.
    pub client: Arc<LlmClient>,
    /// The embedder the cache's keys are re-embedded with (IS1).
    pub embedder: Arc<dyn Embedder>,
    /// `embedder`'s identity: a cache or a calibration of another is refused.
    pub embedder_identity: EmbedderIdentity,
    /// The guest limits (D29, D31).
    pub host: HostConfig,
    /// The dispatched root's `Context` limits (as at build, e.g. `load_min_score`).
    pub context: ContextConfig,
    /// The build's configuration.
    pub config: BuilderConfig,
    /// IS1's threshold and margin (D1).
    pub calibration: Calibration,
    /// The per-serve cap (E6).
    pub max_serve_cost: MaxServeCost,
    /// The serve log, when the session logs (D67 e): every serve appends one record.
    pub log: Option<LogSetting>,
    /// Whether a paid session may run with `ARC_RECORD` set (M5/10b2 B7, D67 d's E1
    /// amendment): `arc serve --record-fixtures` sets it, only for a question that is one of the
    /// committed showcase variants. `false` keeps E1's refusal.
    pub record_fixtures: bool,
}

/// How a session logs (D67 e, F1 and F2): where, and whether raw text (the question, the
/// values, the equivalence differences, S's answer line, a cache fault's cause) is written.
/// Raw text is off unless the caller enables it (`arc serve --log-raw-question`).
#[derive(Debug, Clone)]
pub struct LogSetting {
    /// The log (its secret scan gains the session client's own key scan at open).
    pub log: ServeLog,
    /// Whether the raw part is written.
    pub raw: bool,
}

/// Why a session cannot be opened. Nothing was sent.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OpenError {
    /// The calibration was made for another embedder profile (D1).
    #[error("the calibration is for another embedder profile than the session's embedder")]
    CalibrationProfile,
    /// A live session whose client records its exchanges (built with `ARC_RECORD` set):
    /// recording would keep raw questions outside the serve log's retention (F2). Judged by
    /// the client ([`LlmClient::records_fixtures`], D75 a), not by an environment.
    #[error("{RECORD_ENV} is set: a serve session never records its exchanges; unset it")]
    Recording,
    /// A live session whose client's guard run cap ([`LlmClient::run_cap`], D75 a) is below
    /// the per-serve cap (E6).
    #[error(
        "the guard's run cap ({run_cap}) is below the per-serve cap ({cap}): lower \
         --max-serve-cost or raise ARC_BUDGET_USD"
    )]
    RunCapBelowServeCap {
        /// The client's guard run cap (`ARC_BUDGET_USD` when it was built).
        run_cap: MicroUsd,
        /// `max_serve_cost`.
        cap: MicroUsd,
    },
    /// The dispatched root's `Context` limits are invalid (checked as the build does, before
    /// any call: a bad limit would turn every match into a host fault and a paid fallback).
    #[error("the session's context limits: {0}")]
    Context(#[source] ContextError),
    /// T is not the model (or fallback chain) Stage 2 validated extraction with. The ids are
    /// not printed (configuration text that could be a pasted credential).
    #[error("T's model or fallback chain differs from the one the cache was built with")]
    TargetMismatch,
    /// The cache changed between the two loads of a cache built with primitives.
    #[error("the cache changed while it was being opened")]
    Changed,
    /// The cache could not be loaded (C2).
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The session's executor could not be built.
    #[error("the session's executor: {0}")]
    Host(#[from] HostError),
    /// The session's model primitives could not be set up.
    #[error("the session's model primitives: {0}")]
    Primitives(#[from] LlmPrimitivesError),
    /// The session logs, and the store is, holds or sits inside its log directory (F4): the
    /// log is outside every store.
    #[error("the store and the serve log: {0}")]
    LogStore(#[source] StorePathError),
    /// No async runtime, or the load task stopped.
    #[error("the session's runtime: {0}")]
    Runtime(#[source] BoxError),
}

/// An open serve session (E1): serve questions with [`ServeSession::serve`], one at a time.
#[derive(Debug)]
pub struct ServeSession {
    pub(crate) client: Arc<LlmClient>,
    pub(crate) config: BuilderConfig,
    pub(crate) cap: MaxServeCost,
    pub(crate) calibration: Calibration,
    pub(crate) library: FunctionLibrary,
    /// The entry points, both keys of each record (IS1 scores every one).
    pub(crate) entries: Arc<DescriptionRegistry<Arc<EntryRecord>>>,
    pub(crate) env: HostEnv,
    pub(crate) meter: Arc<ServeMeter>,
    source_differs: bool,
    /// The serve log and its raw setting, when the session logs.
    pub(crate) log: Option<LogSetting>,
    /// The store key the cache was loaded with (the log's question digest, F1); `None` when
    /// the session was assembled without a store.
    pub(crate) key: Option<StoreKey>,
    /// The embedder's profile (F1).
    pub(crate) profile: String,
    /// The store directory the cache was loaded from (absolute when the session logs).
    #[cfg(test)]
    pub(crate) store_dir: PathBuf,
}

impl ServeSession {
    /// Opens the cache in `store` (signed with the user's store key) for serving under `env`.
    /// It reads no environment: whether the session records and its run cap are the client's
    /// own ([`LlmClient::records_fixtures`], [`LlmClient::run_cap`], fixed when the client was
    /// built; D75 a), so a library caller cannot open a session judged by one environment
    /// over a client built from another. Refused, before any call: a calibration of another
    /// profile; invalid `Context` limits; on a paid client one that records unless
    /// [`ServeEnv::record_fixtures`] allows it, or a guard run cap below the per-serve cap;
    /// any load refusal (C2); a T model or fallback chain other than the manifest's
    /// `target`. A different S is allowed ([`Self::source_differs`]). Model
    /// primitives are on only when the manifest says the cache was built with them, on the
    /// session's client with [`LlmPrimitivesConfig::default`] (T's role, as at build); such a
    /// cache is loaded twice (its executor needs the manifest first); the first load's
    /// library is dropped before the second, so peak memory is one load.
    ///
    /// # Errors
    /// Every [`OpenError`].
    pub async fn open(store: CacheStore, env: ServeEnv) -> Result<Self, OpenError> {
        Self::open_in(store, env, std::env::current_dir).await
    }

    /// [`Self::open`] with the working directory read through `current_dir` (called at most
    /// once, and only when the session logs and the log directory or the store is relative),
    /// so tests can bind relative paths against a temporary root without changing the
    /// process's working directory (08f2 r4, C6, C8).
    pub(crate) async fn open_in(
        mut store: CacheStore,
        mut env: ServeEnv,
        current_dir: impl FnOnce() -> std::io::Result<PathBuf>,
    ) -> Result<Self, OpenError> {
        if let Some(setting) = env.log.as_mut() {
            // An empty path names no directory; joined to the working directory it would
            // silently select it (08f2 r4, C2).
            for (dir, which) in [(setting.log.dir(), "log directory"), (store.dir(), "store")] {
                if dir.as_os_str().is_empty() {
                    return Err(OpenError::LogStore(StorePathError::Empty { which }));
                }
            }
            // The log and the store are bound to their absolute paths first, against the same
            // working directory, so the directories checked are the ones written and loaded
            // even if the working directory changes later (Codex r1b; 08f2 r3, A4).
            let unresolved = |dir: &Path, source| {
                OpenError::LogStore(StorePathError::Unresolved {
                    path: dir.to_owned(),
                    source,
                })
            };
            // The working directory is read once, for both (Codex r3 #3).
            // A failure names the path that needed it (08f2 r4, C6).
            let needs_cwd = [store.dir(), setting.log.dir()]
                .into_iter()
                .find(|dir| dir.is_relative());
            let cwd = match needs_cwd {
                Some(dir) => Some(current_dir().map_err(|e| unresolved(dir, e))?),
                None => None,
            };
            let absolute = |dir: &Path| {
                let joined = match &cwd {
                    Some(cwd) if dir.is_relative() => cwd.join(dir),
                    _ => dir.to_owned(),
                };
                std::path::absolute(&joined).map_err(|e| unresolved(dir, e))
            };
            setting.log = setting.log.clone().at(absolute(setting.log.dir())?);
            let dir = absolute(store.dir())?;
            store = store.at(dir);
            check_store_path(store.dir(), setting.log.dir()).map_err(OpenError::LogStore)?;
        }
        preflight(&env)?;
        let handle = runtime()?;
        let meter = Arc::new(ServeMeter::default());
        let mut exec = meter.executor(&env.host, None)?;
        let first = load(&handle, &store, &env, &exec).await?;
        check_target(&env.client, &first.provenance)?;
        let loaded = if first.provenance.primitives() {
            // Keep only the manifest: the first library and registries go before the
            // second load, so peak memory stays one load (D45 h).
            let LoadedCache {
                library,
                entry_points,
                provenance: declared,
            } = first;
            drop((library, entry_points));
            let config = LlmPrimitivesConfig::default();
            let llm = LlmPrimitives::new(Arc::clone(&env.client), handle.clone(), config)?;
            exec = meter.executor(&env.host, Some(llm))?;
            let again = load(&handle, &store, &env, &exec).await?;
            if again.provenance != declared {
                return Err(OpenError::Changed);
            }
            again
        } else {
            first
        };
        let LoadedCache {
            library,
            entry_points,
            provenance,
        } = loaded;
        let entries = Arc::clone(entry_points.registry());
        let parts = (library, entries, &provenance);
        let mut session = Self::assemble(env, meter, exec, parts, store.dir())?;
        session.key = Some(store.key().clone());
        Ok(session)
    }

    /// The session over a loaded `library` and `entries` built with `provenance`, dispatching
    /// on `exec` (built by [`ServeMeter::executor`] on `meter`, the engine that compiled
    /// `library`). Refuses a T other than the manifest's.
    pub(crate) fn assemble(
        env: ServeEnv,
        meter: Arc<ServeMeter>,
        exec: Arc<Executor>,
        (library, entries, provenance): Parts<'_>,
        dir: &Path,
    ) -> Result<Self, OpenError> {
        check_target(&env.client, provenance)?;
        let s = env.client.roles().get(Role::Source);
        let source_differs = (provenance.model(Role::Source))
            .is_none_or(|(model, fallbacks)| model != s.model || fallbacks != s.fallbacks);
        let host_env = HostEnv::new(
            exec,
            Arc::clone(&env.embedder),
            SourceGate::default(),
            // A serve builds nothing: no host toolchain is resolved (no `rustc -vV` at open).
            FunctionBuildConfig::for_container(dir),
            dir.to_owned(),
        )
        .with_context_config(env.context);
        // The log's extra scan is the client's own (a live client's key, F2).
        let log = env.log.map(|setting| {
            let client = Arc::clone(&env.client);
            LogSetting {
                log: (setting.log).with_secret_scan(move |s| client.may_contain_secret(s)),
                raw: setting.raw,
            }
        });
        Ok(Self {
            log,
            key: None,
            #[cfg(test)]
            store_dir: dir.to_owned(),
            profile: env.embedder_identity.profile().to_owned(),
            client: env.client,
            config: env.config,
            cap: env.max_serve_cost,
            calibration: env.calibration,
            library,
            entries,
            env: host_env,
            meter,
            source_differs,
        })
    }

    /// Whether S (model or fallback chain) is not the one the manifest records (an undeclared
    /// S counts as different): allowed and reported (E1).
    pub fn source_differs(&self) -> bool {
        self.source_differs
    }
}

/// What [`ServeSession::assemble`] serves: the library, the entry points and the provenance.
pub(crate) type Parts<'a> = (
    FunctionLibrary,
    Arc<DescriptionRegistry<Arc<EntryRecord>>>,
    &'a Provenance,
);

/// E1's refusals before the cache is read. Recording and the run cap are the client's (D75 a):
/// a paid client always has a guard, so there is nothing to read from an environment.
fn preflight(env: &ServeEnv) -> Result<(), OpenError> {
    if env.calibration.profile() != env.embedder_identity.profile() {
        return Err(OpenError::CalibrationProfile);
    }
    env.context.validate().map_err(OpenError::Context)?;
    // Free clients (replay, fake) never record and have no guard.
    let Some(run_cap) = env.client.run_cap() else {
        return Ok(());
    };
    if env.client.records_fixtures() && !env.record_fixtures {
        return Err(OpenError::Recording);
    }
    let cap = env.max_serve_cost.get();
    if run_cap < cap {
        return Err(OpenError::RunCapBelowServeCap { run_cap, cap });
    }
    Ok(())
}

/// T's model and fallbacks must be the manifest's `target` (Stage 2 validated extraction with
/// that T, §2.2.1 root validation).
fn check_target(client: &LlmClient, provenance: &Provenance) -> Result<(), OpenError> {
    let t = client.roles().get(Role::Target);
    match provenance.model(Role::Target) {
        Some((model, fallbacks)) if model == t.model && fallbacks == t.fallbacks => Ok(()),
        _ => Err(OpenError::TargetMismatch),
    }
}

/// The current Tokio runtime (an error, not a panic, outside one).
fn runtime() -> Result<tokio::runtime::Handle, OpenError> {
    tokio::runtime::Handle::try_current().map_err(|e| OpenError::Runtime(Box::new(e)))
}

/// Loads `store` with `exec`'s engine off the async threads.
async fn load(
    handle: &tokio::runtime::Handle,
    store: &CacheStore,
    env: &ServeEnv,
    exec: &Arc<Executor>,
) -> Result<LoadedCache, OpenError> {
    let load_env = LoadEnv {
        executor: Arc::clone(exec),
        gate: Arc::new(SourceGate::default()),
        config: Arc::new(env.config.clone()),
        embedder: Arc::clone(&env.embedder),
        embedder_identity: env.embedder_identity.clone(),
        entry_min_score: env.calibration.min_score(),
    };
    let store = store.clone();
    let task = handle.spawn_blocking(move || store.load(&load_env));
    let loaded = task.await.map_err(|e| OpenError::Runtime(Box::new(e)))?;
    Ok(loaded?)
}

impl OpenError {
    /// The refusal's kebab-case code, for the serve log's error record of a refused open
    /// (M5/08g, [`crate::error_record`]).
    pub fn code(&self) -> &'static str {
        match self {
            Self::CalibrationProfile => "calibration-profile",
            Self::Recording => "recording",
            Self::RunCapBelowServeCap { .. } => "run-cap-below-serve-cap",
            Self::Context(_) => "context",
            Self::TargetMismatch => "target-mismatch",
            Self::Changed => "changed",
            Self::Store(_) => "store",
            Self::Host(_) => "host",
            Self::Primitives(_) => "primitives",
            Self::LogStore(_) => "log-store",
            Self::Runtime(_) => "runtime",
        }
    }
}

//! The Phase 5 candidate loop (§2.2.1 Phase 5, D39): B writes one planned function, the host
//! builds it, checks its narration statically, dispatches it and checks what it wrote.
//!
//! The paper: each candidate is "validated syntactically and via static analysis of narration
//! quality", then "dispatched with the original parameters"; on failure B "receives structured
//! feedback" and tries again, within a maximum number of iterations. Our reply, payload,
//! check, feedback and iteration rules are D39 (`docs/ARCHITECTURE.md`).
//!
//! Before the first candidate the host searches the library for the closest functions
//! already accepted in this build and shows them to B, which may reuse one instead of writing
//! a source ("first searches the existing registry for semantically equivalent functions").
//! Every candidate that passes the checks is judged by J; a fail verdict's critiques are B's
//! next feedback. The first accepted function is registered under its planned description.
//! Reuse, J and registration rules are D41.
//!
//! **Staging and publication** (D60 d, M5/02b): a candidate's build returns its component's
//! bytes and writes nothing (`build_component`); they stay in memory (at most
//! `max_wasm_bytes`) through the compile, the checks and the judge, and only a candidate J
//! passed is published under its component name (`publish_component`, which never replaces an
//! entry), just before it is registered. A rejected candidate, and the D52 (f) probe, leave no
//! file under a component name. A written candidate byte-identical to one whose component this
//! environment published (any attempt of this build) is not rebuilt: the file is read (capped,
//! never through a symlink), must still hold the digest recorded at publication, and is
//! compiled and checked like a built one (A3, amended). A file under a component name that this
//! environment did not publish is never reused; `build_cache` refuses a store holding one
//! before any paid call.
//!
//! **Cancellation:** host work runs in `spawn_blocking` tasks. Dropping the
//! [`Builder::implement`] future cancels the build or probe it was waiting for (each has its
//! own `BuildCancel`): its lock wait ends and its cargo process group, or its container, is
//! killed, so the blocking thread returns soon after (B2, B3). A publication the dropped
//! future was waiting for has either completed or never writes (B1). The B and J calls already
//! made stay paid. The library changes only in one step after J passes (copy-on-write, D41 e):
//! dropping the future earlier, or during registration, leaves it exactly as it was, and the
//! accepted candidate is discarded.
//!
//! **Cost and cleanup** (D43): every B and J call is metered against the build's
//! [`crate::BuildBudget`]; a refusal ends the loop ([`ImplementError::CostCap`]). When
//! `implement` returns, on every path, or its future is dropped, a component this call
//! published is removed from the cache directory unless it was registered (also when the future
//! is dropped while the publication writes); a file that existed before the call is never
//! removed. Removal is best-effort.
//!
//! **Pipeline caps** (D52 e): every candidate build is counted against the build budget's
//! `max_candidate_builds` before it starts, as every B and J call is in the shared re-ask loop.
//!
//! **Build environment** (D52 f): a candidate whose build fails (`GuestBuild`, `BuildTimeout`)
//! is fed back to B only if a known-good probe source still builds in the same environment;
//! otherwise the environment is broken and the loop ends with a host fault.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use arc_core::{Context, ContextConfig, ContextError, Outputs, RegistryError, Value};
use arc_embed::Embedder;
use arc_host::function_build::{
    BuildCancel, Published, component_file_name, existing_component, publish_component,
};
use arc_host::{
    BuiltComponent, CacheModule, ComponentDigest, ExecError, Executor, FunctionBuildConfig,
    FunctionRegistry, HostError, SourceGate, build_component,
};
use arc_llm::{LlmClient, Role};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::Instrument as _;

use crate::artifacts::{Analysis, Contract, PlannedFunction};
use crate::cost::{BuildBudget, CostCapError, PrimitiveMeter, ServeLease};
use crate::error::{Phase, PhaseError};
use crate::judge::{CandidateRun, Judge, Reference, Verdict};
use crate::library::{FunctionLibrary, LibraryEntry, ReuseHit};
use crate::narration::{self, NarrationError};
use crate::phases::{Asker, Builder, Caching, MAX_PROBLEMS, check_len};
use crate::precision::{self, PrecisionError};
use crate::summary::{self, Recorder, TryOutcome};
use crate::{BuilderConfig, prompts, validate};

/// Builds one source file into a component without publishing it (`arc_host::build_component`'s
/// shape; publication is [`publish`], at acceptance).
pub(crate) type BuildFn =
    fn(&str, &SourceGate, &Path, &FunctionBuildConfig) -> Result<BuiltComponent, HostError>;
/// Runs the static narration check (`narration::check`'s shape).
pub(crate) type NarrationFn = fn(&str, &BuilderConfig) -> Result<Vec<String>, NarrationError>;

/// Why B on `client` may not have its candidates built with `build` (D74 a, D60): the source
/// is B's, and a paid B's source compiles only in a checked container build
/// ([`FunctionBuildConfig::container`] set; `for_container` alone is not one). Free clients
/// (replay, fake) keep host compiles: their responses are repository inputs reviewed like code.
/// `test_seam` is a test's own build function (`#[cfg(test)]` state only; `false` otherwise).
/// `None`: allowed.
pub(crate) fn host_compile_refusal(
    client: &LlmClient,
    build: &FunctionBuildConfig,
    test_seam: bool,
) -> Option<String> {
    let refused = client.is_paid() && build.container().is_none() && !test_seam;
    refused.then(|| {
        format!(
            "a live build (B's client is paid) must build its candidates in the container (D60), \
             but the function-build config has no checked container build: make the config with \
             `FunctionBuildConfig::for_container`, check it with `ContainerBuild::check` (which \
             reads that config), then attach the result with `with_container` (the image is \
             built by `{}`)",
            arc_host::container::SETUP_COMMAND
        )
    })
}

/// What the candidate loop builds and runs with, supplied by the caller (D39): the executor
/// (with its `Primitives`), the embedder and config for the fresh `Context` of each dispatch,
/// the source gate and the build configuration. The registry of already-built callees is
/// passed per call, so callers can register functions between calls.
#[derive(Debug, Clone)]
pub struct HostEnv {
    executor: Arc<Executor>,
    embedder: Arc<dyn Embedder>,
    context: ContextConfig,
    gate: Arc<SourceGate>,
    build: Arc<FunctionBuildConfig>,
    cache_dir: PathBuf,
    build_fn: BuildFn,
    narration_fn: NarrationFn,
    /// The build's primitive meter, when its executor has metered `LlmPrimitives` (D46 f).
    meter: Option<Arc<PrimitiveMeter>>,
    /// A serve dispatch's lease (D67 d): moved into the blocking guest run, so it outlives a
    /// dropped dispatch future until the run ends.
    lease: Option<Arc<ServeLease>>,
    /// The components this environment published (A3): component name -> digest. Only these
    /// are reused; a file under a component name that is not here is never trusted.
    published: Arc<Mutex<BTreeMap<String, ComponentDigest>>>,
    /// Tests only: where a publication waits (M5/02b B1).
    #[cfg(test)]
    pub(crate) hooks: PublishHooks,
    /// Tests only (D74 a, A4): set where a test injects its own build function, so a paid fake
    /// B may still build candidates on the host ([`host_compile_refusal`]).
    #[cfg(test)]
    pub(crate) paid_host_compile: bool,
}

/// Tests only: barriers a publication waits on. `before` twice before it takes its ticket (a
/// queued publication), `during` twice after writing while it holds the ticket (a write in
/// progress), `after` once when it is done (the test's acknowledgement).
#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(crate) struct PublishHooks {
    pub(crate) before: Option<Arc<std::sync::Barrier>>,
    pub(crate) during: Option<Arc<std::sync::Barrier>>,
    pub(crate) after: Option<Arc<std::sync::Barrier>>,
}

impl HostEnv {
    /// Candidates are built into `cache_dir` with `gate` and `build`, and run by `executor`
    /// in a fresh `Context` (default [`ContextConfig`]) over `embedder`.
    pub fn new(
        executor: Arc<Executor>,
        embedder: Arc<dyn Embedder>,
        gate: SourceGate,
        build: FunctionBuildConfig,
        cache_dir: PathBuf,
    ) -> Self {
        Self {
            executor,
            embedder,
            context: ContextConfig::default(),
            gate: Arc::new(gate),
            build: Arc::new(build),
            cache_dir,
            build_fn: build_component,
            narration_fn: narration::check,
            meter: None,
            lease: None,
            published: Arc::default(),
            #[cfg(test)]
            hooks: PublishHooks::default(),
            #[cfg(test)]
            paid_host_compile: false,
        }
    }

    /// [`host_compile_refusal`] for B on `client` with this environment's build config (D74 a).
    fn refuses_host_compile(&self, client: &LlmClient) -> Option<String> {
        #[cfg(test)]
        let seam = self.paid_host_compile;
        #[cfg(not(test))]
        let seam = false;
        host_compile_refusal(client, &self.build, seam)
    }

    /// Records `source`'s component as published by this environment and registered (A3).
    fn record(&self, source: &str, digest: ComponentDigest) {
        lock(&self.published).insert(component_file_name(source), digest);
    }

    /// Tests only: [`Self::record`].
    #[cfg(test)]
    pub(crate) fn record_published(&self, source: &str, digest: ComponentDigest) {
        self.record(source, digest);
    }

    /// The same, building into `cache_dir`.
    pub(crate) fn in_dir(mut self, cache_dir: PathBuf) -> Self {
        self.cache_dir = cache_dir;
        self
    }

    /// The same, with `meter` checked around every run (D46 f); `build_fn` builds candidates.
    pub(crate) fn metered(mut self, meter: Option<Arc<PrimitiveMeter>>, build_fn: BuildFn) -> Self {
        self.meter = meter;
        self.build_fn = build_fn;
        self
    }

    /// The same, metered by a serve's `lease` (D67 d): its meter is checked around every run
    /// and the lease is held by the run itself; the build function is kept.
    pub(crate) fn with_lease(mut self, lease: Arc<ServeLease>) -> Self {
        self.meter = Some(lease.primitive());
        self.lease = Some(lease);
        self
    }

    /// The executor that runs the candidates and roots.
    pub(crate) fn executor(&self) -> &Arc<Executor> {
        &self.executor
    }

    /// The same, with `context` for each dispatch's `Context`.
    #[must_use]
    pub fn with_context_config(mut self, context: ContextConfig) -> Self {
        self.context = context;
        self
    }
}

/// Which check a [`Feedback`] entry comes from (D39 f).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Stage {
    /// The source gate (D30): one entry per `SourceError`.
    Gate,
    /// The cargo build: a failed build's capped log, a timeout or an oversized output.
    Build,
    /// Loading the component: a forbidden import or an oversized component (D28).
    Component,
    /// The static narration check (D38).
    Narration,
    /// The static precision check (D73, M5/14 P3): one entry per rounding site, at most
    /// [`precision::MAX_LISTED_SITES`], then one counting the rest.
    Precision,
    /// The dispatch: a guest `Err`, a trap or an exhausted limit (D29, D31).
    Run,
    /// What the run wrote: a missing planned output or no narration of its own.
    Outputs,
    /// The judge J's critiques of a fail verdict, verbatim (D41 d).
    Judge,
}

/// One problem of a candidate, for B's next request (D39 f). It reaches B only inside the
/// data section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Feedback {
    /// The check that found it.
    pub stage: Stage,
    /// What is wrong (host or guest text: untrusted).
    pub message: String,
}

pub(crate) fn feedback(stage: Stage, message: impl Into<String>) -> Feedback {
    Feedback {
        stage,
        message: message.into(),
    }
}

/// A candidate that passed every check of 03a and the judge J, and is registered (§2.2.1
/// Phase 5, D39, D41). Only
/// [`Builder::implement`] makes one:
///
/// ```compile_fail,E0639
/// fn copy(c: arc_build::Candidate) -> arc_build::Candidate {
///     arc_build::Candidate { ..c }
/// }
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Candidate {
    /// The planned function's id.
    pub function: String,
    /// B's source file (for a reused function, the original's).
    pub source: String,
    /// The library description of the function B reused, if it reused one (D41 c).
    pub reused: Option<String>,
    /// B's test inputs (helpers only; the root ran with the parameters).
    pub test_inputs: Option<Outputs>,
    /// The built component's path (a reused function's original component).
    pub component: PathBuf,
    /// The component's SHA-256.
    pub digest: ComponentDigest,
    /// The compiled component.
    pub module: Arc<CacheModule>,
    /// Candidates written for this function, this one included.
    pub iterations: u32,
    /// What it did when run, ready for `Judge::judge`.
    pub run: CandidateRun,
}

/// A fault of the host, not of B's code: it ends the loop and nothing goes to B (D39 d).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HostFault {
    /// Building or loading failed for a reason B's code did not cause.
    #[error(transparent)]
    Build(#[from] HostError),
    /// The dispatch failed for a reason B's code did not cause.
    #[error(transparent)]
    Exec(#[from] ExecError),
    /// Resolving a callee in the registry failed (embedding).
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// The narration check could not run.
    #[error(transparent)]
    Narration(#[from] NarrationError),
    /// The precision check could not run (D73).
    #[error(transparent)]
    Precision(#[from] PrecisionError),
    /// The dispatch `Context` could not be created.
    #[error(transparent)]
    Context(#[from] ContextError),
    /// A blocking host task panicked or was cancelled.
    #[error("a blocking host task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
    /// A candidate's build failed and a known-good probe source failed to build in the same
    /// environment too (D52 f): the environment, not B's source, is broken. Fail closed.
    #[error("the build environment is broken: a known-good probe build failed too: {probe}")]
    Environment {
        /// The candidate's build error (never shown to B).
        candidate: Box<HostError>,
        /// The probe's build error.
        probe: Box<HostError>,
    },
}

/// Why a run ended without a checked result (D46 f): a host fault, or a primitive call the
/// build cost cap refused during that run (it ends the build; never feedback), or a fixed
/// payload (the root's Phase 3 values in Phase 5) over the entry-payload limits: no candidate
/// can change it, so it is never feedback (D39 d).
#[derive(Debug)]
pub(crate) enum RunError {
    Host(HostFault),
    CostCap(CostCapError),
    FixedPayload(ExecError),
}

impl From<HostFault> for RunError {
    fn from(e: HostFault) -> Self {
        Self::Host(e)
    }
}

/// Why Phase 5 found no candidate for a function.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ImplementError {
    /// The analysis, transcript or function id is invalid; nothing was sent.
    #[error("phase 5 (implementation), function {function:?}: invalid input: {}", problems.join("; "))]
    InvalidInput {
        /// The function id.
        function: String,
        /// What is wrong.
        problems: Vec<String>,
    },
    /// A planned callee resolves to nothing in the registry; nothing was sent (callees are
    /// built first, bottom-up).
    #[error("phase 5 (implementation), function {function:?}: callee {callee:?} is not registered")]
    UnresolvedCallee {
        /// The function id.
        function: String,
        /// The callee's description.
        callee: String,
    },
    /// The planned description is already in the library; nothing was sent (D41 e: a plan's
    /// descriptions are built once).
    #[error(
        "phase 5 (implementation), function {function:?}: {description:?} is already registered"
    )]
    AlreadyRegistered {
        /// The function id.
        function: String,
        /// The planned description.
        description: String,
    },
    /// A J call failed, or J's verdict stayed invalid (D38 b); never a fail verdict (D41 d).
    #[error("function {function:?}: {source}")]
    Judge {
        /// The function id.
        function: String,
        /// The phase error (boxed: it is large).
        #[source]
        source: Box<PhaseError>,
    },
    /// The build budget refused a B or J call (D43 f); nothing was sent and nothing goes to
    /// B as feedback.
    #[error("function {function:?}: {phase}: {source}")]
    CostCap {
        /// The function id.
        function: String,
        /// Whose call was refused: [`Phase::Implementation`] (B) or [`Phase::Judge`].
        phase: Phase,
        /// The refusal (boxed: its `PricingError` would make every `ImplementError` large).
        #[source]
        source: Box<CostCapError>,
    },
    /// A B call failed, or B's reply stayed invalid (D37 rules).
    #[error("function {function:?}: {source}")]
    Builder {
        /// The function id.
        function: String,
        /// The phase error (boxed: it is large).
        #[source]
        source: Box<PhaseError>,
    },
    /// A host fault ended the loop.
    #[error("phase 5 (implementation), function {function:?}: host fault: {source}")]
    Host {
        /// The function id.
        function: String,
        /// The fault.
        #[source]
        source: HostFault,
    },
    /// Every candidate failed. The feedback is a field, not part of the message (it quotes
    /// guest and compiler text).
    #[error(
        "phase 5 (implementation), function {function:?}: still failing after {iterations} \
         candidates ({} feedback entries)",
        feedback.len()
    )]
    Exhausted {
        /// The function id.
        function: String,
        /// Candidates written.
        iterations: u32,
        /// The last candidate's feedback (capped, D39 f).
        feedback: Vec<Feedback>,
    },
}

/// B's Phase 5 reply (D39 a, D41 c): exactly one of `source` and `reuse`. Each field is
/// `None` when absent; a present value (even `null`) is checked.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceReply {
    #[serde(default, deserialize_with = "present")]
    source: Option<String>,
    /// The description of an offered reuse candidate.
    #[serde(default, deserialize_with = "present")]
    reuse: Option<String>,
    #[serde(default, deserialize_with = "present")]
    test_inputs: Option<Value>,
}

/// A field that is present: `null` is a `Value`, but not a string.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// A [`SourceReply`] that passed [`Target::check_reply`]: B's choice and what it runs on.
struct Checked<'h> {
    choice: Choice<'h>,
    inputs: Inputs,
}

/// A written source, or the offered reuse hit B named (D41 c).
enum Choice<'h> {
    Written(String),
    Reused(&'h ReuseHit),
}

/// Phase 5's free field (D44 f, D57 a): a helper's `test_inputs` hold any JSON, so the
/// positional check skips it.
pub(crate) const FREE_FIELD: &str = "test_inputs";

/// The payload (D39 b): the planned root's Phase 3 values, or a helper's `test_inputs`.
#[derive(Clone)]
enum Inputs {
    Phase3(Outputs),
    Test(Outputs),
}

impl Inputs {
    /// B's `test_inputs` (none for the root).
    fn test(&self) -> Option<&Outputs> {
        match self {
            Self::Phase3(_) => None,
            Self::Test(inputs) => Some(inputs),
        }
    }
}

/// A candidate's component: its path in the cache directory, its module, the digest of the
/// bytes it was compiled from (D45 e) and, for one built by this candidate, those bytes, which
/// are published only if the candidate is accepted (D60 d).
struct Component {
    path: PathBuf,
    module: Arc<CacheModule>,
    digest: ComponentDigest,
    unpublished: Option<Vec<u8>>,
}

/// A candidate that passed 03a's checks: its component and run (D39 c).
type Accepted = (Component, CandidateRun);

/// What one candidate is checked with: the host, the callees' registry, the config and the
/// build budget that counts its build (D52 e).
struct Checks<'a>(
    &'a HostEnv,
    &'a Arc<FunctionRegistry>,
    &'a BuilderConfig,
    &'a BuildBudget,
);

/// One Phase 5 try (D66): recorded as entered and `interrupted` until its outcome is set; when
/// dropped (its outcome known, or its future dropped) the outcome is recorded in the build
/// summary and the per-try event is emitted (fields `try` and `outcome` only, D66 A9).
struct Try<'a> {
    builder: &'a Builder,
    iteration: u32,
    outcome: TryOutcome,
}

impl<'a> Try<'a> {
    fn new(builder: &'a Builder, iteration: u32) -> Self {
        builder.note(Recorder::try_started);
        Self {
            builder,
            iteration,
            outcome: TryOutcome::Interrupted,
        }
    }

    /// `e` (B's reply failed), recording a `refused` try when it is B's own failure.
    fn refused(&mut self, e: ImplementError) -> ImplementError {
        if let ImplementError::Builder { source, .. } = &e
            && summary::refused(source)
        {
            self.outcome = TryOutcome::Refused;
        }
        e
    }

    /// `e` (the candidate's run ended without a checked result), recording a `run` try for the
    /// fixed payload over the entry limits (the `Exhausted` it maps to).
    fn fixed_payload(&mut self, e: ImplementError) -> ImplementError {
        if matches!(e, ImplementError::Exhausted { .. }) {
            self.outcome = TryOutcome::Run;
        }
        e
    }
}

impl Drop for Try<'_> {
    fn drop(&mut self) {
        let outcome = self.outcome;
        self.builder.note(|r| r.try_ended(outcome));
        tracing::info!(
            "try" = self.iteration,
            outcome = outcome.name(),
            "try ended"
        );
    }
}

/// The function being implemented, with its place in the plan.
struct Target<'a> {
    analysis: &'a Analysis,
    transcript: &'a str,
    function: &'a PlannedFunction,
    root: bool,
}

impl Builder {
    /// §2.2.1 Phase 5 for the planned function `function_id` of a validated `analysis`
    /// (D39, D41): B sees the closest functions already in `library` and writes (or reuses)
    /// candidates until one builds, passes the narration check, runs, writes its planned
    /// outputs with narration of its own and is passed by `judge`, at most
    /// [`BuilderConfig::max_function_iterations`] candidates; that one is registered in
    /// `library` under its planned description. The root's run must also store nothing but
    /// its one planned output, and that answer must pass serve's answer rule against Phase 3's
    /// answer contract, before J sees it ([`root_run_feedback`]; M5/13 A6, A1, D72 a).
    /// `transcript` is S's visible solution (D20).
    /// Before any B call: a paid B needs `env`'s build config to build in a checked container
    /// (D74 a, D60; [`ImplementError::InvalidInput`] otherwise), `analysis` must pass the
    /// parameter, plan and contracts checks
    /// ([`validate::contracts`], so the answer contract is one a candidate can fit; D72 a),
    /// `judge` must share this builder's budget, the planned description
    /// must not be registered yet, every planned callee must resolve exactly, the registry's
    /// threshold must be the executor's, and for the root, J's reference (Phase 1's expected
    /// output, D41 d) must pass the judge's caps.
    ///
    /// A failed registration (an embedding error) is a host fault after the paid B and J
    /// calls; the library is then unchanged and still usable. On cancellation see the module
    /// docs.
    pub async fn implement(
        &self,
        analysis: &Analysis,
        transcript: &str,
        function_id: &str,
        env: &HostEnv,
        judge: &Judge,
        library: &mut FunctionLibrary,
    ) -> Result<Candidate, ImplementError> {
        let invalid = |problem: String| ImplementError::InvalidInput {
            function: function_id.to_owned(),
            problems: vec![problem],
        };
        // D74 a: a paid B's source never compiles on the host (D60), refused before anything.
        if let Some(problem) = env.refuses_host_compile(self.client()) {
            return Err(invalid(problem));
        }
        let target = self.target(analysis, transcript, function_id)?;
        if !Arc::ptr_eq(self.budget(), judge.budget()) {
            let problem = "the judge must share the builder's build budget".to_owned();
            return Err(invalid(problem));
        }
        // The root is judged against Phase 1's expected output, helpers against the transcript
        // alone (D41 d, D57 k); J's caps are checked now, so J never refuses it after a paid call.
        // Only the root's run says whether the question asks for a precision (D73, P5).
        let template = &analysis.parameters.template;
        let reference = Reference {
            transcript: transcript.to_owned(),
            expected_answer: (target.root).then(|| analysis.isolation.expected_output.clone()),
            states_precision: target.root && precision::states_precision(template),
            root: target.root,
        };
        judge
            .check_reference(&reference)
            .map_err(|e| invalid(e.to_string()))?;
        let cfg = self.config();
        let function = || function_id.to_owned();
        let host = |source| ImplementError::Host {
            function: function(),
            source,
        };
        let description = &target.function.description;
        target.check_callees(env, library).await?;
        let mut cleanup = Cleanup {
            built: Vec::new(),
            keep: library.components().collect(),
        };
        let k = cfg.reuse_candidates;
        let hits = library.search(description, k).await.map_err(host)?;
        let (shown, dropped) = bound_hits(&hits, cfg.max_reuse_bytes);
        let offered = &hits[..shown.len()];
        let mut last: Option<Checked<'_>> = None;
        let mut problems = Vec::new();
        // The same bytes for every function and try of this build (D70 c).
        let system = prompts::implement_system(cfg.branches_per_narration);
        for iteration in 1..=cfg.max_function_iterations {
            let previous = last
                .as_ref()
                .map(|p| bounded_previous(p, cfg.max_reply_bytes));
            let data = target.data(previous.as_ref(), &problems, (&shown, dropped));
            let (client, budget) = (self.client(), self.budget());
            let asker = Asker::new(client, cfg, budget, Role::Builder, Phase::Implementation)
                .with_free_field(FREE_FIELD)
                .caching(Caching::System);
            let check = |r| target.check_reply(r, offered);
            let mut this = Try::new(self, iteration);
            let reply = (asker.ask(system.clone(), &data, check))
                .await
                .map_err(|e| this.refused(phase_error(function(), e, false)))?;
            let checks = Checks(env, library.registry(), cfg, self.budget());
            let outcome = (target.try_candidate(&reply, &checks).await)
                .map_err(|e| this.fixed_payload(run_error(function(), e, iteration)))?;
            let outcome = outcome.and_then(|accepted| target.judgeable(accepted));
            let found = match outcome {
                Ok((built, run)) => {
                    let verdict = (judge.judge(&run, &reference).await)
                        .map_err(|e| phase_error(function(), e, true))?;
                    match verdict {
                        Verdict::Pass => {
                            let accepted = (built, run);
                            let candidate = target.accept(
                                env,
                                reply,
                                accepted,
                                iteration,
                                library,
                                &mut cleanup,
                            );
                            let candidate = candidate.await.map_err(host)?;
                            this.outcome = TryOutcome::Accepted;
                            return Ok(candidate);
                        }
                        Verdict::Fail { critiques, .. } => critiques
                            .into_iter()
                            .map(|c| feedback(Stage::Judge, c))
                            .collect(),
                    }
                }
                Err(found) => found,
            };
            this.outcome =
                (found.first()).map_or(TryOutcome::Run, |f| TryOutcome::of_stage(f.stage));
            problems = cap_feedback(found, cfg.max_feedback_bytes);
            last = Some(reply);
        }
        Err(ImplementError::Exhausted {
            function: function(),
            iterations: cfg.max_function_iterations,
            feedback: problems,
        })
    }

    /// The target, after re-validating the analysis and the transcript.
    fn target<'a>(
        &self,
        analysis: &'a Analysis,
        transcript: &'a str,
        function_id: &str,
    ) -> Result<Target<'a>, ImplementError> {
        let cfg = self.config();
        let mut problems = validate::isolation(&analysis.isolation, cfg);
        let (input, params) = (&analysis.isolation.input, &analysis.parameters);
        problems.extend(validate::parameters_for(params, input, cfg));
        problems.extend(validate::plan(&analysis.plan, params, cfg));
        // The root's answer is checked against Phase 3's answer contract (A1, D72 a): a
        // contract no candidate can fit is a caller error, before any B call.
        let isolation = &analysis.isolation;
        problems.extend(validate::contracts(&analysis.contracts, params, isolation));
        if let Err(e) = check_len(
            Phase::Implementation,
            "transcript",
            transcript,
            cfg.max_transcript_bytes,
        ) {
            problems.push(e.to_string());
        }
        let function = analysis.plan.functions.iter().find(|f| f.id == function_id);
        if function.is_none() {
            problems.push(format!(
                "no planned function {}",
                validate::quote(function_id)
            ));
        }
        match function {
            Some(function) if problems.is_empty() => Ok(Target {
                analysis,
                transcript,
                function,
                root: analysis.plan.root == function.id,
            }),
            _ => Err(ImplementError::InvalidInput {
                function: function_id.to_owned(),
                problems,
            }),
        }
    }
}

impl Target<'_> {
    /// Whether the precision check skips this function (D73, M5/14 P4): only the root, and
    /// only when the template states a precision or the answer contract's kind is `integer`.
    fn precision_exempt(&self) -> bool {
        let template = &self.analysis.parameters.template;
        self.root && precision::root_exempt(template, &self.analysis.contracts.answer)
    }

    /// The precision check (D73, M5/14 P3) of `source` as `precision` feedback entries (empty:
    /// it passes), run on a blocking thread.
    async fn precision_feedback(
        &self,
        source: &str,
        checks: &Checks<'_>,
    ) -> Result<Vec<Feedback>, RunError> {
        let Checks(_, _, cfg, _) = *checks;
        let (source, cfg) = (source.to_owned(), cfg.clone());
        let check = move || precision::check(&source, &cfg);
        let problems = blocking(check).await?.map_err(HostFault::from)?;
        Ok(problems
            .into_iter()
            .map(|m| feedback(Stage::Precision, m))
            .collect())
    }

    /// A6 and A1 (D72 a): a root run that stored other outputs than its planned one, or whose
    /// answer serve would refuse, is fed back ([`root_run_feedback`]), never judged; a
    /// helper's run goes to J as before.
    fn judgeable(&self, (built, run): Accepted) -> Result<Accepted, Vec<Feedback>> {
        let problems = if self.root {
            root_run_feedback(self.function, Some(&self.analysis.contracts.answer), &run)
        } else {
            Vec::new()
        };
        if problems.is_empty() {
            Ok((built, run))
        } else {
            Err(problems)
        }
    }

    /// The candidate J passed (D41 e, D60 d A2): its component published at acceptance only,
    /// never replacing, then registered and, if this call created it, recorded for reuse (A3:
    /// only components this environment created; a library hit's component may live elsewhere).
    async fn accept(
        &self,
        env: &HostEnv,
        reply: Checked<'_>,
        (built, run): Accepted,
        iterations: u32,
        library: &mut FunctionLibrary,
        cleanup: &mut Cleanup,
    ) -> Result<Candidate, HostFault> {
        let (source, reused) = match reply.choice {
            Choice::Written(source) => (source, None),
            Choice::Reused(hit) => (hit.entry.source.clone(), Some(hit.description.clone())),
        };
        // Published here (`None`: reused, already recorded); a component this call created
        // is the D43 h cleanup's until it is registered.
        let created = match built.unpublished {
            Some(bytes) => publish(env, &source, bytes).await?,
            None => false,
        };
        if created {
            cleanup.built.push(built.path.clone());
        }
        let candidate = Candidate {
            function: self.function.id.clone(),
            digest: built.digest,
            test_inputs: reply.inputs.test().cloned(),
            source,
            reused,
            component: built.path,
            module: built.module,
            iterations,
            run,
        };
        self.register(&candidate, library).await?;
        cleanup.keep.insert(candidate.component.clone());
        if created {
            env.record(&candidate.source, candidate.digest);
        }
        Ok(candidate)
    }

    /// Registers the accepted `candidate` under exactly its planned description, with its
    /// source and planned I/O (D41 e).
    async fn register(
        &self,
        candidate: &Candidate,
        library: &mut FunctionLibrary,
    ) -> Result<(), HostFault> {
        let entry = LibraryEntry {
            source: candidate.source.clone(),
            inputs: self.function.inputs.clone(),
            outputs: self.function.outputs.clone(),
            component: candidate.component.clone(),
            digest: candidate.digest,
        };
        let (description, module) = (&self.function.description, &candidate.module);
        library
            .register(description.clone(), Arc::clone(module), entry)
            .await
    }

    /// The planned callees, in plan order.
    fn callees(&self) -> impl Iterator<Item = &PlannedFunction> {
        let calls = &self.function.calls;
        self.analysis
            .plan
            .functions
            .iter()
            .filter(move |f| calls.contains(&f.id))
    }

    /// Caller errors found before any B call (no candidate could fix them): the planned
    /// description is already in the library (D41 e), the registry's threshold differs from
    /// the executor's, or a planned callee is not registered under exactly its planned
    /// description (the first such callee is reported).
    async fn check_callees(
        &self,
        env: &HostEnv,
        library: &FunctionLibrary,
    ) -> Result<(), ImplementError> {
        let function = self.function.id.clone();
        let host = |source| ImplementError::Host {
            function: function.clone(),
            source,
        };
        let description = &self.function.description;
        if library.entry(description).is_some() {
            return Err(ImplementError::AlreadyRegistered {
                function: function.clone(),
                description: description.clone(),
            });
        }
        let registry = library.registry();
        let threshold = env.executor.config().do_min_score;
        #[allow(
            clippy::float_cmp,
            reason = "the executor's own check is exact equality"
        )]
        if registry.min_score() != threshold {
            return Err(host(ExecError::RegistryThreshold.into()));
        }
        let callees: Vec<String> = self.callees().map(|f| f.description.clone()).collect();
        let registry = Arc::clone(registry);
        let missing = blocking(move || {
            for callee in callees {
                // Registered under exactly its planned description, not just something close.
                match registry.resolve(&callee)? {
                    Some(hit) if hit.description == callee => {}
                    _ => return Ok(Some(callee)),
                }
            }
            Ok::<_, HostFault>(None)
        })
        .await
        .and_then(|r| r)
        .map_err(host)?;
        match missing {
            Some(callee) => Err(ImplementError::UnresolvedCallee {
                function: function.clone(),
                callee,
            }),
            None => Ok(()),
        }
    }

    /// B's data section (D39 e, D41 b): the function, its callees, the transcript, the
    /// template and parameters, the previous candidate (already bounded) and its feedback,
    /// and the shown reuse candidates with the dropped count. For the root only, Phase 3's
    /// answer contract (`answer_contract`: kind, shape, bounds; §2.2.1 Phase 5, M5/13 B5,
    /// D72 b), the rule 13a's A1 checks its answer against; helpers get none, since serve
    /// returns only the root's output.
    fn data(
        &self,
        previous: Option<&Value>,
        problems: &[Feedback],
        (reuse, dropped): (&[Value], usize),
    ) -> Value {
        let spec = |f: &PlannedFunction| json!({"description": f.description, "inputs": f.inputs, "outputs": f.outputs});
        let mut function = spec(self.function);
        function["root"] = json!(self.root);
        let callees: Vec<Value> = self.callees().map(spec).collect();
        let mut data = json!({
            "function": function,
            "callees": callees,
            "transcript": self.transcript,
            "template": self.analysis.parameters.template,
            "parameters": self.analysis.parameters.parameters,
            "previous": previous,
            "feedback": problems,
            "reuse_candidates": reuse,
            "reuse_dropped": dropped,
        });
        if self.root {
            data["answer_contract"] = json!(self.analysis.contracts.answer);
        }
        data
    }

    /// D39 (a), D41 (c): a non-blank source or the description of one of the `offered` reuse
    /// candidates, not both; `test_inputs` absent for the root, and for any other function
    /// present with exactly its planned input descriptions. Else every problem, in that order.
    fn check_reply<'h>(
        &self,
        reply: SourceReply,
        offered: &'h [ReuseHit],
    ) -> Result<Checked<'h>, Vec<String>> {
        let choice = match (reply.source, reply.reuse) {
            (Some(_), Some(_)) => Err("give either source or reuse, not both".to_owned()),
            (None, None) => Err(
                "give source (the whole Rust file) or reuse (an offered function's description)"
                    .to_owned(),
            ),
            (Some(source), None) if source.trim().is_empty() => Err("source is empty".to_owned()),
            (Some(source), None) => Ok(Choice::Written(source)),
            (None, Some(_)) if offered.is_empty() => {
                Err("no existing function was offered: write source".to_owned())
            }
            (None, Some(d)) => (offered.iter().find(|h| h.description == d))
                .map(Choice::Reused)
                .ok_or_else(|| {
                    let d = validate::quote(&d);
                    format!("reuse {d} is not one of the offered functions")
                }),
        };
        let mut problems: Vec<String> = choice.as_ref().err().cloned().into_iter().collect();
        let inputs = match (reply.test_inputs, self.root) {
            (Some(_), true) => Err("the root function runs with the parameters: omit test_inputs"),
            (None, false) => {
                Err("test_inputs is missing: give the value of each input description")
            }
            (Some(Value::Object(given)), false) => {
                let inputs = &self.function.inputs;
                for input in inputs.iter().filter(|i| !given.contains_key(*i)) {
                    let input = validate::quote(input);
                    problems.push(format!("test_inputs has no value for the input {input}"));
                }
                for key in given.keys().filter(|k| !inputs.contains(k)) {
                    let key = validate::quote(key);
                    problems.push(format!("test_inputs has {key}, which is not an input"));
                }
                Ok(Inputs::Test(given))
            }
            (Some(_), false) => Err("test_inputs must be an object: input description -> value"),
            (None, true) => Ok(Inputs::Phase3(
                (self.analysis.parameters.parameters.iter())
                    .map(|p| (p.description.clone(), p.value.clone()))
                    .collect(),
            )),
        };
        problems.extend(inputs.as_ref().err().map(|p| (*p).to_owned()));
        match (choice, inputs) {
            (Ok(choice), Ok(inputs)) if problems.is_empty() => Ok(Checked { choice, inputs }),
            _ => Err(problems),
        }
    }

    /// One candidate (D39 c, D41 c): a written one is built and goes through every check
    /// first, a reused one is taken as it is; either is then dispatched with the payload (D39
    /// b: the Phase 3 values for the root, else B's `test_inputs`) and what it wrote checked.
    async fn try_candidate(
        &self,
        reply: &Checked<'_>,
        checks: &Checks<'_>,
    ) -> Result<Result<Accepted, Vec<Feedback>>, RunError> {
        let component = match &reply.choice {
            Choice::Written(source) => match (self.build(source, checks))
                .instrument(tracing::debug_span!("candidate_build"))
                .await?
            {
                Ok(built) => built,
                Err(found) => return Ok(Err(found)),
            },
            Choice::Reused(h) => {
                // A library entry may have been an exempt root (D73, P4): reused as anything
                // but an exempt root, its source is held to the precision check again.
                if !self.precision_exempt() {
                    let found = self.precision_feedback(&h.entry.source, checks).await?;
                    if !found.is_empty() {
                        return Ok(Err(found));
                    }
                }
                Component {
                    path: h.entry.component.clone(),
                    module: Arc::clone(&h.module),
                    digest: h.entry.digest,
                    unpublished: None,
                }
            }
        };
        let (Inputs::Phase3(payload) | Inputs::Test(payload)) = reply.inputs.clone();
        let Checks(env, registry, ..) = *checks;
        let module = &component.module;
        let run = run_function(self.function, module, payload, env, registry, self.root);
        let run = run.instrument(tracing::debug_span!("run")).await?;
        Ok(run.map(|run| (component, run)))
    }

    /// Builds a written candidate through every check (D39 c): `Ok(Err(feedback))` when B's
    /// code failed one, `Err` on a host fault, a broken build environment (D52 f), a refused
    /// build (the build cap, D52 e: counted before the build starts) or a cancelled config. A
    /// source byte-identical to one whose component this environment published is not built
    /// (A3, D60 d): that file is read and must still hold the recorded digest, then compiled;
    /// any fault with it is the host's, never feedback. A build is cancelled with its config
    /// or if this future is dropped (B2).
    async fn build(
        &self,
        written: &str,
        checks: &Checks<'_>,
    ) -> Result<Result<Component, Vec<Feedback>>, RunError> {
        let Checks(env, _, cfg, budget) = *checks;
        let recorded = lock(&env.published)
            .get(&component_file_name(written))
            .copied();
        let reused = recorded.is_some();
        let built = if let Some(digest) = recorded {
            Ok(reuse_published(env, written, digest).await?)
        } else {
            if env.build.is_cancelled() {
                return Err(HostFault::Build(HostError::BuildCancelled).into());
            }
            let cap = |c| RunError::CostCap(CostCapError::Pipeline(c));
            budget.start_build().map_err(cap)?;
            let (config, cancel) = env.build.for_one_build();
            let _stop = CancelOnDrop(cancel);
            let (source, gate, dir, build_fn) = (
                written.to_owned(),
                Arc::clone(&env.gate),
                env.cache_dir.clone(),
                env.build_fn,
            );
            // The source gate runs once, inside the build (on this blocking thread).
            blocking(move || build_fn(&source, &gate, &dir, &config)).await?
        };
        let source = written.to_owned();
        let (narration_cfg, check) = (cfg.clone(), env.narration_fn);
        let narration =
            (blocking(move || check(&source, &narration_cfg)).await?).map_err(HostFault::from)?;
        // Narration problems first, so the feedback cap never drops them behind many gate
        // errors (D39 c: both are reported in the same iteration).
        let mut found: Vec<Feedback> = narration
            .into_iter()
            .map(|m| feedback(Stage::Narration, m))
            .collect();
        // Then the precision problems (D73, M5/14 P3), unless this is an exempt root (P4).
        if !self.precision_exempt() {
            found.extend(self.precision_feedback(written, checks).await?);
        }
        let built = match built {
            Ok(built) => Some(built),
            Err(e @ (HostError::GuestBuild(_) | HostError::BuildTimeout { .. })) => {
                // Fed back only if the environment still builds a known-good source.
                if let Some(probe) = probe_environment(env).await? {
                    let (candidate, probe) = (Box::new(e), Box::new(probe));
                    return Err(HostFault::Environment { candidate, probe }.into());
                }
                found.extend(host_feedback(e)?);
                None
            }
            Err(e) => {
                found.extend(host_feedback(e)?);
                None
            }
        };
        let Some(BuiltComponent {
            path,
            bytes,
            digest,
        }) = built.filter(|_| found.is_empty())
        else {
            return Ok(Err(found));
        };

        // The bytes the build (or the read) digested, never the file again (D45 e); compiled
        // under the D60 c watchdog.
        let exec = Arc::clone(&env.executor);
        let compiled = blocking(move || {
            CacheModule::compile(exec.engine(), &bytes).map(|module| (module, bytes))
        })
        .instrument(tracing::debug_span!("compile"))
        .await?;
        let (module, bytes) = match compiled {
            Ok(compiled) => compiled,
            // A published file that does not compile is not B's code (A3).
            Err(e) if reused => return Err(HostFault::Build(e).into()),
            Err(e) => return Ok(Err(host_feedback(e)?)),
        };
        Ok(Ok(Component {
            path,
            module: Arc::new(module),
            digest,
            unpublished: (!reused).then_some(bytes),
        }))
    }
}

/// Runs `module` as the planned `function` on `payload` in a fresh `Context` over the env's
/// embedder, with `registry` and the env's executor, and checks what it wrote (D39 c): every
/// planned output stored under exactly its description, at least one depth-0 narration line.
/// `Ok(Err(feedback))` when the function's code failed a check, `Err` on a host fault or when
/// the build cap refused a primitive call of this run (D46 f; checked first, whatever the run
/// returned). Shared by Phase 5 and root validation (D44 c). With `fixed_payload` (the root in
/// Phase 5, whose payload is the Phase 3 values), a payload over the host's entry limits is
/// [`RunError::FixedPayload`], not feedback.
pub(crate) async fn run_function(
    function: &PlannedFunction,
    module: &Arc<CacheModule>,
    payload: Outputs,
    env: &HostEnv,
    registry: &Arc<FunctionRegistry>,
    fixed_payload: bool,
) -> Result<Result<CandidateRun, Vec<Feedback>>, RunError> {
    match invoke_checked(function, module, payload, env, registry).await? {
        Ok(run) => Ok(Ok(run)),
        Err(RunFailure::Checks(found)) => Ok(Err(found)),
        Err(RunFailure::Exec(e @ ExecError::EntryPayload { .. })) if fixed_payload => {
            Err(RunError::FixedPayload(e))
        }
        Err(RunFailure::Exec(e)) => Ok(Err(vec![run_feedback(e)?])),
    }
}

/// One refusal of a root run (D72 a) in two parts: the host's own `text` (rule, contract,
/// counts) and the quoted, B-controlled `excerpts` (output names, the value), so a combined
/// message keeps every host text ahead of every excerpt and the feedback cap (D39 f) cuts only
/// excerpts (Codex pre-ready #4, r2 Codex #2).
struct Refusal {
    text: String,
    excerpts: String,
}

impl Refusal {
    #[cfg(test)]
    fn feedback(self) -> Feedback {
        feedback(Stage::Outputs, format!("{}; {}", self.text, self.excerpts))
    }
}

/// [`answer_refusal`] as one feedback entry (tests).
#[cfg(test)]
pub(crate) fn answer_feedback(
    function: &PlannedFunction,
    contract: &Contract,
    run: &CandidateRun,
) -> Option<Feedback> {
    answer_refusal(function, contract, run).map(Refusal::feedback)
}

/// The root's answer on the seed values (§2.2.1 Phase 5 and root validation's Stage 1; M5/13
/// A1/A2, D72 a): its single planned output in `run`, checked with serve's answer rule
/// ([`validate::contract::check_answer`]: size cap, kind, shape, bounds) against Phase 3's
/// answer `contract`. `None` when it fits; else a [`Refusal`] naming the contract and the rule,
/// then the output and the value (quoted, cut and escaped by
/// [`validate::quote`]). A root that does not list exactly one output (refused by
/// [`validate::plan`] before) fails closed.
fn answer_refusal(
    function: &PlannedFunction,
    contract: &Contract,
    run: &CandidateRun,
) -> Option<Refusal> {
    let [output] = function.outputs.as_slice() else {
        let n = function.outputs.len();
        return Some(Refusal {
            text: format!("the root lists {n} outputs"),
            excerpts: "the root stores exactly one output, the final answer".into(),
        });
    };
    let answer = run.outputs.get(output).unwrap_or(&Value::Null);
    let violation = validate::contract::check_answer(contract, answer)?;
    let bound = |b: &Option<serde_json::Number>| {
        b.as_ref()
            .map_or("none".into(), serde_json::Number::to_string)
    };
    let text = format!(
        "the root's answer is outside the answer contract (kind {}, shape {}, min {}, max {}): \
         {violation}",
        contract.kind.name(),
        contract.shape.name(),
        bound(&contract.min),
        bound(&contract.max),
    );
    let excerpts = format!(
        "the answer is the output {}, value {}",
        validate::quote(output),
        validate::quote(&answer.to_string()),
    );
    Some(Refusal { text, excerpts })
}

/// Most extra output names `other_outputs_refusal` lists; the rest are counted.
const MAX_LISTED_OUTPUTS: usize = 4;

/// [`other_outputs_refusal`] as one feedback entry (tests).
#[cfg(test)]
pub(crate) fn other_outputs_feedback(
    function: &PlannedFunction,
    run: &CandidateRun,
) -> Option<Feedback> {
    other_outputs_refusal(function, run).map(Refusal::feedback)
}

/// The root's stored outputs (§2.2.1 Phase 5 and both root validation stages; M5/13 A6,
/// D72 a): a judged root run must store exactly its planned outputs (one, after A3), since J
/// judges every stored output while serve returns only the planned one, so an intermediate
/// stored under the planned name and the answer under another would pass J and serve the
/// intermediate. `None` when `run` stored nothing else ([`invoke_checked`] already refuses a
/// missing planned output); else a [`Refusal`] with the count of the other outputs, then the
/// planned output and up to [`MAX_LISTED_OUTPUTS`] of the others' names
/// (quoted, cut and escaped by [`validate::quote`]).
fn other_outputs_refusal(function: &PlannedFunction, run: &CandidateRun) -> Option<Refusal> {
    let stored = run.outputs.as_object()?;
    let other: Vec<&String> = (stored.keys())
        .filter(|k| !function.outputs.contains(k))
        .collect();
    if other.is_empty() {
        return None;
    }
    let planned: Vec<String> = (function.outputs.iter())
        .map(|o| validate::quote(o))
        .collect();
    let mut names: Vec<String> = (other.iter().take(MAX_LISTED_OUTPUTS))
        .map(|o| validate::quote(o))
        .collect();
    if other.len() > MAX_LISTED_OUTPUTS {
        names.push(format!("and {} more", other.len() - MAX_LISTED_OUTPUTS));
    }
    let n = other.len();
    let text = format!(
        "the root stored {n} {} besides its planned output: the root stores exactly one \
         output, the final answer, and nothing else",
        if n == 1 { "output" } else { "outputs" },
    );
    let excerpts = format!(
        "the planned output is {}; the others are {}",
        planned.join(", "),
        names.join(", "),
    );
    Some(Refusal { text, excerpts })
}

/// What a judged root run stored, refused before J (D72 a): other outputs than the planned
/// one ([`other_outputs_refusal`], A6) and, with the answer `contract` (Phase 5 and root
/// validation's Stage 1: the seed values), an answer serve would refuse ([`answer_refusal`],
/// A1/A2). At most one entry: both refusals' host texts first, then their excerpts, so the
/// feedback cap keeps the contract and the count (r2 Codex #2). Empty when J may judge the
/// run.
pub(crate) fn root_run_feedback(
    function: &PlannedFunction,
    contract: Option<&Contract>,
    run: &CandidateRun,
) -> Vec<Feedback> {
    let answer = contract.and_then(|c| answer_refusal(function, c, run));
    let refusals: Vec<Refusal> = (answer.into_iter())
        .chain(other_outputs_refusal(function, run))
        .collect();
    if refusals.is_empty() {
        return Vec::new();
    }
    let texts: Vec<&str> = refusals.iter().map(|r| r.text.as_str()).collect();
    let excerpts: Vec<&str> = refusals.iter().map(|r| r.excerpts.as_str()).collect();
    let m = format!("{}; {}", texts.join("; "), excerpts.join("; "));
    vec![feedback(Stage::Outputs, m)]
}

/// Why a run of [`invoke_checked`] has no checked result, before any classification: the
/// dispatch's own error, or Phase 5's output checks (D39 c). Phase 5 turns both into feedback
/// ([`run_function`]); a serve tells a guest's failure from a host fault (D67 d).
#[derive(Debug)]
pub(crate) enum RunFailure {
    /// The dispatch failed.
    Exec(ExecError),
    /// The run finished but failed a check of what it wrote.
    Checks(Vec<Feedback>),
}

/// [`run_function`]'s dispatch and checks, with the dispatch error unclassified.
pub(crate) async fn invoke_checked(
    function: &PlannedFunction,
    module: &Arc<CacheModule>,
    payload: Outputs,
    env: &HostEnv,
    registry: &Arc<FunctionRegistry>,
) -> Result<Result<CandidateRun, RunFailure>, RunError> {
    let refused = || env.meter.as_ref().and_then(|m| m.take_refusal());
    // A refusal is scoped to the run that made it.
    refused();
    let (exec, registry, embedder, context) = (
        Arc::clone(&env.executor),
        Arc::clone(registry),
        Arc::clone(&env.embedder),
        env.context,
    );
    let (dispatched, inputs) = (Arc::clone(module), payload.clone());
    let description = function.description.clone();
    let lease = env.lease.clone();
    let invoked = blocking(move || {
        let mut ctx = Context::new(embedder, context)?;
        let invoked = exec.invoke_named(&mut ctx, &registry, &dispatched, &inputs, &description);
        // Held until the guest run ends, even if the awaiting future is dropped (D67 d).
        drop(lease);
        Ok::<_, HostFault>(invoked)
    })
    .await??;
    if let Some(e) = refused() {
        return Err(RunError::CostCap(e));
    }
    let invocation = match invoked {
        Ok(invocation) => invocation,
        Err(e) => return Ok(Err(RunFailure::Exec(e))),
    };

    let mut found: Vec<Feedback> = function
        .outputs
        .iter()
        .filter(|o| !invocation.outputs.contains_key(*o))
        .map(|o| {
            let o = validate::quote(o);
            feedback(
                Stage::Outputs,
                format!("the run did not store the output {o}"),
            )
        })
        .collect();
    if !invocation.narration.iter().any(|n| n.depth == 0) {
        found.push(feedback(
            Stage::Outputs,
            "the run narrated nothing itself (callees' narration does not count)",
        ));
    }
    if !found.is_empty() {
        return Ok(Err(RunFailure::Checks(found)));
    }
    Ok(Ok(CandidateRun {
        description: function.description.clone(),
        inputs: Value::Object(payload),
        outputs: Value::Object(invocation.outputs),
        narration: invocation.narration.into_iter().map(|n| n.text).collect(),
    }))
}

/// Maps a [`RunError`] of a Phase 5 candidate: a refused primitive is a cost-cap error (D46 f),
/// a refused build a pipeline-cap one (D52 e). The root's Phase 3 values over the entry limits
/// end the loop at once as `Exhausted` after `iterations` candidates (no candidate can fix
/// them; the driver's retry re-plans, D39 d, D52 h).
fn run_error(function: String, e: RunError, iterations: u32) -> ImplementError {
    match e {
        RunError::FixedPayload(e) => ImplementError::Exhausted {
            function,
            iterations,
            feedback: vec![feedback(Stage::Run, e.to_string())],
        },
        RunError::Host(source) => ImplementError::Host { function, source },
        RunError::CostCap(source) => ImplementError::CostCap {
            function,
            phase: match source {
                CostCapError::Pipeline(_) => Phase::Implementation,
                _ => Phase::Primitive { stage: None },
            },
            source: Box::new(source),
        },
    }
}

/// The environment probe's source (D52 f): host-owned, passes the D30 gate, and is built with
/// the template's dependencies like every candidate.
pub(crate) const PROBE_RS: &str = r#"// arc-build environment probe (D52 f)
use arc_guest::{narrate, store};

pub fn run() -> Result<(), String> {
    narrate("environment probe").map_err(|e| e.to_string())?;
    store("environment probe", &serde_json::json!(true)).map_err(|e| e.to_string())
}
"#;

/// Builds [`PROBE_RS`] in `env`'s build environment (D52 f; it publishes nothing, D60 d, and is
/// cancelled if this future is dropped): the same build function,
/// toolchain, work directory (cargo home, registry) and target root as the candidates, but the
/// default D30 gate (the probe is trusted host source; a caller's stricter gate restricts B's
/// code, not it), a fresh per-source target, and a private (`0700`) temporary directory
/// removed afterwards (never the cache directory, so no cleanup or sweep can confuse it with a
/// candidate's). `Some(error)` when it does not build: the environment is broken. Not counted
/// against the build cap; at most one per failed candidate build.
async fn probe_environment(env: &HostEnv) -> Result<Option<HostError>, HostFault> {
    let build_fn = env.build_fn;
    if env.build.is_cancelled() {
        return Err(HostFault::Build(HostError::BuildCancelled));
    }
    let (mut config, cancel) = env.build.for_one_build();
    let _stop = CancelOnDrop(cancel);
    config.target_per_source = true;
    blocking(move || {
        let gate = SourceGate::default();
        let mut dir = tempfile::Builder::new();
        dir.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let dir = dir.prefix("arc-probe-").tempdir();
        let dir = dir.map_err(|source| HostError::Io {
            path: std::env::temp_dir(),
            source,
        })?;
        build_fn(PROBE_RS, &gate, dir.path(), &config).map(drop)
    })
    .await
    .map(Result::err)
}

/// Maps a B or J (`judge`) [`PhaseError`]: a build-budget refusal is its own error (D43 f).
fn phase_error(function: String, e: PhaseError, judge: bool) -> ImplementError {
    let source = Box::new(match e {
        PhaseError::CostCap { phase, source } => {
            let source = Box::new(source);
            return ImplementError::CostCap {
                function,
                phase,
                source,
            };
        }
        e => e,
    });
    if judge {
        ImplementError::Judge { function, source }
    } else {
        ImplementError::Builder { function, source }
    }
}

/// The components one `implement` call published (D43 h, D60 d: at most one, at acceptance).
/// Dropping it (on return, on every path, or with the dropped future) removes each one not in
/// `keep` (the registered candidate's and the library entries' components); best-effort,
/// errors are ignored and do not stop the remaining removals. The synchronous `remove_file` on
/// the async worker is deliberate: a few unlink calls, no blocking task to outlive a dropped
/// future.
struct Cleanup {
    built: Vec<PathBuf>,
    keep: BTreeSet<PathBuf>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        for path in self.built.iter().filter(|p| !self.keep.contains(*p)) {
            // A missing file is fine; a failed removal leaves one leftover (D43 h).
            std::fs::remove_file(path).ok();
        }
    }
}

/// Cancels a build when dropped: with its future (B2), or after it returned (a no-op then).
struct CancelOnDrop(BuildCancel);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// The component this environment published for `written` (A3), read back (capped, never
/// through a symlink) and required to hold exactly the recorded `digest`; anything else is a
/// host fault.
async fn reuse_published(
    env: &HostEnv,
    written: &str,
    digest: ComponentDigest,
) -> Result<BuiltComponent, HostFault> {
    let (dir, source, max) = (
        env.cache_dir.clone(),
        written.to_owned(),
        env.build.max_wasm_bytes,
    );
    let path = env.cache_dir.join(component_file_name(written));
    match blocking(move || existing_component(&dir, &source, max)).await?? {
        Some(found) if found.digest == digest => Ok(found),
        _ => Err(HostFault::Build(HostError::ComponentConflict {
            path,
            problem: "no longer holds the component this build published",
        })),
    }
}

/// The state of one publication ([`publish`]), shared by its blocking task and its future.
enum Ticket {
    /// The future waits; the task may write.
    Open,
    /// The future was dropped: the task writes nothing.
    Closed,
    /// The task created the component (the directory as the task opened it after publishing,
    /// and the name in it); whoever sees it next owns it: the future (which records it for
    /// the cleanup) or, if the future was dropped, [`CloseOnDrop`] (which removes it through
    /// that handle). No window leaves it owned by neither.
    Created(Option<std::os::fd::OwnedFd>, String),
}

/// Publishes an accepted candidate's component `bytes` for `source` in the cache directory
/// (D60 d, A1, A2) in a blocking task that writes only while this future is alive (B1): the
/// task takes a ticket lock and writes holding it; dropping this future closes the ticket
/// under the same lock. So a publication either completes before the drop returns or, if it
/// had not started (queued on the blocking pool), never writes; a component it created for a
/// future that was dropped is removed by that drop. The drop waits at most for one write of
/// at most `max_wasm_bytes`. Returns whether the file was created (else it already held these
/// bytes).
async fn publish(env: &HostEnv, source: &str, bytes: Vec<u8>) -> Result<bool, HostFault> {
    let ticket = Arc::new(Mutex::new(Ticket::Open));
    let _close = CloseOnDrop(Arc::clone(&ticket));
    let (dir, source, task_ticket) = (env.cache_dir.clone(), source.to_owned(), ticket.clone());
    #[cfg(test)]
    let hooks = env.hooks.clone();
    let published = blocking(move || {
        #[cfg(test)]
        if let Some(barrier) = &hooks.before {
            barrier.wait();
            barrier.wait();
        }
        let mut state = lock(&task_ticket);
        let result = if matches!(*state, Ticket::Open) {
            let result = publish_component(&dir, &source, &bytes);
            if matches!(result, Ok(Published::Created)) {
                *state = Ticket::Created(open_dir(&dir), component_file_name(&source));
            }
            #[cfg(test)]
            if let Some(barrier) = &hooks.during {
                barrier.wait();
                barrier.wait();
            }
            result
        } else {
            Err(HostError::BuildCancelled)
        };
        drop(state);
        #[cfg(test)]
        if let Some(barrier) = &hooks.after {
            barrier.wait();
        }
        result
    });
    published.await??;
    // Back in this future, with no await before the caller records it: it is the owner now.
    let state = std::mem::replace(&mut *lock(&ticket), Ticket::Open);
    Ok(matches!(state, Ticket::Created(..)))
}

/// Closes a publication's ticket when dropped ([`publish`]), removing a component the task
/// created that no future took over.
struct CloseOnDrop(Arc<Mutex<Ticket>>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        let state = std::mem::replace(&mut *lock(&self.0), Ticket::Closed);
        // Through the directory handle (D55 g), so a swapped path cannot redirect the unlink.
        if let Ticket::Created(Some(dir), name) = state {
            rustix::fs::unlinkat(&dir, name.as_str(), rustix::fs::AtFlags::empty()).ok();
        }
    }
}

/// `dir` opened as a directory, never through a symlink (`None` if it cannot be).
fn open_dir(dir: &Path) -> Option<std::os::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::open(dir, flags, Mode::empty()).ok()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A host call off the async runtime (D25); a panicked or cancelled task is a host fault.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, HostFault> {
    // The caller's span and subscriber go with the work (D66): a dispatch's primitive calls
    // trace under their function or root stage.
    let (dispatch, span) = (
        tracing::dispatcher::get_default(Clone::clone),
        tracing::Span::current(),
    );
    let traced = move || tracing::dispatcher::with_default(&dispatch, || span.in_scope(f));
    Ok(tokio::task::spawn_blocking(traced).await?)
}

/// Marks a previous source the host cut to its size bound.
const CUT_MARK: &str = "\n// … [the host cut the rest of this file]";

/// What the host shows instead of a part of the previous candidate too large to repeat.
const OMITTED: &str = "(omitted by the host: too large to repeat)";

/// The previous candidate as B sees it again, at most `cap` bytes as sent (escaped, every `<`
/// six bytes): its source cut with [`CUT_MARK`] to fit, or a reused description that does not
/// fit replaced by [`OMITTED`]; its `test_inputs` replaced by [`OMITTED`] when they alone take
/// more than a quarter of `cap`.
fn bounded_previous(reply: &Checked<'_>, cap: usize) -> Value {
    let mut inputs = json!(reply.inputs.test());
    if !inputs.is_null() && sent_len(&inputs) > cap / 4 {
        inputs = json!(OMITTED);
    }
    let source = match &reply.choice {
        // A reuse reply: the offered description B named (at most `max_text_bytes`).
        Choice::Reused(hit) => {
            let whole = json!({"reuse": hit.description, "test_inputs": inputs});
            return if sent_len(&whole) <= cap {
                whole
            } else {
                json!({"reuse": OMITTED, "test_inputs": inputs})
            };
        }
        Choice::Written(source) => source,
    };
    let whole = json!({"source": source, "test_inputs": inputs});
    if sent_len(&whole) <= cap {
        return whole;
    }
    let frame = sent_len(&json!({"source": "", "test_inputs": inputs}));
    let room = cap.saturating_sub(frame + sent_len(&CUT_MARK) - 2);
    let kept = fit_prefix(source, room).unwrap_or("");
    json!({"source": format!("{kept}{CUT_MARK}"), "test_inputs": inputs})
}

/// The reuse candidates as B sees them (D41 b), in score order, at most `cap` bytes as sent
/// (escaped): whole while they fit, then one with its source cut with [`CUT_MARK`] when at
/// least 16 bytes of it fit; the rest are dropped. Returns them and the dropped count; the
/// shown hits are a prefix of `hits`.
fn bound_hits(hits: &[ReuseHit], cap: usize) -> (Vec<Value>, usize) {
    let mut shown: Vec<Value> = Vec::new();
    let mut used = 2; // `[]`
    for hit in hits {
        let comma = usize::from(!shown.is_empty());
        let room = cap.saturating_sub(used + comma);
        let entry = &hit.entry;
        let mut value = json!({"description": hit.description, "inputs": entry.inputs,
                               "outputs": entry.outputs, "source": entry.source});
        if sent_len(&value) > room {
            value["source"] = json!("");
            let frame = sent_len(&value) + sent_len(&CUT_MARK) - 2;
            let Some(kept) = fit_prefix(&entry.source, room.saturating_sub(frame)) else {
                break;
            };
            value["source"] = json!(format!("{kept}{CUT_MARK}"));
        }
        used += sent_len(&value) + comma;
        shown.push(value);
    }
    let dropped = hits.len() - shown.len();
    (shown, dropped)
}

/// A build or load error B's code caused, as feedback (D39 d); any other is a host fault.
fn host_feedback(e: HostError) -> Result<Vec<Feedback>, HostFault> {
    Ok(match e {
        HostError::SourceRejected(errors) => errors
            .iter()
            .map(|e| feedback(Stage::Gate, e.to_string()))
            .collect(),
        HostError::GuestBuild(_)
        | HostError::BuildTimeout { .. }
        | HostError::BuildOutputTooLarge { .. } => {
            vec![feedback(Stage::Build, without_cargo_status(&e.to_string()))]
        }
        HostError::ForbiddenImport { .. }
        | HostError::ComponentTooLarge { .. }
        | HostError::FunctionTooLarge { .. } => vec![feedback(Stage::Component, e.to_string())],
        // The build environment (D40): fail closed, never a paid iteration for B (D41).
        e @ (HostError::Toolchain(_) | HostError::BuildMemoryExceeded { .. }) => {
            return Err(e.into());
        }
        e => return Err(e.into()),
    })
}

/// The first words of cargo's status lines (D70 d): a closed list, so every other line, every
/// diagnostic line included, is kept.
const CARGO_STATUS: &[&str] = &[
    "Compiling",
    "Checking",
    "Downloading",
    "Downloaded",
    "Updating",
    "Locking",
    "Adding",
    "Blocking",
    "Fresh",
    "Finished",
];

/// `message` without cargo's status lines (§2.2.1 Phase 5 feedback to B, D39; D70 d): a line
/// that, after leading whitespace and an optional leading `…` (the mark the guest build puts
/// before its log tail), starts with a [`CARGO_STATUS`] word and a space. Every other line is
/// kept, in order. Never longer than `message`.
pub(crate) fn without_cargo_status(message: &str) -> String {
    let is_status = |line: &str| {
        let t = line.trim_start();
        let t = t.strip_prefix('…').unwrap_or(t).trim_start();
        CARGO_STATUS
            .iter()
            .any(|w| t.strip_prefix(w).is_some_and(|rest| rest.starts_with(' ')))
    };
    message
        .split('\n')
        .filter(|line| !is_status(line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A dispatch error B's code caused, as feedback (D39 d); any other is a host fault. An entry
/// payload over the host's limits (D51) is a helper's `test_inputs`, which B writes with each
/// candidate, so it is feedback, stage `run` (D39 d, amended by M4/07a); `run_function`
/// handles a fixed payload's before this.
fn run_feedback(e: ExecError) -> Result<Feedback, HostFault> {
    match e {
        ExecError::Guest(_)
        | ExecError::OutOfFuel
        | ExecError::Timeout
        | ExecError::ResourceLimit(_)
        | ExecError::Trap(_)
        | ExecError::EntryPayload { .. } => Ok(feedback(Stage::Run, e.to_string())),
        e => Err(e.into()),
    }
}

/// Bytes `value` takes in the data section: JSON, every `<` as six bytes.
fn sent_len(value: &impl Serialize) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| prompts::escape(&s).len())
}

/// The entry that ends a capped list: how many problems were dropped.
fn dropped_entry(stage: Stage, dropped: usize) -> Feedback {
    feedback(
        stage,
        format!("… and {dropped} more problems, dropped to fit the cap"),
    )
}

/// At most [`MAX_PROBLEMS`] entries and at most `cap` bytes as sent (D39 f; `cap` is at least
/// [`crate::config::MIN_FEEDBACK_BYTES`]). Entries are kept in order; the first that does not
/// fit is cut (ending in `…`) when at least 16 bytes of it fit, and the rest are dropped. When
/// anything is dropped, a last entry (with the first dropped entry's stage) counts it; its
/// room is reserved at its longest, so the whole list fits in `cap`.
fn cap_feedback(found: Vec<Feedback>, cap: usize) -> Vec<Feedback> {
    let total = found.len();
    if total <= MAX_PROBLEMS && sent_len(&found) <= cap {
        return found;
    }
    // `narration`, `precision` and `component` are the longest stage names; `total` the longest count.
    let budget = cap.saturating_sub(sent_len(&dropped_entry(Stage::Narration, total)) + 1);
    let mut kept: Vec<Feedback> = Vec::new();
    let mut used = 2; // `[]`
    for entry in found.iter().take(MAX_PROBLEMS - 1) {
        let comma = usize::from(!kept.is_empty());
        let room = budget.saturating_sub(used + comma);
        let len = sent_len(entry);
        if len <= room {
            used += len + comma;
            kept.push(entry.clone());
            continue;
        }
        let overhead = len - sent_len(&entry.message) + 2 + "…".len();
        if let Some(fit) = fit_prefix(&entry.message, room.saturating_sub(overhead)) {
            kept.push(feedback(entry.stage, format!("{fit}…")));
        }
        break;
    }
    if let Some(first_dropped) = found.get(kept.len()) {
        kept.push(dropped_entry(first_dropped.stage, total - kept.len()));
    }
    kept
}

/// The longest prefix of `text` whose JSON string body, escaped, fits in `room` bytes; `None`
/// if not even 16 bytes fit.
fn fit_prefix(text: &str, room: usize) -> Option<&str> {
    if room < 16 {
        return None;
    }
    let mut used = 0;
    for (i, c) in text.char_indices() {
        used += prompts::sent_char_len(c);
        if used > room {
            return Some(&text[..i]);
        }
    }
    Some(text)
}

#[cfg(test)]
mod tests;

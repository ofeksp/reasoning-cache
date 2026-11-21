//! The Phase 5 candidate loop (§2.2.1 Phase 5, D39): B writes one planned function, the host
//! builds it, checks its narration statically, dispatches it and checks what it wrote.
//!
//! The paper: each candidate is "validated syntactically and via static analysis of narration
//! quality", then "dispatched with the original parameters"; on failure B "receives structured
//! feedback" and tries again, within a maximum number of iterations. Our reply, payload,
//! check, feedback and iteration rules are D39 (`docs/ARCHITECTURE.md`).
//!
//! The judge J (slice 03b) slots in between a successful run and the return.
//!
//! **Cancellation:** host work runs in `spawn_blocking` tasks, which dropping the
//! [`Builder::implement`] future does not stop: an in-flight build keeps running (up to its
//! timeout) and holding its work- and target-directory locks.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_core::{Context, ContextConfig, ContextError, Outputs, RegistryError, Value};
use arc_embed::Embedder;
use arc_host::{
    CacheModule, ComponentDigest, ExecError, Executor, FunctionBuildConfig, FunctionRegistry,
    HostError, SourceGate, build_function_with_config,
};
use arc_llm::Role;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::artifacts::{Analysis, PlannedFunction};
use crate::error::{Phase, PhaseError};
use crate::judge::CandidateRun;
use crate::narration::{self, NarrationError};
use crate::phases::{Asker, Builder, MAX_PROBLEMS, check_len};
use crate::{BuilderConfig, prompts, validate};

/// Builds one source file into a component (`arc_host::build_function_with_config`'s shape).
pub(crate) type BuildFn =
    fn(&str, &SourceGate, &Path, &FunctionBuildConfig) -> Result<PathBuf, HostError>;
/// Runs the static narration check (`narration::check`'s shape).
pub(crate) type NarrationFn = fn(&str, &BuilderConfig) -> Result<Vec<String>, NarrationError>;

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
            build_fn: build_function_with_config,
            narration_fn: narration::check,
        }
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
    /// The dispatch: a guest `Err`, a trap or an exhausted limit (D29, D31).
    Run,
    /// What the run wrote: a missing planned output or no narration of its own.
    Outputs,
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

fn feedback(stage: Stage, message: impl Into<String>) -> Feedback {
    Feedback {
        stage,
        message: message.into(),
    }
}

/// A candidate that passed every check of 03a (§2.2.1 Phase 5, D39). Only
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
    /// B's source file.
    pub source: String,
    /// B's test inputs (helpers only; the root ran with the parameters).
    pub test_inputs: Option<Outputs>,
    /// The built component's path.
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
    /// The dispatch `Context` could not be created.
    #[error(transparent)]
    Context(#[from] ContextError),
    /// A blocking host task panicked or was cancelled.
    #[error("a blocking host task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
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

/// B's Phase 5 reply (D39 a).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceReply {
    source: String,
    /// `None` when absent; a present value (even `null`) is checked (D39 a).
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    test_inputs: Option<Value>,
}

/// A field that is present, even as `null`.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

impl SourceReply {
    /// The helper's test inputs, when they are an object.
    fn inputs(&self) -> Option<&Outputs> {
        self.test_inputs.as_ref().and_then(Value::as_object)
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
    /// (D39): B writes candidates until one builds, passes the narration check, runs and
    /// writes its planned outputs with narration of its own, at most
    /// [`BuilderConfig::max_function_iterations`] candidates. `transcript` is S's visible
    /// solution (D20). Every planned callee must already resolve in `registry`, whose
    /// threshold must be the executor's; both are checked before any B call.
    pub async fn implement(
        &self,
        analysis: &Analysis,
        transcript: &str,
        function_id: &str,
        env: &HostEnv,
        registry: &Arc<FunctionRegistry>,
    ) -> Result<Candidate, ImplementError> {
        let target = self.target(analysis, transcript, function_id)?;
        let cfg = self.config();
        let host = |source| ImplementError::Host {
            function: function_id.to_owned(),
            source,
        };
        target.check_callees(env, registry).await?;
        let mut previous: Option<SourceReply> = None;
        let mut problems = Vec::new();
        for iteration in 1..=cfg.max_function_iterations {
            let data = target.data(previous.as_ref(), &problems, cfg.max_reply_bytes);
            let asker = Asker::new(self.client(), cfg, Role::Builder, Phase::Implementation);
            let reply = asker
                .ask(
                    prompts::system(prompts::IMPLEMENT),
                    &data,
                    |r: SourceReply| {
                        let problems = target.reply_problems(&r);
                        (r, problems)
                    },
                )
                .await
                .map_err(|source| ImplementError::Builder {
                    function: function_id.to_owned(),
                    source: Box::new(source),
                })?;
            match target
                .attempt(&reply, env, registry, cfg)
                .await
                .map_err(host)?
            {
                Ok((component, module, run)) => {
                    return Ok(Candidate {
                        function: function_id.to_owned(),
                        digest: module.digest(),
                        test_inputs: reply.inputs().cloned(),
                        source: reply.source,
                        component,
                        module,
                        iterations: iteration,
                        run,
                    });
                }
                Err(found) => {
                    problems = cap_feedback(found, cfg.max_feedback_bytes);
                    previous = Some(reply);
                }
            }
        }
        Err(ImplementError::Exhausted {
            function: function_id.to_owned(),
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
        let mut problems = validate::parameters(&analysis.parameters, cfg);
        problems.extend(validate::plan(&analysis.plan, &analysis.parameters, cfg));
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
    /// The planned callees, in plan order.
    fn callees(&self) -> impl Iterator<Item = &PlannedFunction> {
        let calls = &self.function.calls;
        self.analysis
            .plan
            .functions
            .iter()
            .filter(move |f| calls.contains(&f.id))
    }

    /// Caller errors found before any B call (no candidate could fix them): the registry's
    /// threshold differs from the executor's, or a planned callee is not registered under
    /// exactly its planned description (the first such callee is reported).
    async fn check_callees(
        &self,
        env: &HostEnv,
        registry: &Arc<FunctionRegistry>,
    ) -> Result<(), ImplementError> {
        let function = self.function.id.clone();
        let host = |source| ImplementError::Host {
            function: function.clone(),
            source,
        };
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

    /// B's data section (D39 e): the function, its callees, the transcript, the template and
    /// parameters, the previous candidate (bounded to `cap` bytes as sent) and its feedback.
    fn data(&self, previous: Option<&SourceReply>, problems: &[Feedback], cap: usize) -> Value {
        let spec = |f: &PlannedFunction| json!({"description": f.description, "inputs": f.inputs, "outputs": f.outputs});
        let mut function = spec(self.function);
        function["root"] = json!(self.root);
        let callees: Vec<Value> = self.callees().map(spec).collect();
        json!({
            "function": function,
            "callees": callees,
            "transcript": self.transcript,
            "template": self.analysis.parameters.template,
            "parameters": self.analysis.parameters.parameters,
            "previous": previous.map(|p| bounded_previous(p, cap)),
            "feedback": problems,
        })
    }

    /// D39 (a): a non-blank source; `test_inputs` absent for the root, and for any other
    /// function present with exactly its planned input descriptions.
    fn reply_problems(&self, reply: &SourceReply) -> Vec<String> {
        let mut problems = Vec::new();
        if reply.source.trim().is_empty() {
            problems.push("source is empty".to_owned());
        }
        match (&reply.test_inputs, self.root) {
            (Some(_), true) => problems
                .push("the root function runs with the parameters: omit test_inputs".to_owned()),
            (None, false) => problems.push(
                "test_inputs is missing: give the value of each input description".to_owned(),
            ),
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
            }
            (Some(_), false) => problems
                .push("test_inputs must be an object: input description -> value".to_owned()),
            (None, true) => {}
        }
        problems
    }

    /// The payload (D39 b): the Phase 3 parameters for the root, else B's `test_inputs`.
    fn payload(&self, reply: &SourceReply) -> Outputs {
        if self.root {
            let params = &self.analysis.parameters.parameters;
            params
                .iter()
                .map(|p| (p.description.clone(), p.value.clone()))
                .collect()
        } else {
            reply.inputs().cloned().unwrap_or_default()
        }
    }

    /// One candidate through every check (D39 c): `Ok(Err(feedback))` when B's code failed
    /// one, `Err` on a host fault.
    async fn attempt(
        &self,
        reply: &SourceReply,
        env: &HostEnv,
        registry: &Arc<FunctionRegistry>,
        cfg: &BuilderConfig,
    ) -> Result<Result<(PathBuf, Arc<CacheModule>, CandidateRun), Vec<Feedback>>, HostFault> {
        let (source, gate, build_config, dir, build_fn) = (
            reply.source.clone(),
            Arc::clone(&env.gate),
            Arc::clone(&env.build),
            env.cache_dir.clone(),
            env.build_fn,
        );
        let built = blocking(move || build_fn(&source, &gate, &dir, &build_config)).await?;
        let (source, narration_cfg, check) = (reply.source.clone(), cfg.clone(), env.narration_fn);
        let narration = blocking(move || check(&source, &narration_cfg)).await??;
        // Narration problems first, so the feedback cap never drops them behind many gate
        // errors (D39 c: both are reported in the same iteration).
        let mut found: Vec<Feedback> = narration
            .into_iter()
            .map(|m| feedback(Stage::Narration, m))
            .collect();
        let path = match built {
            Ok(path) => Some(path),
            Err(e) => {
                found.extend(host_feedback(e)?);
                None
            }
        };
        let Some(path) = path.filter(|_| found.is_empty()) else {
            return Ok(Err(found));
        };

        let (exec, wasm) = (Arc::clone(&env.executor), path.clone());
        let compiled = blocking(move || {
            let bytes = read_capped(&wasm, exec.config().max_component_bytes)?;
            CacheModule::compile(exec.engine(), &bytes)
        })
        .await?;
        let module = match compiled {
            Ok(module) => Arc::new(module),
            Err(e) => return Ok(Err(host_feedback(e)?)),
        };

        let payload = self.payload(reply);
        let (exec, registry, embedder, context) = (
            Arc::clone(&env.executor),
            Arc::clone(registry),
            Arc::clone(&env.embedder),
            env.context,
        );
        let (dispatched, inputs) = (Arc::clone(&module), payload.clone());
        let description = self.function.description.clone();
        let invoked = blocking(move || {
            let mut ctx = Context::new(embedder, context)?;
            Ok::<_, HostFault>(exec.invoke_named(
                &mut ctx,
                &registry,
                &dispatched,
                &inputs,
                &description,
            ))
        })
        .await??;
        let invocation = match invoked {
            Ok(invocation) => invocation,
            Err(e) => return Ok(Err(vec![run_feedback(e)?])),
        };

        let mut found: Vec<Feedback> = self
            .function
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
            return Ok(Err(found));
        }
        let run = CandidateRun {
            description: self.function.description.clone(),
            inputs: Value::Object(payload),
            outputs: Value::Object(invocation.outputs),
            narration: invocation.narration.into_iter().map(|n| n.text).collect(),
        };
        Ok(Ok((path, module, run)))
    }
}

/// A host call off the async runtime (D25); a panicked or cancelled task is a host fault.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, HostFault> {
    Ok(tokio::task::spawn_blocking(f).await?)
}

/// The component at `path`, refused before reading more than `max` bytes
/// (`HostConfig::max_component_bytes`): checked on the metadata, then read with a bounded reader.
fn read_capped(path: &Path, max: usize) -> Result<Vec<u8>, HostError> {
    let io = |source| HostError::Io {
        path: path.to_owned(),
        source,
    };
    let file = std::fs::File::open(path).map_err(io)?;
    let size = usize::try_from(file.metadata().map_err(io)?.len()).unwrap_or(usize::MAX);
    let mut bytes = Vec::new();
    if size <= max {
        let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
        file.take(limit).read_to_end(&mut bytes).map_err(io)?;
    }
    if size > max || bytes.len() > max {
        let size = size.max(bytes.len());
        return Err(HostError::ComponentTooLarge { size, max });
    }
    Ok(bytes)
}

/// Marks a previous source the host cut to its size bound.
const CUT_MARK: &str = "\n// … [the host cut the rest of this file]";

/// The previous candidate as B sees it again, at most `cap` bytes as sent (escaped, every `<`
/// six bytes): its source cut with [`CUT_MARK`] to fit, its `test_inputs` replaced by a note
/// when they alone take more than a quarter of `cap`.
fn bounded_previous(reply: &SourceReply, cap: usize) -> Value {
    let mut inputs = reply.test_inputs.clone();
    if inputs.as_ref().is_some_and(|v| sent_len(v) > cap / 4) {
        inputs = Some(json!("(omitted by the host: too large to repeat)"));
    }
    let whole = json!({"source": reply.source, "test_inputs": inputs});
    if sent_len(&whole) <= cap {
        return whole;
    }
    let frame = sent_len(&json!({"source": "", "test_inputs": inputs}));
    let room = cap.saturating_sub(frame + sent_len(&CUT_MARK) - 2);
    let kept = fit_prefix(&reply.source, room).unwrap_or("");
    json!({"source": format!("{kept}{CUT_MARK}"), "test_inputs": inputs})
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
        | HostError::BuildOutputTooLarge { .. } => vec![feedback(Stage::Build, e.to_string())],
        HostError::ForbiddenImport { .. } | HostError::ComponentTooLarge { .. } => {
            vec![feedback(Stage::Component, e.to_string())]
        }
        e => return Err(e.into()),
    })
}

/// A dispatch error B's code caused, as feedback (D39 d); any other is a host fault.
fn run_feedback(e: ExecError) -> Result<Feedback, HostFault> {
    match e {
        ExecError::Guest(_)
        | ExecError::OutOfFuel
        | ExecError::Timeout
        | ExecError::ResourceLimit(_)
        | ExecError::Trap(_) => Ok(feedback(Stage::Run, e.to_string())),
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
    // `narration` and `component` are the longest stage names; `total` the longest count.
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
        used += match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '<' => 6,
            c if u32::from(c) < 0x20 => 6,
            c => c.len_utf8(),
        };
        if used > room {
            return Some(&text[..i]);
        }
    }
    Some(text)
}

#[cfg(test)]
mod tests;

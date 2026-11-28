//! Root-level validation and entry-point registration (§2.2.1, end of Phase 5; D44).
//!
//! The paper: after all functions are registered, the root is tested end to end in two
//! stages. **Stage 1** dispatches it with the original parameters `o` and J judges the output
//! against the transcript and the golden label. **Stage 2** simulates an invocation: T extracts
//! the parameters from the raw user input (§2.2.2 IS2), the root runs on them and J judges,
//! "repeated N times" ([`BuilderConfig::extraction_round_trips`]). Only a root that passes both
//! ([`ValidatedRoot`]) is registered as an entry point, under both the template `q(•1…•n)` and
//! the original input `q(o)` ([`EntryPoints`]).
//!
//! The paper gives no N, pass rule, failure handling, T prompt, reply format or entry schema:
//! those are D44. A failed validation is a value ([`RootValidation::Failed`]); model, budget
//! and host errors abort ([`RootError`]). There is no fix loop back to B: `build_cache` retries
//! the whole pipeline instead (D46 c).
//!
//! [`BuilderConfig::extraction_round_trips`]: crate::BuilderConfig::extraction_round_trips

use std::path::PathBuf;
use std::sync::Arc;

use arc_core::{DescriptionRegistry, Outputs, RegistryError, Value};
use arc_embed::Embedder;
#[cfg(any(test, feature = "test-support"))]
use arc_host::HostConfig;
use arc_host::{CacheModule, ComponentDigest, ExecError};
use arc_llm::{JsonSchema, Role};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::Instrument as _;

use crate::artifacts::{Analysis, Contract, Contracts, Parameter, PlannedFunction};
use crate::cost::{BuildBudget, CostCapError, MeterBusy, ServeMeter};
use crate::error::{Phase, PhaseError};
use crate::implement::{
    Feedback, HostEnv, HostFault, RunError, RunFailure, Stage, feedback, invoke_checked,
    root_run_feedback, run_function,
};
use crate::judge::{CandidateRun, Judge, Reference, Verdict};
use crate::library::FunctionLibrary;
use crate::phases::{Asker, Builder, check_len, checked};
use crate::precision::states_precision;
use crate::validate::contract::{Violation, same_tuple};
use crate::{BuilderConfig, prompts, render, validate};

/// One parameter as T sees it and an entry record keeps it: no value (D44 e, h). A store
/// manifest keeps it with the same fields (D45 b).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ParameterSpec {
    /// What the value is (its key in the payload).
    pub description: String,
    /// An example of the format.
    pub format_example: String,
    /// Which values are valid.
    pub valid_range: String,
}

/// The one mapping from a Phase 3 [`Parameter`] to what T sees and an entry keeps (D44 e, D57
/// h; D67 a): its description, its format example and its canonical valid range
/// ([`validate::canonical_range`]); never its value. Stage 2 builds T's specs with it, so T's
/// request is the same whoever maps the parameters.
impl From<&Parameter> for ParameterSpec {
    fn from(p: &Parameter) -> Self {
        Self {
            description: p.description.clone(),
            format_example: p.format_example.clone(),
            valid_range: validate::canonical_range(&p.valid_range).to_owned(),
        }
    }
}

/// What both entry keys of a validated root resolve to (§2.2.1 registration, D44 h).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EntryRecord {
    /// The root function's description (its key in the function registry).
    pub root: String,
    /// The validated root's built component (its library entry's, content-addressed by
    /// source, D35), so a store can pin exactly what was validated (slice 05).
    pub component: PathBuf,
    /// The SHA-256 of the validated root's component.
    pub digest: ComponentDigest,
    /// The template, exactly as B wrote it (`{{k}}` slots, D37).
    pub template: String,
    /// The parameter specs, in slot order (IS2's extractor reads them, §2.2.2).
    pub parameters: Vec<ParameterSpec>,
    /// Phase 3's contracts (D67 a): per parameter in slot order, the answer's, the conditions
    /// and `other_conditions`; serve checks extracted values with them (D67 b).
    pub contracts: Contracts,
    /// The root's planned output that holds the answer: its only one, or `None` when it has
    /// several (D67 b; matching outputs against the golden label could pick one that only
    /// coincides with the answer).
    pub answer_output: Option<String>,
    /// The distinct value tuples, in slot order, that passed Stage 1 and each passing Stage 2
    /// round, in that order (at most `1 + N`; integer leaves canonical, D67 a, b).
    pub tested: Vec<Vec<Value>>,
}

impl EntryRecord {
    /// Tests only: a record with these serve-relevant fields, no component (an empty path, a
    /// zero digest), for other crates' tests (feature `test-support`; D67 c).
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(
        template: &str,
        parameters: Vec<ParameterSpec>,
        contracts: Contracts,
        answer_output: Option<&str>,
        tested: Vec<Vec<Value>>,
    ) -> Self {
        Self {
            root: "root".to_owned(),
            component: PathBuf::new(),
            digest: ComponentDigest([0; 32]),
            template: template.to_owned(),
            parameters,
            contracts,
            answer_output: answer_output.map(str::to_owned),
            tested,
        }
    }

    /// IS3 at serve (§2.2.2, Figure 1's `serve`; D67 d): runs this entry's root on `values`
    /// (slot order, under the parameters' descriptions) exactly as Phase 5 and root
    /// validation do (a fresh `Context`, `library`'s registry, `env`'s executor and limits,
    /// Phase 5's output checks), its primitives metered by `meter` against `budget` (the
    /// serve's cache-path share) for as long as the guest runs.
    ///
    /// Nothing runs, and the result is a [`DispatchError`], when the library's module or entry
    /// for [`Self::root`] is missing or lacks [`Self::digest`] (only the signed component
    /// runs), when the value count is wrong, when `env`'s executor was not built by
    /// [`ServeMeter::executor`] on `meter` (its primitives could spend outside the share), or
    /// while another serve's lease is alive. After the run, a primitive call that failed in
    /// the client, or a host caller error (wrong engine, registry threshold, ...), is a
    /// [`DispatchError`] too, whatever the guest made of it.
    ///
    /// # Errors
    /// [`DispatchError`]: never a fallback.
    pub async fn dispatch(
        &self,
        library: &FunctionLibrary,
        env: &HostEnv,
        meter: &Arc<ServeMeter>,
        budget: &Arc<BuildBudget>,
        values: &[Value],
    ) -> Result<EntryRun, DispatchError> {
        let (Some(module), Some(entry)) = (
            library.registry().get_exact(&self.root),
            library.entry(&self.root),
        ) else {
            return Err(DispatchError::NotLoaded);
        };
        if module.digest() != self.digest || entry.digest != self.digest {
            return Err(DispatchError::NotSigned);
        }
        if values.len() != self.parameters.len() {
            return Err(DispatchError::ValueCount {
                expected: self.parameters.len(),
                got: values.len(),
            });
        }
        if !meter.meters(env.executor()) {
            return Err(DispatchError::Unmetered);
        }
        let function = PlannedFunction {
            id: "root".to_owned(),
            description: self.root.clone(),
            inputs: entry.inputs.clone(),
            outputs: entry.outputs.clone(),
            calls: Vec::new(),
        };
        let descriptions = self.parameters.iter().map(|p| p.description.clone());
        let payload = descriptions.zip(values.iter().cloned()).collect();
        let lease = meter.lease(budget)?;
        let env = env.clone().with_lease(Arc::clone(&lease));
        let run = invoke_checked(&function, module, payload, &env, library.registry()).await;
        if lease.client_failed() {
            return Err(DispatchError::PrimitiveCall);
        }
        Ok(match run {
            Ok(Ok(run)) => EntryRun::Ran(run),
            Ok(Err(RunFailure::Checks(feedback))) => EntryRun::Failed(feedback),
            Ok(Err(RunFailure::Exec(
                e @ (ExecError::Guest(_) | ExecError::EntryPayload { .. }),
            ))) => EntryRun::Failed(vec![feedback(Stage::Run, e.to_string())]),
            Ok(Err(RunFailure::Exec(
                e @ (ExecError::OutOfFuel
                | ExecError::Timeout
                | ExecError::ResourceLimit(_)
                | ExecError::Trap(_)
                | ExecError::Instantiate(_)
                | ExecError::Host(_)),
            ))) => EntryRun::Fault(HostFault::Exec(e)),
            Ok(Err(RunFailure::Exec(e))) | Err(RunError::FixedPayload(e)) => {
                return Err(DispatchError::Host(e));
            }
            Err(RunError::CostCap(e)) => EntryRun::CostCap(e),
            Err(RunError::Host(e)) => EntryRun::Fault(e),
        })
    }
}

/// How [`EntryRecord::dispatch`] ended (D67 d): `run-failed` is B's code failing (a guest
/// error, an entry payload it cannot take, a failed Phase 5 check), `cache-fault` a trap or
/// limit (out of fuel, time or memory included) or a host fault, `cache-cap` a primitive call
/// the serve's budget refused.
#[derive(Debug)]
#[non_exhaustive]
pub enum EntryRun {
    /// The run passed Phase 5's checks.
    Ran(CandidateRun),
    /// The guest failed, or its run failed a check.
    Failed(Vec<Feedback>),
    /// A trap, an exhausted limit or a host fault during the run: nothing to serve. The cause
    /// is kept for the serve's log.
    Fault(HostFault),
    /// The serve's budget refused a primitive call; nothing was sent.
    CostCap(CostCapError),
}

/// Why [`EntryRecord::dispatch`] did not give a run to classify (D67 d): the caller's wiring
/// or a client failure, an error that ends the serve, never a fallback to S (E2).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DispatchError {
    /// The entry's root is not in the loaded library.
    #[error("the entry's root is not in the loaded library")]
    NotLoaded,
    /// The loaded root (module or library entry) is not the signed component.
    #[error("the loaded root is not the signed component")]
    NotSigned,
    /// Not one value per parameter.
    #[error("the entry has {expected} parameters but {got} values were given")]
    ValueCount {
        /// The parameter count.
        expected: usize,
        /// The value count.
        got: usize,
    },
    /// The executor was not built by [`ServeMeter::executor`] on the given meter: its
    /// primitives could spend outside the serve's share. Nothing ran.
    #[error("the executor's primitives are not metered by the serve meter")]
    Unmetered,
    /// Another serve's lease is alive (its dispatch, or a dropped dispatch's guest run).
    #[error(transparent)]
    MeterBusy(#[from] MeterBusy),
    /// The host refused the dispatch as a caller error (wrong engine, registry threshold,
    /// description too long, ...): nothing ran.
    #[error("the host refused the dispatch: {0}")]
    Host(#[source] ExecError),
    /// A primitive call of the run failed in the client: a guard refusal, a replay miss, a
    /// transport or API error, a timeout, or a model refusal (the meter cannot tell these
    /// apart). The guest's result is not used.
    #[error(
        "a primitive call failed in the client (guard refusal, replay miss, transport error, \
         timeout or refusal)"
    )]
    PrimitiveCall,
}

impl FunctionLibrary {
    /// Tests only: a library of already-compiled `(description, module, inputs, outputs)`
    /// roots, no source, each pinned to its module's digest (feature `test-support`).
    ///
    /// # Errors
    /// As [`HostConfig::function_registry`] and registration.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(clippy::type_complexity, reason = "a test helper's plain tuple")]
    pub fn for_tests(
        embedder: Arc<dyn Embedder>,
        config: &HostConfig,
        functions: Vec<(String, Arc<CacheModule>, Vec<String>, Vec<String>)>,
    ) -> Result<Self, RegistryError> {
        let functions = (functions.into_iter())
            .map(|(d, m, i, o)| {
                let digest = m.digest();
                (d, m, i, o, digest)
            })
            .collect();
        Self::for_tests_with_entry_digests(embedder, config, functions)
    }

    /// Tests only: as [`Self::for_tests`], but each library entry carries the given digest
    /// instead of its module's, so the module and the entry can disagree (feature
    /// `test-support`).
    ///
    /// # Errors
    /// As [`Self::for_tests`].
    #[cfg(any(test, feature = "test-support"))]
    #[allow(clippy::type_complexity, reason = "a test helper's plain tuple")]
    pub fn for_tests_with_entry_digests(
        embedder: Arc<dyn Embedder>,
        config: &HostConfig,
        functions: Vec<(
            String,
            Arc<CacheModule>,
            Vec<String>,
            Vec<String>,
            ComponentDigest,
        )>,
    ) -> Result<Self, RegistryError> {
        let mut registry = config.function_registry(embedder)?;
        let mut entries = Vec::new();
        for (description, module, inputs, outputs, digest) in functions {
            registry.register(description.clone(), module)?;
            let entry = crate::LibraryEntry {
                source: String::new(),
                inputs,
                outputs,
                component: PathBuf::new(),
                digest,
            };
            entries.push((description, entry));
        }
        Ok(Self::from_parts(registry, entries))
    }
}

/// A root that passed Stage 1 and every Stage 2 round (D44 a). Only
/// [`Builder::validate_root`] makes one, so [`EntryPoints::register`] cannot be given a root,
/// template or query that were not validated together:
///
/// ```compile_fail,E0451
/// fn forge(record: arc_build::EntryRecord) -> arc_build::ValidatedRoot {
///     arc_build::ValidatedRoot { record, query: String::new() }
/// }
/// ```
#[derive(Debug, Clone)]
pub struct ValidatedRoot {
    record: Box<EntryRecord>,
    query: String,
}

impl ValidatedRoot {
    /// The entry record both keys will resolve to.
    pub fn record(&self) -> &EntryRecord {
        &self.record
    }

    /// The raw query, the second entry key.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Drops the Stage 2 tested tuples (every one after the Stage 1 seed tuple) that `secret`
    /// flags, keeping the order of the rest (D68 b); returns how many were dropped.
    pub(crate) fn drop_tested(&mut self, mut secret: impl FnMut(&[Value]) -> bool) -> usize {
        let tested = &mut self.record.tested;
        let before = tested.len();
        let mut index = 0_usize;
        tested.retain(|tuple| {
            let keep = index == 0 || !secret(tuple);
            index += 1;
            keep
        });
        before - tested.len()
    }
}

/// Whether a Stage 2 `tuple` that passed its round may be kept as a tested tuple, a fast-accept
/// witness (D67 b): only when the template rendered with it gives back the seed `query` under
/// the fast accept's comparison (D68 d, 09c C1, as amended in round-1 triage). T may extract
/// a text value the query never says (`difference` from a `sum` seed), and a root that ignores
/// it passes the round, but that value must never witness the question that does say it.
fn witnesses(analysis: &Analysis, tuple: &[Value], query: &str, cfg: &BuilderConfig) -> bool {
    let template = &analysis.parameters.template;
    render::render(template, tuple, cfg.max_query_bytes)
        .is_ok_and(|r| render::same_text(&r.text, query))
}

/// The texts one root validation is checked against (D44 a), by name so they cannot be
/// swapped silently.
#[derive(Debug, Clone, Copy)]
pub struct RootTexts<'a> {
    /// The raw user input, as given to `analyze` (the second entry key, T's input).
    pub query: &'a str,
    /// S's visible solution (D20).
    pub transcript: &'a str,
    /// The golden label: J's expected answer.
    pub golden: &'a str,
}

impl RootTexts<'_> {
    /// J's reference for a root run (D44 c): the transcript, the golden label as the expected
    /// answer, the root flag set; the precision flag (D73, P5) is the caller's to set.
    fn reference(&self) -> Reference {
        Reference {
            transcript: self.transcript.to_owned(),
            expected_answer: Some(self.golden.to_owned()),
            states_precision: false,
            root: true,
        }
    }

    /// For `build_cache` and root validation (D44 b, D52 g; [`prompts::sent_text_problem`]): the
    /// query (`max_query_bytes`), the transcript (`max_transcript_bytes`), then the golden
    /// label, also J's expected answer (`min(max_text_bytes, max_query_bytes)`).
    pub(crate) fn problems(self, cfg: &BuilderConfig) -> Vec<String> {
        let golden_cap = cfg.max_text_bytes.min(cfg.max_query_bytes);
        [
            ("query", self.query, cfg.max_query_bytes),
            ("transcript", self.transcript, cfg.max_transcript_bytes),
            ("golden label", self.golden, golden_cap),
        ]
        .into_iter()
        .filter_map(|(what, text, cap)| prompts::sent_text_problem(what, text, cap))
        .collect()
    }
}

/// Which stage failed (D44 g).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RootStage {
    /// Stage 1: the root on the Phase 3 values, judged against the golden label.
    Correctness,
    /// Stage 2: the 0-based extraction round trip.
    Extraction {
        /// The round.
        round: u8,
    },
}

/// Why a stage failed (D44 g).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootFailReason {
    /// T's reply stayed invalid after its format retries (Stage 2 only): its last problems.
    ExtractionInvalid {
        /// The problems.
        problems: Vec<String>,
    },
    /// T's values break Phase 3's contracts (D67 a; Stage 2 only): the round ends before the
    /// root runs, never re-asked; `extracted` holds the values.
    ContractBroken {
        /// What they break.
        violations: Vec<Violation>,
    },
    /// The root's run failed a check (D39 c): the feedback entries.
    RunFailed {
        /// What went wrong (guest text: untrusted).
        feedback: Vec<Feedback>,
    },
    /// The root's run finished and passed D39 c's checks, but what it stored is refused
    /// before J (D72 a): it stored outputs other than its one planned output (M5/13 A6; any
    /// stage), or in Stage 1 its answer broke the answer contract (M5/13 A2).
    OutputsRefused {
        /// Why (guest-named outputs and values, quoted: untrusted).
        feedback: Vec<Feedback>,
    },
    /// J failed the run.
    JudgeFailed {
        /// The failing member.
        member: u8,
        /// Its critiques.
        critiques: Vec<String>,
    },
}

/// A failed root validation (D44 g): a value, not an error.
#[derive(Debug, Clone, PartialEq)]
pub struct RootFailure {
    /// The stage (and round).
    pub stage: RootStage,
    /// Why.
    pub reason: RootFailReason,
    /// T's extracted values, when the round got that far.
    pub extracted: Option<Outputs>,
}

/// The outcome of [`Builder::validate_root`].
#[derive(Debug, Clone)]
pub enum RootValidation {
    /// Both stages passed.
    Passed(ValidatedRoot),
    /// A stage failed; no later stage or round was run.
    Failed(RootFailure),
}

/// Why root validation ended without an outcome (D44 g).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RootError {
    /// A caller error (D44 b); nothing was sent.
    #[error("root validation: invalid input: {}", problems.join("; "))]
    InvalidInput {
        /// What is wrong.
        problems: Vec<String>,
    },
    /// The build budget refused a T or J call (D43 f), or a primitive call of a root run
    /// ([`Phase::Primitive`] naming the stage, D46 f); nothing was sent.
    #[error("root validation: {phase}: {source}")]
    CostCap {
        /// Whose call: [`Phase::Extraction`] (T), [`Phase::Judge`] or [`Phase::Primitive`].
        phase: Phase,
        /// The refusal (boxed: it is large).
        #[source]
        source: Box<CostCapError>,
    },
    /// A T or J call failed (client error, truncation, oversized reply), or J's verdict stayed
    /// invalid; the phase says whose.
    #[error("root validation: {source}")]
    Model {
        /// The phase error (boxed: it is large).
        #[source]
        source: Box<PhaseError>,
    },
    /// A host fault (as `implement` classifies them, D39 d).
    #[error("root validation: host fault: {source}")]
    Host {
        /// The fault.
        #[source]
        source: HostFault,
    },
}

/// T's reply (D44 f, amended by D61 e): `{"values": [V, ...]}`, one value per parameter in
/// slot order.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractionReply {
    values: Vec<Value>,
}

/// What one validation runs with, after the caller checks.
struct Root<'a> {
    function: &'a PlannedFunction,
    module: Arc<CacheModule>,
    component: PathBuf,
    env: &'a HostEnv,
    judge: &'a Judge,
    library: &'a FunctionLibrary,
    reference: Reference,
    /// The evidence J (the whole committee) passed so far in this validation: each passed
    /// run as J's request shows it (the `function` member), serialised. At most `1 + N`
    /// entries, each bounded by the root's output and narration caps (D39 c, D29).
    passed: Vec<Vec<u8>>,
}

impl Builder {
    /// Root-level validation (§2.2.1, end of Phase 5; D44) of the root `library` holds for
    /// `analysis`, against `texts` (the raw query, the transcript, the golden label). Stage 1 runs the root on the Phase 3
    /// values and has `judge` compare it with `golden`; Stage 2 makes
    /// `extraction_round_trips` rounds of T extraction, run and judgement. The first failure
    /// ends validation. Caller errors are reported before any model call (D44 b).
    ///
    /// At most `N × (1 + max_format_retries)` T calls and `(1 + N) × judge_committee_size ×
    /// (1 + max_format_retries)` J calls, each metered by the build budget (D44 i); a Stage 2
    /// round whose run J already passed byte for byte makes no J call (D56).
    #[tracing::instrument(name = "validate_root", level = "info", skip_all)]
    pub async fn validate_root(
        &self,
        analysis: &Analysis,
        texts: RootTexts<'_>,
        env: &HostEnv,
        judge: &Judge,
        library: &FunctionLibrary,
    ) -> Result<RootValidation, RootError> {
        // The root's run; the precision flag (D73, P5) is set once the inputs are valid.
        let mut reference = texts.reference();
        let (function, module, component) =
            self.root_inputs(analysis, texts, &reference, judge, library)?;
        reference.states_precision = states_precision(&analysis.parameters.template);
        let mut root = Root {
            function,
            module,
            component,
            env,
            judge,
            library,
            reference,
            passed: Vec::new(),
        };
        let query = texts.query;
        let params = &analysis.parameters.parameters;
        let descriptions: Vec<&str> = params.iter().map(|p| p.description.as_str()).collect();
        let contracts = &analysis.contracts;
        // The seeds passed `root_inputs`; integer leaves are dispatched as integers (D67 a).
        let seed: Vec<Value> = (params.iter().zip(&contracts.parameters))
            .map(|(p, contract)| {
                let mut value = p.value.clone();
                validate::contract::canonicalize(contract, &mut value);
                value
            })
            .collect();
        let phase3: Outputs = (descriptions.iter().zip(&seed))
            .map(|(d, v)| ((*d).to_owned(), v.clone()))
            .collect();
        // D67 b: the distinct tuples that passed, in slot order (Stage 2's only when they
        // render the seed query back, [`witnesses`]).
        let mut tested = vec![seed];
        let witness = |tuple: &[Value]| witnesses(analysis, tuple, query, self.config());
        let failed = |stage, reason, extracted| {
            Ok(RootValidation::Failed(RootFailure {
                stage,
                reason,
                extracted,
            }))
        };
        self.note(|r| r.root_stage(RootStage::Correctness));
        let stage1 = root.check(RootStage::Correctness, phase3, Some(&contracts.answer));
        if let Some(reason) = stage1.instrument(tracing::info_span!("stage1")).await? {
            return failed(RootStage::Correctness, reason, None);
        }
        let specs: Vec<ParameterSpec> = params.iter().map(ParameterSpec::from).collect();
        for round in 0..self.config().extraction_round_trips {
            let stage = RootStage::Extraction { round };
            self.note(|r| r.root_stage(stage));
            let round_trip = async {
                let mut extracted = match self.extract_parameters(query, &specs, round).await? {
                    Ok(values) => values,
                    Err(problems) => {
                        let reason = RootFailReason::ExtractionInvalid { problems };
                        return Ok(Err((reason, None)));
                    }
                };
                // D67 a (B4): T's values must fit Phase 3's contracts before the root runs;
                // never re-asked (a re-ask would coax a wrong value into range).
                let check = validate::contract::check_outputs;
                let violations = check(contracts, &descriptions, &mut extracted);
                if !violations.is_empty() {
                    let reason = RootFailReason::ContractBroken { violations };
                    return Ok(Err((reason, Some(extracted))));
                }
                let tuple: Vec<Value> = (descriptions.iter())
                    .map(|d| extracted.get(*d).cloned().unwrap_or(Value::Null))
                    .collect();
                let failed = root.check(stage, extracted.clone(), None).await?;
                Ok::<_, RootError>(match failed {
                    Some(reason) => Err((reason, Some(extracted))),
                    None => Ok(tuple),
                })
            };
            let round_trip = round_trip.instrument(tracing::info_span!("stage2", round));
            match round_trip.await? {
                // Distinct by value (`2` is `2.0`, D67 b).
                Ok(tuple) if !tested.iter().any(|t| same_tuple(t, &tuple)) && witness(&tuple) => {
                    tested.push(tuple);
                }
                Ok(_) => {}
                Err((reason, extracted)) => return failed(stage, reason, extracted),
            }
        }
        Ok(RootValidation::Passed(ValidatedRoot {
            record: Box::new(EntryRecord {
                root: function.description.clone(),
                component: root.component.clone(),
                digest: root.module.digest(),
                template: analysis.parameters.template.clone(),
                parameters: specs,
                contracts: contracts.clone(),
                answer_output: match function.outputs.as_slice() {
                    [only] => Some(only.clone()),
                    _ => None,
                },
                tested,
            }),
            query: query.to_owned(),
        }))
    }

    /// The caller checks of D44 (b), all before any model call or run: the root's planned
    /// function, its registered module and component. The reference is also checked against
    /// the judge's own caps, so J never refuses it after the paid root run.
    fn root_inputs<'a>(
        &self,
        analysis: &'a Analysis,
        texts: RootTexts<'_>,
        reference: &Reference,
        judge: &Judge,
        library: &FunctionLibrary,
    ) -> Result<(&'a PlannedFunction, Arc<CacheModule>, PathBuf), RootError> {
        let cfg = self.config();
        let (input, params) = (&analysis.isolation.input, &analysis.parameters);
        let mut problems = validate::isolation(&analysis.isolation, cfg);
        let text_problems = texts.problems(cfg);
        let contracts = validate::contracts(&analysis.contracts, params, &analysis.isolation);
        // The seed match (D68 d) runs only on a query within its cap and, as in Phase 3, on
        // seeds that fit their contracts, so a seed of the wrong shape is refused before it is
        // rendered (Codex r1 M2). It withholds the template with Phase 3's scan (D68 b).
        let secret = |t: &str| self.template_secret(t);
        problems.extend(if text_problems.is_empty() && contracts.is_empty() {
            validate::parameters_seeded(params, input, texts.query, cfg, &secret)
        } else {
            validate::parameters_for(params, input, cfg)
        });
        problems.extend(contracts);
        problems.extend(validate::plan(&analysis.plan, params, cfg));
        problems.extend(text_problems);
        if let Err(e) = judge.check_reference(reference) {
            problems.push(e.to_string());
        }
        if !Arc::ptr_eq(self.budget(), judge.budget()) {
            problems.push("the judge must share the builder's build budget".to_owned());
        }
        if analysis.parameters.template == texts.query {
            problems
                .push("the template is the query itself: the entry keys must differ".to_owned());
        }
        let plan = &analysis.plan;
        let function = plan.functions.iter().find(|f| f.id == plan.root);
        let module = function.and_then(|f| {
            let entry = library.entry(&f.description)?;
            // D67 b: the record's answer output comes from the plan, the loader checks it
            // against the library entry's outputs, so they must agree before any call.
            if entry.outputs != f.outputs {
                let d = validate::quote(&f.description);
                problems.push(format!(
                    "the root {d} has other outputs in the library than in the plan"
                ));
            }
            let module = library.registry().get_exact(&f.description)?;
            Some((Arc::clone(module), entry.component.clone()))
        });
        match (function, module) {
            (Some(function), Some((module, component))) if problems.is_empty() => {
                Ok((function, module, component))
            }
            (function, module) => {
                if let (Some(f), None) = (function, module) {
                    let d = validate::quote(&f.description);
                    problems.push(format!("the root {d} is not registered in the library"));
                }
                Err(RootError::InvalidInput { problems })
            }
        }
    }

    /// One root-validation Stage 2 extraction by T (§2.2.1 end of Phase 5, §2.2.2 IS2; D44
    /// e, f): T extracts `specs`' values from the raw `query` in round `round`, positionally,
    /// through the builder's client and build budget, with Stage 2's checks and re-asks. It is
    /// the very call [`Self::validate_root`] makes per round, so for the same inputs and round
    /// the requests are byte-identical. `Ok(Err(problems))` when T's reply stayed invalid after
    /// its retries (the round fails); a build-budget refusal is [`RootError::CostCap`], any
    /// other T failure [`RootError::Model`]. Public for the `live-lite` gate (D62), which runs
    /// one extraction with no compiled root; a build uses [`Self::validate_root`]. The caller
    /// checks Stage 2 relies on come first, with no call: the query within
    /// [`BuilderConfig::max_query_bytes`] and not blank, and no parameter description repeated
    /// (the payload is keyed by description); [`RootError::InvalidInput`].
    pub async fn extract_parameters(
        &self,
        query: &str,
        specs: &[ParameterSpec],
        round: u8,
    ) -> Result<Result<Outputs, Vec<String>>, RootError> {
        let phase = Phase::Extraction { round };
        let mut problems = Vec::new();
        if let Err(e) = check_len(phase, "query", query, self.config().max_query_bytes) {
            problems.push(e.to_string());
        }
        for (i, spec) in specs.iter().enumerate() {
            if specs[..i].iter().any(|s| s.description == spec.description) {
                let d = validate::quote(&spec.description);
                problems.push(format!("the parameter description {d} is repeated"));
            }
        }
        if !problems.is_empty() {
            return Err(RootError::InvalidInput { problems });
        }
        let data = json!({ "round": round, "query": query, "parameters": specs });
        let (client, cfg, budget) = (self.client(), self.config(), self.budget());
        let schema = &self.schemas().extraction;
        let asker = Asker::new(client, cfg, budget, Role::Target, phase).structured(schema);
        let reply = asker.ask(prompts::extract_system(), &data, |r: ExtractionReply| {
            checked(extracted(r.values, specs))
        });
        match reply.await {
            Ok(values) => Ok(Ok(values)),
            Err(PhaseError::Invalid { problems, .. }) => Ok(Err(problems)),
            Err(e) => Err(model_error(e)),
        }
    }

    /// One structured `role` call with no re-ask, through the builder's client and budget
    /// (a serve's equivalence call, §2.2.2 IS2–IS4 policy, D67 d): the reply must end its
    /// turn with one text block that fits `schema` and at most `max_reply_bytes` (the
    /// config's cap if smaller); the host's own checks on the value are the caller's.
    pub async fn ask_once(
        &self,
        role: Role,
        phase: Phase,
        system: String,
        data: &Value,
        schema: &JsonSchema,
        max_reply_bytes: usize,
    ) -> Result<Value, PhaseError> {
        let mut cfg = self.config().clone();
        cfg.max_format_retries = 0;
        cfg.max_reply_bytes = cfg.max_reply_bytes.min(max_reply_bytes);
        let asker = Asker::new(self.client(), &cfg, self.budget(), role, phase).structured(schema);
        asker.ask(system, data, |v: Value| Ok(v)).await
    }
}

impl Root<'_> {
    /// Runs the root on `payload` with Phase 5's dispatch and checks (D44 c), then has J
    /// judge it: the failure reason, or `None` when both pass. A run whose evidence is byte
    /// for byte one J already passed in this validation passes with no J call and no
    /// reservation (D56); only passes are kept. Before J (and that reuse), the run must have
    /// stored only its planned output (M5/13 A6, every stage) and, with `answer` (Stage 1 only:
    /// the seed values), an answer that passes serve's answer rule against that contract
    /// (M5/13 A2): a failure is [`RootFailReason::OutputsRefused`] (D72 a).
    async fn check(
        &mut self,
        stage: RootStage,
        payload: Outputs,
        answer: Option<&Contract>,
    ) -> Result<Option<RootFailReason>, RootError> {
        let registry = self.library.registry();
        let run = run_function(
            self.function,
            &self.module,
            payload,
            self.env,
            registry,
            false,
        );
        let run = run.await.map_err(|e| match e {
            RunError::Host(source) => RootError::Host { source },
            // Not produced here (`fixed_payload` is off); a host fault if it ever were.
            RunError::FixedPayload(e) => RootError::Host {
                source: HostFault::Exec(e),
            },
            RunError::CostCap(source) => RootError::CostCap {
                phase: Phase::Primitive { stage: Some(stage) },
                source: Box::new(source),
            },
        });
        let run = match run? {
            Ok(run) => run,
            Err(feedback) => return Ok(Some(RootFailReason::RunFailed { feedback })),
        };
        let feedback = root_run_feedback(self.function, answer, &run);
        if !feedback.is_empty() {
            return Ok(Some(RootFailReason::OutputsRefused { feedback }));
        }
        let evidence = evidence(&run);
        if evidence.as_ref().is_some_and(|e| self.passed.contains(e)) {
            return Ok(None);
        }
        let verdict = self.judge.judge(&run, &self.reference).await;
        Ok(match verdict.map_err(model_error)? {
            Verdict::Pass => {
                self.passed.extend(evidence);
                None
            }
            Verdict::Fail { member, critiques } => {
                Some(RootFailReason::JudgeFailed { member, critiques })
            }
        })
    }
}

/// D56's evidence: the run as J's request carries it (its `function` member: description,
/// input values, outputs, narration), serialised, so values are compared as written (`3` is
/// not `3.0`, `0.0` is not `-0.0`). Plain data, so serialising cannot fail; if it did, the
/// run has no evidence and J judges it.
fn evidence(run: &CandidateRun) -> Option<Vec<u8>> {
    serde_json::to_vec(run).ok()
}

/// T's positional `values` as the payload (D61 e): `values[k-1]` under the k-th parameter's
/// description, records decoded ([`crate::reply::decode_value`]). A wrong count or a repeated
/// record name is a problem, re-asked (D61 f 3: no subset schema states a length).
fn extracted(values: Vec<Value>, specs: &[ParameterSpec]) -> (Outputs, Vec<String>) {
    let (n, want) = (values.len(), specs.len());
    let mut problems = Vec::new();
    if n != want {
        let p = format!(
            "there are {n} values, but {want} parameters: write one value per parameter, in order"
        );
        problems.push(p);
    }
    let mut out = Outputs::new();
    // Values are counted from 1 in problems, as Phase 3's slots are.
    for (k, (spec, value)) in specs.iter().zip(values).enumerate() {
        match crate::reply::decode_value(value, &format!("value {}", k + 1)) {
            Ok(value) => drop(out.insert(spec.description.clone(), value)),
            Err(problem) => problems.push(problem),
        }
    }
    (out, problems)
}

/// A T or J [`PhaseError`]: a build-budget refusal is its own error (D43 f).
fn model_error(e: PhaseError) -> RootError {
    match e {
        PhaseError::CostCap { phase, source } => RootError::CostCap {
            phase,
            source: Box::new(source),
        },
        e => RootError::Model {
            source: Box::new(e),
        },
    }
}

/// Why [`EntryPoints::register`] failed; the registry is unchanged.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EntryPointError {
    /// A key is already registered (D13) or embedding failed.
    #[error("entry points: {0}")]
    Registry(#[from] RegistryError),
    /// The blocking registration task panicked or was cancelled.
    #[error("entry points: a blocking task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

/// The cache's entry-point registry (§2.2.1 registration, §2.2.2 IS1; D44 h): the template
/// and the raw query of every validated root, each resolving to its shared [`EntryRecord`].
///
/// Registration is copy-on-write (as D41 e): the shared registry is never changed; a copy
/// with both keys replaces it only once both are in. A clone of [`Self::registry`] held
/// elsewhere keeps seeing the registry as it was.
#[derive(Debug, Clone)]
pub struct EntryPoints {
    registry: Arc<DescriptionRegistry<Arc<EntryRecord>>>,
}

impl EntryPoints {
    /// An empty registry that embeds with `embedder` and resolves at `min_score` (IS1's
    /// threshold, D8, D13).
    ///
    /// # Errors
    /// As [`DescriptionRegistry::new`]: a threshold outside `[-1, 1]` or NaN.
    pub fn new(embedder: Arc<dyn Embedder>, min_score: f32) -> Result<Self, RegistryError> {
        let registry = DescriptionRegistry::new(embedder, min_score)?;
        Ok(Self {
            registry: Arc::new(registry),
        })
    }

    /// Entry points re-registered by the store's loader (D45 d) from a manifest it checked:
    /// the only path that registers keys without a [`ValidatedRoot`], crate-private.
    pub(crate) fn from_registry(registry: DescriptionRegistry<Arc<EntryRecord>>) -> Self {
        Self {
            registry: Arc::new(registry),
        }
    }

    /// The current registry, for resolving (exact or by similarity).
    pub fn registry(&self) -> &Arc<DescriptionRegistry<Arc<EntryRecord>>> {
        &self.registry
    }

    /// Registers `root` under its template and its raw query, both resolving to one record.
    /// All-or-nothing: on a duplicate key (either one), an embedding error, a panicked task or
    /// a dropped future the registry is unchanged. The embedding runs in a blocking task.
    pub async fn register(&mut self, root: &ValidatedRoot) -> Result<(), EntryPointError> {
        let current = Arc::clone(&self.registry);
        let record = Arc::new(EntryRecord::clone(&root.record));
        let query = root.query.clone();
        let next = tokio::task::spawn_blocking(move || {
            let mut next = DescriptionRegistry::clone(&current);
            next.register(record.template.clone(), Arc::clone(&record))?;
            next.register(query, record)?;
            Ok::<_, RegistryError>(next)
        })
        .await??;
        self.registry = Arc::new(next);
        Ok(())
    }
}

#[cfg(test)]
mod tests;

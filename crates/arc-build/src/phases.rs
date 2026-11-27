//! [`Builder`]: B's analysis phases (§2.2.1 Phases 1–4) over [`LlmClient`], with the host's
//! parse → validate → re-ask loop (D37).

use std::sync::Arc;

use arc_llm::wire::{
    CacheControl, ContentBlock, InputBlock, Message, MessageRole, StopReason, SystemBlock,
};
use arc_llm::{ConfigError as LlmConfigError, JsonSchema, LlmClient, Role};
use serde::Serialize;
use serde::de::{DeserializeOwned, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value, json};

use crate::artifacts::{
    Analysis, Contracts, Decomposition, Isolation, Parameters, ParametersReply, Plan, PlanReply,
    ToolDescription,
};
use crate::config::{BuilderConfig, ConfigError};
use crate::cost::BuildBudget;
use crate::error::{Phase, PhaseError};
use crate::reply::{Schemas, parse_reply, sole_text};
use crate::summary::{PhaseTimer, Recorder};
use crate::{prompts, validate};

/// Most problems listed in a re-ask or a [`PhaseError`]; the rest are counted in one line.
pub const MAX_PROBLEMS: usize = 20;

/// What the re-ask echoes as B's turn when its reply had no text (an empty assistant turn is
/// not a valid request).
pub(crate) const EMPTY_REPLY: &str = "(empty reply)";

/// Runs B's analysis phases. Every call goes through the shared [`LlmClient`] with
/// `Role::Builder` and that role's config (model, effort, `max_tokens`; D9), so the budget
/// guard covers all of them, and each is metered against the build's `budget` (D43).
#[derive(Debug, Clone)]
pub struct Builder {
    client: Arc<LlmClient>,
    config: BuilderConfig,
    budget: Arc<BuildBudget>,
    /// The reply schemas of B's Phases 1–4 and T, built and checked in [`Self::new`], before
    /// any call (D61 b, e).
    schemas: Arc<Schemas>,
    /// The 0-based build attempt from the second one on (D46 c), in Phase 1's data section.
    attempt: Option<u8>,
    /// The build's summary (D66), when `build_cache` runs it: phase times, Phase 5 tries and
    /// root-validation stages are recorded into it.
    recorder: Option<Arc<Recorder>>,
}

impl Builder {
    /// A builder over `client` whose calls are metered against `budget` (the build's one
    /// budget, shared with its [`crate::Judge`]); fails if `config` is invalid
    /// ([`BuilderConfig::validate`]) or its `max_build_cost` is not the budget's cap. Builds
    /// and checks every reply schema of B's Phases 1–4 and T here, before any call (D61 b).
    pub fn new(
        client: Arc<LlmClient>,
        config: BuilderConfig,
        budget: Arc<BuildBudget>,
    ) -> Result<Self, ConfigError> {
        budget.check(&config)?;
        let schemas = Schemas::new(config.max_depth).map_err(|e| ConfigError::Schema(e.into()))?;
        let schemas = Arc::new(schemas);
        Ok(Self {
            client,
            config,
            budget,
            schemas,
            attempt: None,
            recorder: None,
        })
    }

    /// The reply schemas (D61 e).
    pub(crate) fn schemas(&self) -> &Schemas {
        &self.schemas
    }

    /// Refuses a B or T model (or D17 fallback) that does not support structured outputs
    /// (D61 c), with no call: the driver runs it before a build's first paid call, so a T
    /// misconfiguration is not found only after B's paid phases.
    pub(crate) fn check_models(&self) -> Result<(), PhaseError> {
        let checks = [
            (Role::Builder, Phase::Isolation),
            (Role::Target, Phase::Extraction { round: 0 }),
        ];
        check_structured(&self.client, &checks, &self.schemas.isolation)
    }

    /// This builder for the 0-based build `attempt` (D46 c): from the second attempt on, Phase
    /// 1's data section carries `attempt`, so each attempt has its own record/replay fixture
    /// and first attempts stay byte-identical. Host-written, never read from a model.
    pub(crate) fn for_attempt(&self, attempt: u8) -> Self {
        let mut b = self.clone();
        b.attempt = (attempt > 0).then_some(attempt);
        b
    }

    /// This builder recording into `recorder` (D66).
    pub(crate) fn with_recorder(mut self, recorder: Arc<Recorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// Times `phase` in the build summary from now until the guard is dropped (D66).
    fn phase_timer(&self, phase: Phase) -> Option<PhaseTimer<'_>> {
        self.recorder.as_deref().map(|r| r.phase(phase))
    }

    /// Runs `f` on the build's summary recorder, if any (D66).
    pub(crate) fn note(&self, f: impl FnOnce(&Recorder)) {
        if let Some(r) = &self.recorder {
            f(r);
        }
    }

    /// The reply schema `phase` sends (D61 e), read-only: Phases 1–4 and T's extraction (any
    /// round); `None` for any other phase (J's is [`crate::Judge::reply_schema`]). For the
    /// `live-lite` report (D62); the phases always send the schemas built in [`Self::new`].
    pub fn reply_schema(&self, phase: Phase) -> Option<&JsonSchema> {
        let s = &self.schemas;
        match phase {
            Phase::Isolation => Some(&s.isolation),
            Phase::Decomposition => Some(&s.decomposition),
            Phase::Parameters => Some(&s.parameters),
            Phase::Planning => Some(&s.plan),
            Phase::Extraction { .. } => Some(&s.extraction),
            Phase::Judge { .. }
            | Phase::Implementation
            | Phase::Equivalence
            | Phase::Primitive { .. } => None,
        }
    }

    /// The build budget its calls are metered against (D43 g: spent and reserved).
    pub fn budget(&self) -> &Arc<BuildBudget> {
        &self.budget
    }

    /// The config in use.
    pub fn config(&self) -> &BuilderConfig {
        &self.config
    }

    /// The shared client.
    pub(crate) fn client(&self) -> &LlmClient {
        &self.client
    }

    /// Whether the seed match must withhold Phase 3's `template` from its problem (D68 b, d):
    /// B's client's scan (the markers and its live key) on any of D68 b's forms. Phase 3 and
    /// root validation's input check use this one scan.
    pub(crate) fn template_secret(&self, template: &str) -> bool {
        validate::flagged_in_any_form(&|t| self.client.may_contain_secret(t), template)
    }

    /// All four phases in order (§2.2.1 Phases 1–4). `tools` are the source model's tool
    /// descriptions (empty in the demo).
    pub async fn analyze(
        &self,
        query: &str,
        transcript: &str,
        tools: &[ToolDescription],
    ) -> Result<Analysis, PhaseError> {
        let isolation = self.isolate(query, transcript).await?;
        let decomposition = self.decompose(query, transcript, &isolation).await?;
        let (parameters, contracts) = self
            .recognize_parameters(query, &isolation, &decomposition)
            .await?;
        let plan = self
            .plan(transcript, &isolation, &decomposition, &parameters, tools)
            .await?;
        Ok(Analysis {
            isolation,
            decomposition,
            parameters,
            contracts,
            plan,
        })
    }

    /// §2.2.1 Phase 1, input–output isolation: B separates the user input and the final
    /// answer from S's visible solution `transcript` (D20).
    #[tracing::instrument(name = "isolate", level = "info", skip_all)]
    #[allow(
        tail_expr_drop_order,
        reason = "the phase timer may end before or after the reply's temporaries"
    )]
    pub async fn isolate(&self, query: &str, transcript: &str) -> Result<Isolation, PhaseError> {
        let phase = Phase::Isolation;
        let _timer = self.phase_timer(phase);
        self.check_texts(phase, query, transcript)?;
        let mut data = json!({ "query": query, "transcript": transcript });
        if let Some(attempt) = self.attempt {
            data["attempt"] = json!(attempt);
        }
        let check = |iso: Isolation| {
            let problems = validate::isolation(&iso, &self.config);
            checked((iso, problems))
        };
        let schema = &self.schemas.isolation;
        self.run(phase, prompts::ISOLATION, schema, &data, check)
            .await
    }

    /// §2.2.1 Phase 2, decomposition: S's reasoning as a hierarchy of imperative operations
    /// with their basic inputs, given the Phase 1 isolation.
    #[tracing::instrument(name = "decompose", level = "info", skip_all)]
    #[allow(
        tail_expr_drop_order,
        reason = "the phase timer may end before or after the reply's temporaries"
    )]
    pub async fn decompose(
        &self,
        query: &str,
        transcript: &str,
        isolation: &Isolation,
    ) -> Result<Decomposition, PhaseError> {
        let phase = Phase::Decomposition;
        let _timer = self.phase_timer(phase);
        self.check_texts(phase, query, transcript)?;
        let problems = validate::isolation(isolation, &self.config);
        self.check_artifact(phase, "isolation", isolation, problems)?;
        let data = json!({ "query": query, "transcript": transcript, "isolation": isolation });
        let check = |d: Decomposition| {
            let problems = validate::decomposition(&d, &self.config);
            checked((d, problems))
        };
        let (task, schema) = (prompts::decomposition(self.config.max_depth), &self.schemas);
        self.run(phase, &task, &schema.decomposition, &data, check)
            .await
    }

    /// §2.2.1 Phase 3, parameter recognition: the template `q({{1}}, …, {{n}})` and its
    /// parameters, from the isolated input and the decomposition, with their contracts (D67 a:
    /// kinds, shapes, bounds, conditions and the answer's contract, checked by
    /// [`validate::contracts`] and re-asked like D37's other problems). A blank `valid_range`
    /// comes back as the empty string (D57 h). `query` is the raw query the entry is
    /// registered under: the template filled with its values must give it back (D68 d,
    /// [`validate::parameters_seeded`]); it is not sent, so the request is unchanged.
    #[tracing::instrument(name = "recognize_parameters", level = "info", skip_all)]
    #[allow(
        tail_expr_drop_order,
        reason = "the phase timer may end before or after the reply's temporaries"
    )]
    pub async fn recognize_parameters(
        &self,
        query: &str,
        isolation: &Isolation,
        decomposition: &Decomposition,
    ) -> Result<(Parameters, Contracts), PhaseError> {
        let phase = Phase::Parameters;
        let _timer = self.phase_timer(phase);
        let problems = validate::isolation(isolation, &self.config);
        self.check_artifact(phase, "isolation", isolation, problems)?;
        let problems = validate::decomposition(decomposition, &self.config);
        self.check_artifact(phase, "decomposition", decomposition, problems)?;
        // The raw query is not sent, but the seed match reads it (D68 d): within its cap.
        check_len(phase, "query", query, self.config.max_query_bytes)?;
        let data = json!({ "input": isolation.input, "decomposition": decomposition });
        let check = |reply: ParametersReply| {
            let (mut p, contracts, mut problems) = validate::contract::split(reply);
            let mut decoded = true;
            for (i, param) in p.parameters.iter_mut().enumerate() {
                let what = format!("parameter {{{{{}}}}} value", i + 1);
                match crate::reply::decode_value(param.value.take(), &what) {
                    Ok(value) => param.value = value,
                    Err(problem) => {
                        problems.push(problem);
                        decoded = false;
                    }
                }
            }
            problems.extend(validate::parameters_for(&p, &isolation.input, &self.config));
            // A value that did not decode is not also checked against its contract.
            if let Some(c) = contracts.as_ref().filter(|_| decoded) {
                problems.extend(validate::contracts(c, &p, isolation));
            }
            // D68 d, last: only an otherwise valid reply is matched against the query, so a
            // re-ask carries one kind of problem at a time. Integer seeds are canonicalised
            // only below; the renderer already writes a whole float within ±2^53 as the
            // integer canonicalisation gives (`1.0` → `1`), so root validation's re-check
            // renders the same text.
            if problems.is_empty() {
                // A template that may hold a secret is not quoted back (D68 b, d).
                let secret = |t: &str| self.template_secret(t);
                problems = validate::seed_match(&p, query, self.config.max_query_bytes, &secret);
            }
            for param in &mut p.parameters {
                param.valid_range = validate::canonical_range(&param.valid_range).to_owned();
            }
            match contracts {
                Some(c) if problems.is_empty() => {
                    // Integer seeds as JSON integers (D67 a, B4): Stage 1 runs on them.
                    for (param, contract) in p.parameters.iter_mut().zip(&c.parameters) {
                        validate::contract::canonicalize(contract, &mut param.value);
                    }
                    // 09a A1: Phase 4 measures the parameters as the host serialises them
                    // (`1e3` is `1000.0`), so what is accepted here passes that check.
                    let (len, cap) = (artifact_len(&p), self.config.max_reply_bytes);
                    if len > cap {
                        return Err(vec![format!(
                            "the parameters are {len} bytes as the host sends them on (numbers \
                             written out in full, e.g. 1e3 as 1000.0), over the cap of {cap} \
                             bytes: shorten them or write numbers in plain form"
                        )]);
                    }
                    Ok((p, c))
                }
                _ => Err(problems),
            }
        };
        let schema = &self.schemas.parameters;
        self.run(phase, prompts::PARAMETERS, schema, &data, check)
            .await
    }

    /// §2.2.1 Phase 4, planning: functions, bottom-up order and root at the configured
    /// granularity (D8), from the transcript, the decomposition, the parameters and the
    /// source model's `tools`. The plan must not depend on the parameters' concrete values.
    /// `isolation` is only checked (Phase 3's rules need its input, D57 f), not sent.
    #[tracing::instrument(name = "plan", level = "info", skip_all)]
    #[allow(
        tail_expr_drop_order,
        reason = "the phase timer may end before or after the reply's temporaries"
    )]
    pub async fn plan(
        &self,
        transcript: &str,
        isolation: &Isolation,
        decomposition: &Decomposition,
        parameters: &Parameters,
        tools: &[ToolDescription],
    ) -> Result<Plan, PhaseError> {
        let phase = Phase::Planning;
        let _timer = self.phase_timer(phase);
        check_len(
            phase,
            "transcript",
            transcript,
            self.config.max_transcript_bytes,
        )?;
        let problems = validate::isolation(isolation, &self.config);
        self.check_artifact(phase, "isolation", isolation, problems)?;
        let problems = validate::decomposition(decomposition, &self.config);
        self.check_artifact(phase, "decomposition", decomposition, problems)?;
        let problems = validate::parameters_for(parameters, &isolation.input, &self.config);
        self.check_artifact(phase, "parameters", parameters, problems)?;
        self.check_artifact(phase, "tools", tools, Vec::new())?;
        let granularity = self.config.granularity;
        let data = json!({
            "transcript": transcript,
            "decomposition": decomposition,
            "parameters": parameters,
            "tools": tools,
            "granularity": granularity,
        });
        let check = |reply: PlanReply| {
            let plan = reply.at(granularity);
            let problems = validate::plan(&plan, parameters, &self.config);
            checked((plan, problems))
        };
        self.run(phase, prompts::PLANNING, &self.schemas.plan, &data, check)
            .await
    }

    /// Query and transcript: non-blank and within their caps.
    fn check_texts(&self, phase: Phase, query: &str, transcript: &str) -> Result<(), PhaseError> {
        check_len(phase, "query", query, self.config.max_query_bytes)?;
        check_len(
            phase,
            "transcript",
            transcript,
            self.config.max_transcript_bytes,
        )
    }

    /// An earlier artifact: valid, and no larger than a B reply could have made it. Its
    /// problems are prefixed with `what`, except counting lines ([`more_line`]), which stay as
    /// they are so [`summarize`] keeps their exact count (D57 e).
    fn check_artifact(
        &self,
        phase: Phase,
        what: &'static str,
        artifact: &(impl Serialize + ?Sized),
        problems: Vec<String>,
    ) -> Result<(), PhaseError> {
        if !problems.is_empty() {
            let prefix = |p: String| {
                if counted(&p).is_some() {
                    p
                } else {
                    format!("{what}: {p}")
                }
            };
            let problems = problems.into_iter().map(prefix);
            let problems = summarize(problems.collect(), self.config.max_reply_bytes);
            return Err(PhaseError::InvalidInput { phase, problems });
        }
        let len = artifact_len(artifact);
        let cap = self.config.max_reply_bytes;
        if len > cap {
            return Err(PhaseError::InputTooLarge {
                phase,
                what,
                len,
                cap,
            });
        }
        Ok(())
    }

    /// Ask B with the phase's `task` and reply `schema` (D61), through the shared re-ask loop
    /// ([`Asker`]).
    async fn run<R: DeserializeOwned, T>(
        &self,
        phase: Phase,
        task: &str,
        schema: &JsonSchema,
        data: &Value,
        check: impl Fn(R) -> Result<T, Vec<String>>,
    ) -> Result<T, PhaseError> {
        let asker = Asker::new(
            &self.client,
            &self.config,
            &self.budget,
            Role::Builder,
            phase,
        )
        .structured(schema)
        .caching(Caching::Off);
        asker
            .ask(prompts::structured_system(task), data, check)
            .await
    }
}

/// The bytes an earlier artifact takes as the host serialises it, the measure of
/// [`Builder::check_artifact`] (and of Phase 3's own check, 09a A1). The artifact types hold
/// only strings, numbers, bools and JSON values, so serialising cannot fail; a failure would
/// still be refused, as too large.
fn artifact_len(artifact: &(impl Serialize + ?Sized)) -> usize {
    serde_json::to_string(artifact).map_or(usize::MAX, |s| s.len())
}

/// `value` when `problems` is empty, else the problems ([`Asker::ask`]'s check).
pub(crate) fn checked<T>((value, problems): (T, Vec<String>)) -> Result<T, Vec<String>> {
    problems.is_empty().then_some(value).ok_or(problems)
}

/// One model role's parse -> validate -> re-ask loop (D37), shared by B's phases and the judge
/// J (D38): every call uses `role` and that role's config and goes through
/// [`LlmClient::complete`] (the budget guard), after reserving its maximum cost against the
/// build `budget` (D43).
pub(crate) struct Asker<'a> {
    client: &'a LlmClient,
    config: &'a BuilderConfig,
    budget: &'a BuildBudget,
    role: Role,
    phase: Phase,
    reply: Reply<'a>,
    caching: Caching,
}

/// Where an [`Asker`]'s requests ask for prompt caching (D70 c).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Caching {
    /// As the role's config builds the request: its `cache_ttl` as top-level (automatic)
    /// caching. J, T and S calls.
    Role,
    /// No caching at all: B's Phases 1-4, each of whose system prompts is sent once per build
    /// attempt, so nothing they write is read back.
    Off,
    /// One breakpoint, on the system prompt, with the role's `cache_ttl` (none when it is
    /// unset), and no top-level caching: B's Phase 5, whose system prompt is the same bytes
    /// for every function and try while each data message is new.
    System,
}

/// How [`Asker`] reads a reply: D37's free-form parse (Phase 5, D61 g), with an optional
/// top-level field exempt from the positional check, or a schema-enforced reply (D61).
#[derive(Clone, Copy)]
enum Reply<'a> {
    /// D37's parse; the field, if any, holds free JSON.
    Free(Option<&'static str>),
    /// The structured path: the request carries the schema, the reply is checked against it.
    Schema(&'a JsonSchema),
}

impl<'a> Asker<'a> {
    pub(crate) fn new(
        client: &'a LlmClient,
        config: &'a BuilderConfig,
        budget: &'a BuildBudget,
        role: Role,
        phase: Phase,
    ) -> Self {
        Self {
            client,
            config,
            budget,
            role,
            phase,
            reply: Reply::Free(None),
            caching: Caching::Role,
        }
    }

    /// The same, with its requests' prompt caching set by `caching` (D70 c).
    pub(crate) fn caching(mut self, caching: Caching) -> Self {
        self.caching = caching;
        self
    }

    /// The same, for a structured call (D61): every request carries `schema` (re-asks too, so
    /// a re-ask's prefix is the first request's), and every reply passes the structural check first
    /// ([`sole_text`], [`parse_reply`]); a reply that fails it ends the call with
    /// [`PhaseError::Schema`], no re-ask (D61 f 2). Only problems of the host's own rules are
    /// re-asked (D61 f 3).
    pub(crate) fn structured(mut self, schema: &'a JsonSchema) -> Self {
        self.reply = Reply::Schema(schema);
        self
    }

    /// The same, unstructured, with the top-level field `key` of every reply exempt from the
    /// positional check (its value is free JSON: Phase 5's `test_inputs`, D57 a).
    pub(crate) fn with_free_field(mut self, key: &'static str) -> Self {
        self.reply = Reply::Free(Some(key));
        self
    }

    /// Ask, then parse and validate the reply; re-ask with the reply and its problems at most
    /// `max_format_retries` times (the problems in the re-ask's data section, D57 c). `check`
    /// turns the parsed reply into the result, or its problems ([`checked`]). Client errors,
    /// truncation, oversized replies and build-budget refusals end the loop at once. Every
    /// reply is charged to the budget before it is inspected; a client error, or a dropped
    /// future, charges the call's full estimate (D43 c).
    pub(crate) async fn ask<R: DeserializeOwned, T>(
        &self,
        system: String,
        data: &Value,
        check: impl Fn(R) -> Result<T, Vec<String>>,
    ) -> Result<T, PhaseError> {
        let phase = self.phase;
        let role = self.client.roles().get(self.role);
        let breakpoint = match self.caching {
            Caching::System => role.cache_ttl.map(CacheControl::from),
            Caching::Role | Caching::Off => None,
        };
        let system = vec![SystemBlock {
            text: system,
            cache_control: breakpoint,
        }];
        let mut messages = vec![Message::user(prompts::data_message(data))];
        let max_attempts = 1 + self.config.max_format_retries;
        let mut attempts = 0;
        loop {
            attempts += 1;
            let (sys, msgs) = (system.clone(), messages.clone());
            let mut req = match self.reply {
                Reply::Schema(schema) => {
                    structured_request(self.client, self.role, phase, sys, msgs, schema)?
                }
                Reply::Free(_) => (role.request(sys, msgs))
                    .map_err(|source| PhaseError::Request { phase, source })?,
            };
            if self.caching != Caching::Role {
                req.cache_control = None;
            }
            let reservation = (self.budget.reserve(self.role, &req))
                .map_err(|source| PhaseError::CostCap { phase, source })?;
            let resp = self.client.complete(self.role, req).await;
            reservation.settle_outcome(&resp);
            let resp = resp.map_err(|source| PhaseError::Llm { phase, source })?;
            if resp.stop_reason == StopReason::MaxTokens {
                return Err(PhaseError::Truncated { phase });
            }
            let cap = self.config.max_reply_bytes;
            let too_large = |len| PhaseError::ReplyTooLarge { phase, len, cap };
            let schema_error = |problem| PhaseError::Schema { phase, problem };
            // Structured: the block structure and the size on the borrowed blocks, never a
            // joined copy (D61 f 2); Phase 5 keeps D37's joined text.
            let (parsed, blank) = match self.reply {
                Reply::Schema(schema) => {
                    let text = sole_text(&resp).map_err(schema_error)?;
                    if text.len() > cap {
                        return Err(too_large(text.len()));
                    }
                    let value = parse_reply(text, schema).map_err(schema_error)?;
                    // The value matched the schema, which mirrors `R`; a mismatch would be a
                    // host bug (schema drift), still refused as structural.
                    let parsed = serde_json::from_value::<R>(value).map_err(|e| {
                        let e = validate::quote(&e.to_string());
                        schema_error(format!("the reply does not fit the host's type: {e}"))
                    })?;
                    (Ok(parsed), false)
                }
                Reply::Free(free) => {
                    let text = resp.text();
                    if text.len() > cap {
                        return Err(too_large(text.len()));
                    }
                    (parse_artifact::<R>(&text, free), text.trim().is_empty())
                }
            };
            let problems = match parsed.map(&check) {
                Ok(Ok(artifact)) => return Ok(artifact),
                Ok(Err(problems)) => problems,
                Err(problem) => vec![problem],
            };
            let problems = summarize(problems, cap);
            if attempts >= max_attempts {
                return Err(PhaseError::Invalid {
                    phase,
                    attempts,
                    problems,
                });
            }
            let content = if blank {
                vec![text_block(EMPTY_REPLY.to_owned())]
            } else {
                resp.content
                    .into_iter()
                    .map(ContentBlock::into_input)
                    .collect()
            };
            messages.push(Message {
                role: MessageRole::Assistant,
                content,
            });
            messages.push(Message {
                role: MessageRole::User,
                content: vec![text_block(prompts::reask(&problems))],
            });
        }
    }
}

/// `role`'s structured request (D61 a, c): a model or D17 fallback outside the supported set is
/// [`PhaseError::StructuredUnsupported`], which does not echo the model string (it could hold
/// a misplaced secret, B10); any other refusal is [`PhaseError::Request`], as for an
/// unstructured request. Nothing is reserved or sent.
pub(crate) fn structured_request(
    client: &LlmClient,
    role: Role,
    phase: Phase,
    system: Vec<SystemBlock>,
    messages: Vec<Message>,
    schema: &JsonSchema,
) -> Result<arc_llm::wire::MessagesRequest, PhaseError> {
    let config = client.roles().get(role);
    config
        .structured_request(system, messages, schema)
        .map_err(|source| match source {
            LlmConfigError::StructuredOutputUnsupported { .. } => {
                PhaseError::StructuredUnsupported { phase, role }
            }
            source => PhaseError::Request { phase, source },
        })
}

/// Refuses, with no call, a model (or D17 fallback) of any of `checks`' roles that does not
/// support structured outputs (D61 c); the driver runs it before a build's first paid call.
pub(crate) fn check_structured(
    client: &LlmClient,
    checks: &[(Role, Phase)],
    schema: &JsonSchema,
) -> Result<(), PhaseError> {
    (checks.iter()).try_for_each(|&(role, phase)| {
        structured_request(client, role, phase, Vec::new(), Vec::new(), schema).map(drop)
    })
}

/// A text input: within `cap` as sent (escaped, [`prompts::sent_text_len`], D52 g) and not
/// blank.
pub(crate) fn check_len(
    phase: Phase,
    what: &'static str,
    text: &str,
    cap: usize,
) -> Result<(), PhaseError> {
    if let Some(len) = prompts::over_cap(text, cap) {
        return Err(PhaseError::InputTooLarge {
            phase,
            what,
            len,
            cap,
        });
    }
    if text.trim().is_empty() {
        let problems = vec![format!("the {what} is empty")];
        return Err(PhaseError::InvalidInput { phase, problems });
    }
    Ok(())
}

fn text_block(text: String) -> InputBlock {
    InputBlock::Text {
        text,
        cache_control: None,
    }
}

/// Bytes of the re-ask's data object around its problems: `{"problems":[` and `]}` (D57 c).
const LIST_FRAME_BYTES: usize = r#"{"problems":[]}"#.len();

/// Room kept for the "… and N more problems" element: at most 42 bytes of text (a 20-digit
/// count), its two quotes and a comma.
const MORE_LINE_BYTES: usize = 48;

/// The most bytes as sent ([`prompts::sent_text_len`]) a problem may take for [`summarize`]
/// to keep it, first in the list, at the smallest `max_reply_bytes` (D57 d): the room after the
/// list frame and the count line, less its own two quotes and comma ([`sent_item_len`]). The
/// seed-match problem is budgeted to it (D68 d).
pub(crate) const LONE_PROBLEM_BYTES: usize =
    crate::config::MIN_REPLY_BYTES - LIST_FRAME_BYTES - MORE_LINE_BYTES - 3;

/// Bytes `p` takes as an element of the re-ask's list as sent: its escaped JSON string
/// ([`prompts::sent_text_len`]), its two quotes and one comma.
fn sent_item_len(p: &str) -> usize {
    prompts::sent_text_len(p).saturating_add(3)
}

/// The line counting `n` problems that are not listed (D57 c, e). Only the host writes it
/// (here, and Phase 3's template cap), and every other problem text starts with its own
/// subject, so a problem equal to this line is always such a count.
pub(crate) fn more_line(n: usize) -> String {
    format!("… and {n} more problems")
}

/// The count of a [`more_line`], if `p` is one.
fn counted(p: &str) -> Option<usize> {
    let n = p.strip_prefix("… and ")?.strip_suffix(" more problems")?;
    if n.bytes().all(|b| b.is_ascii_digit()) {
        n.parse().ok()
    } else {
        None
    }
}

/// At most [`MAX_PROBLEMS`] problems, at most `cap` bytes as sent: the re-ask's data object
/// `{"problems": [...]}` with every `<` escaped (D37, D57 c). Counting lines already in
/// `problems` ([`more_line`]: Phase 3's template cap, D57 e, or an earlier summary) are
/// folded into one exact count. When something is cut or counted, the kept problems fit in
/// `cap - LIST_FRAME_BYTES - MORE_LINE_BYTES` and one line counts the rest, so the whole list
/// still fits in `cap` for any `cap >= MIN_REPLY_BYTES` (D57 d). A problem larger than the
/// room left is dropped and counted, not cut.
fn summarize(problems: Vec<String>, cap: usize) -> Vec<String> {
    let mut omitted = 0_usize;
    let problems: Vec<String> = (problems.into_iter())
        .filter(|p| {
            let n = counted(p);
            omitted = omitted.saturating_add(n.unwrap_or(0));
            n.is_none()
        })
        .collect();
    let total = problems.len();
    let items = problems.iter().map(|p| sent_item_len(p));
    // The last element has no comma.
    let all = items.fold(LIST_FRAME_BYTES, usize::saturating_add) - usize::from(total > 0);
    if omitted == 0 && total <= MAX_PROBLEMS && all <= cap {
        return problems;
    }
    let budget = cap.saturating_sub(LIST_FRAME_BYTES + MORE_LINE_BYTES);
    let mut kept = Vec::new();
    let mut bytes = 0;
    for p in problems.into_iter().take(MAX_PROBLEMS) {
        let len = sent_item_len(&p);
        if bytes + len > budget {
            break;
        }
        bytes += len;
        kept.push(p);
    }
    let more = (total - kept.len()).saturating_add(omitted);
    kept.push(more_line(more));
    kept
}

const NO_JSON: &str = "no JSON artifact found: reply with one JSON object in a ```json block";
const MORE_THAN_ONE: &str =
    "more than one JSON block: write exactly one ```json block and no other JSON";

/// The one JSON artifact in `text`, then deserialised: the whole (trimmed) reply if it is a
/// JSON object, else the object in its only fenced block (tagged `json` or untagged). The
/// block's end is found by parsing, so a ```` ``` ```` inside a JSON string does not end it.
/// Rejected: no JSON; a second block or JSON next to the block; arrays where an artifact
/// object is expected (serde would read them as positional structs); unknown or missing
/// fields and wrong types. "JSON next to the block" is any `{` followed by `"` or `}`, or `[`
/// followed by `"`, `{`, `[` or `]`, in the prose around the block: prose that happens to
/// look like that (e.g. "an empty {} object") is a false rejection, which costs a re-ask but
/// never accepts a wrong artifact (accepted in review, D37). Then, in this order (D57 b): a
/// member name repeated in any object of the artifact (compared after unescaping; the first
/// repeat in document order is named); the positional check, which skips the top-level field
/// `free`, if any (free JSON: T's `parameters`, D44 f; Phase 5's `test_inputs`, D57 a); typed
/// deserialisation.
pub(crate) fn parse_artifact<R: DeserializeOwned>(
    text: &str,
    free: Option<&str>,
) -> Result<R, String> {
    let Unique { value, duplicate } = extract_json(text)?;
    if let Some(name) = duplicate {
        let name = validate::quote(&name);
        return Err(format!(
            "duplicate key {name} in the JSON artifact: write each member name once"
        ));
    }
    let problem = match &value {
        Value::Object(map) => (map.iter())
            .filter(|(key, _)| Some(key.as_str()) != free)
            .find_map(|(key, child)| positional_field(key, child)),
        _ => positional(&value),
    };
    if let Some(problem) = problem {
        return Err(problem);
    }
    serde_json::from_value(value).map_err(|e| format!("the JSON artifact does not match: {e}"))
}

/// The extracted JSON value of a reply, and the first member name repeated in one of its
/// objects (document order), if any (D57 b).
pub(crate) struct Unique {
    pub(crate) value: Value,
    pub(crate) duplicate: Option<String>,
}

/// D37's extraction rules; the value is parsed as a [`Unique`], so a duplicate is noted but
/// reported only after these rules pass.
fn extract_json(text: &str) -> Result<Unique, String> {
    const FENCE: &str = "```";
    let does_not_match = |e: serde_json::Error| format!("the JSON artifact does not match: {e}");
    let whole = text.trim();
    // A reply that starts with `{` is a bare object: parse it as one, so its own syntax error
    // is reported (even when a string in it holds ```).
    if whole.starts_with('{') {
        return match bare_object(whole) {
            Ok((value, rest)) => {
                if rest.trim().is_empty() {
                    Ok(value)
                } else if rest.contains(FENCE) || looks_like_json(rest) {
                    Err(MORE_THAN_ONE.to_owned())
                } else {
                    Err(
                        "text after the JSON object: reply with the object only, or put it \
                         in a ```json block"
                            .to_owned(),
                    )
                }
            }
            Err(e) => Err(does_not_match(e)),
        };
    }
    let Some(open) = text.find(FENCE) else {
        return Err(if whole.starts_with('[') {
            "the artifact must be a JSON object, not an array".to_owned()
        } else {
            NO_JSON.to_owned()
        });
    };
    if looks_like_json(&text[..open]) {
        return Err(MORE_THAN_ONE.to_owned());
    }
    let after = &text[open + FENCE.len()..];
    let tag_len = after.find(char::is_whitespace).unwrap_or(after.len());
    let tag = &after[..tag_len];
    if !matches!(tag, "json" | "") {
        let tag = validate::quote(tag);
        return Err(format!(
            "the fenced block is tagged {tag}: write one ```json block"
        ));
    }
    let body = &after[tag_len..];
    let mut stream = serde_json::Deserializer::from_str(body).into_iter::<Unique>();
    let value = match stream.next() {
        None => return Err("the ```json block is empty".to_owned()),
        Some(Err(e)) if e.is_eof() => return Err("unclosed ```json block".to_owned()),
        Some(Err(e)) => return Err(does_not_match(e)),
        Some(Ok(value)) => value,
    };
    let rest = body[stream.byte_offset()..].trim_start();
    let Some(tail) = rest.strip_prefix(FENCE) else {
        return Err(
            "the ```json block must hold exactly one JSON object and then close with ```"
                .to_owned(),
        );
    };
    if tail.contains(FENCE) || looks_like_json(tail) {
        return Err(MORE_THAN_ONE.to_owned());
    }
    if !value.value.is_object() {
        return Err("the artifact must be a JSON object".to_owned());
    }
    Ok(value)
}

/// The JSON object at the start of `text` (which starts with `{`), as a [`Unique`], and the
/// text after it: D37's bare-object parse, shared with the structured check (D61 f 2).
pub(crate) fn bare_object(text: &str) -> Result<(Unique, &str), serde_json::Error> {
    let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Unique>();
    let value = stream.next().unwrap_or_else(|| {
        Err(<serde_json::Error as serde::de::Error>::custom(
            "no JSON value",
        ))
    })?;
    Ok((value, &text[stream.byte_offset()..]))
}

impl<'de> serde::Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut duplicate = None;
        let value = UniqueSeed(&mut duplicate).deserialize(d)?;
        Ok(Self { value, duplicate })
    }
}

/// Builds a [`Value`] as `serde_json` does, noting the first repeated member name in
/// document order (D57 b). Recursion is bounded by `serde_json`'s nesting limit (128), memory
/// by the reply cap (D37).
struct UniqueSeed<'a>(&'a mut Option<String>);

impl<'de> DeserializeSeed<'de> for UniqueSeed<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for UniqueSeed<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::from(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::from(v))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Number::from_f64(v).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(UniqueSeed(&mut *self.0))? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut object = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if self.0.is_none() && object.contains_key(&key) {
                *self.0 = Some(key.clone());
            }
            let value = map.next_value_seed(UniqueSeed(&mut *self.0))?;
            object.insert(key, value);
        }
        Ok(Value::Object(object))
    }
}

/// Whether `s` has a `{` that opens a JSON object (followed by `"` or `}`) or a `[` that opens
/// a JSON array (followed by `"`, `{`, `[` or `]`), so prose such as `{{1}}` or `[1]` does not
/// count. The gap after the bracket is skipped as [`str::trim_start`] does (Unicode
/// whitespace); any prose, multibyte included, may surround it.
fn looks_like_json(s: &str) -> bool {
    s.char_indices().any(|(i, c)| {
        let next = || s[i + c.len_utf8()..].trim_start();
        match c {
            '{' => next().starts_with(['"', '}']),
            '[' => next().starts_with(['"', '{', '[', ']']),
            _ => false,
        }
    })
}

/// Fields whose elements are artifact structs (operations, parameters, functions).
const STRUCT_LISTS: [&str; 4] = ["operations", "children", "parameters", "functions"];

/// A problem if an artifact struct is written as an array (positional form). Parameter
/// `value`s are free JSON and are not visited. Recursion is bounded by `serde_json`'s nesting
/// limit (128), which the value already passed.
fn positional(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => map
            .iter()
            .find_map(|(key, child)| positional_field(key, child)),
        Value::Array(items) => items.iter().find_map(positional),
        _ => None,
    }
}

/// [`positional`] for one field of an object.
fn positional_field(key: &str, child: &Value) -> Option<String> {
    if key == "value" {
        return None;
    }
    if STRUCT_LISTS.contains(&key)
        && let Value::Array(items) = child
        && let Some(i) = items.iter().position(|e| !e.is_object())
    {
        return Some(format!("{key}[{i}] must be a JSON object"));
    }
    positional(child)
}

#[cfg(test)]
mod tests;

//! [`Builder`]: B's analysis phases (§2.2.1 Phases 1–4) over [`LlmClient`], with the host's
//! parse → validate → re-ask loop (D37).

use std::sync::Arc;

use arc_llm::wire::{ContentBlock, InputBlock, Message, MessageRole, StopReason, SystemBlock};
use arc_llm::{LlmClient, Role};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::artifacts::{
    Analysis, Decomposition, Isolation, Parameters, Plan, PlanReply, ToolDescription,
};
use crate::config::{BuilderConfig, ConfigError};
use crate::cost::BuildBudget;
use crate::error::{Phase, PhaseError};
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
    /// The 0-based build attempt from the second one on (D46 c), in Phase 1's data section.
    attempt: Option<u8>,
    /// Skips the parameter and plan validation of `implement` and `validate_root`
    /// ([`Self::analysis_problems`]): set only by [`Self::for_attempt`]. Such a builder must be
    /// given only the analysis its own `analyze` returned (Phases 3 and 4 checked it).
    trusts_analysis: bool,
}

impl Builder {
    /// A builder over `client` whose calls are metered against `budget` (the build's one
    /// budget, shared with its [`crate::Judge`]); fails if `config` is invalid
    /// ([`BuilderConfig::validate`]) or its `max_build_cost` is not the budget's cap.
    pub fn new(
        client: Arc<LlmClient>,
        config: BuilderConfig,
        budget: Arc<BuildBudget>,
    ) -> Result<Self, ConfigError> {
        budget.check(&config)?;
        Ok(Self {
            client,
            config,
            budget,
            attempt: None,
            trusts_analysis: false,
        })
    }

    /// This builder for the 0-based build `attempt` (D46 c): from the second attempt on, Phase
    /// 1's data section carries `attempt`, so each attempt has its own record/replay fixture
    /// and first attempts stay byte-identical. Host-written, never read from a model. Its
    /// `implement` and `validate_root` skip the parameter and plan validation: give them only
    /// the analysis this builder's own `analyze` returned, as the driver does.
    pub(crate) fn for_attempt(&self, attempt: u8) -> Self {
        let mut b = self.clone();
        b.attempt = (attempt > 0).then_some(attempt);
        b.trusts_analysis = true;
        b
    }

    /// An analysis's parameter and plan problems (D44 b); none when the builder trusts its
    /// analysis ([`Self::for_attempt`]).
    pub(crate) fn analysis_problems(&self, a: &Analysis) -> Vec<String> {
        if self.trusts_analysis {
            return Vec::new();
        }
        let mut problems = validate::parameters(&a.parameters, &self.config);
        problems.extend(validate::plan(&a.plan, &a.parameters, &self.config));
        problems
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
        let parameters = self
            .recognize_parameters(&isolation, &decomposition)
            .await?;
        let plan = self
            .plan(transcript, &decomposition, &parameters, tools)
            .await?;
        Ok(Analysis {
            isolation,
            decomposition,
            parameters,
            plan,
        })
    }

    /// §2.2.1 Phase 1, input–output isolation: B separates the user input and the final
    /// answer from S's visible solution `transcript` (D20).
    pub async fn isolate(&self, query: &str, transcript: &str) -> Result<Isolation, PhaseError> {
        let phase = Phase::Isolation;
        self.check_texts(phase, query, transcript)?;
        let mut data = json!({ "query": query, "transcript": transcript });
        if let Some(attempt) = self.attempt {
            data["attempt"] = json!(attempt);
        }
        self.run(phase, prompts::ISOLATION, &data, |iso: Isolation| {
            let problems = validate::isolation(&iso);
            (iso, problems)
        })
        .await
    }

    /// §2.2.1 Phase 2, decomposition: S's reasoning as a hierarchy of imperative operations
    /// with their basic inputs, given the Phase 1 isolation.
    pub async fn decompose(
        &self,
        query: &str,
        transcript: &str,
        isolation: &Isolation,
    ) -> Result<Decomposition, PhaseError> {
        let phase = Phase::Decomposition;
        self.check_texts(phase, query, transcript)?;
        let problems = validate::isolation(isolation);
        self.check_artifact(phase, "isolation", isolation, problems)?;
        let data = json!({ "query": query, "transcript": transcript, "isolation": isolation });
        self.run(phase, prompts::DECOMPOSITION, &data, |d: Decomposition| {
            let problems = validate::decomposition(&d, &self.config);
            (d, problems)
        })
        .await
    }

    /// §2.2.1 Phase 3, parameter recognition: the template `q({{1}}, …, {{n}})` and its
    /// parameters, from the isolated input and the decomposition.
    pub async fn recognize_parameters(
        &self,
        isolation: &Isolation,
        decomposition: &Decomposition,
    ) -> Result<Parameters, PhaseError> {
        let phase = Phase::Parameters;
        let problems = validate::isolation(isolation);
        self.check_artifact(phase, "isolation", isolation, problems)?;
        let problems = validate::decomposition(decomposition, &self.config);
        self.check_artifact(phase, "decomposition", decomposition, problems)?;
        let data = json!({ "input": isolation.input, "decomposition": decomposition });
        self.run(phase, prompts::PARAMETERS, &data, |p: Parameters| {
            let problems = validate::parameters(&p, &self.config);
            (p, problems)
        })
        .await
    }

    /// §2.2.1 Phase 4, planning: functions, bottom-up order and root at the configured
    /// granularity (D8), from the transcript, the decomposition, the parameters and the
    /// source model's `tools`. The plan must not depend on the parameters' concrete values.
    pub async fn plan(
        &self,
        transcript: &str,
        decomposition: &Decomposition,
        parameters: &Parameters,
        tools: &[ToolDescription],
    ) -> Result<Plan, PhaseError> {
        let phase = Phase::Planning;
        check_len(
            phase,
            "transcript",
            transcript,
            self.config.max_transcript_bytes,
        )?;
        let problems = validate::decomposition(decomposition, &self.config);
        self.check_artifact(phase, "decomposition", decomposition, problems)?;
        let problems = validate::parameters(parameters, &self.config);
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
        self.run(phase, prompts::PLANNING, &data, |reply: PlanReply| {
            let plan = reply.at(granularity);
            let problems = validate::plan(&plan, parameters, &self.config);
            (plan, problems)
        })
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

    /// An earlier artifact: valid, and no larger than a B reply could have made it.
    fn check_artifact(
        &self,
        phase: Phase,
        what: &'static str,
        artifact: &(impl Serialize + ?Sized),
        problems: Vec<String>,
    ) -> Result<(), PhaseError> {
        if !problems.is_empty() {
            let problems = problems.into_iter().map(|p| format!("{what}: {p}"));
            let problems = summarize(problems.collect(), self.config.max_reply_bytes);
            return Err(PhaseError::InvalidInput { phase, problems });
        }
        // The artifact types hold only strings, numbers, bools and JSON values, so
        // serialising cannot fail; a failure would still be refused, as too large.
        let len = serde_json::to_string(artifact).map_or(usize::MAX, |s| s.len());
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

    /// Ask B with the phase's `task`, through the shared re-ask loop ([`Asker`]).
    async fn run<R: DeserializeOwned, T>(
        &self,
        phase: Phase,
        task: &str,
        data: &Value,
        check: impl Fn(R) -> (T, Vec<String>),
    ) -> Result<T, PhaseError> {
        let asker = Asker::new(
            &self.client,
            &self.config,
            &self.budget,
            Role::Builder,
            phase,
        );
        let check = |reply| checked(check(reply));
        asker.ask(prompts::system(task), data, check).await
    }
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
    free: Option<&'static str>,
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
            free: None,
        }
    }

    /// The same, with the top-level field `key` of every reply exempt from the positional
    /// check (its value is free JSON: T's `parameters`, D44 f).
    pub(crate) fn with_free_field(mut self, key: &'static str) -> Self {
        self.free = Some(key);
        self
    }

    /// Ask, then parse and validate the reply; re-ask with the reply and its problems at most
    /// `max_format_retries` times. `check` turns the parsed reply into the result, or its
    /// problems ([`checked`]). Client errors, truncation, oversized replies and build-budget
    /// refusals end the loop at once. Every reply is charged to the budget before it is
    /// inspected; a client error, or a dropped future, charges the call's full estimate (D43 c).
    pub(crate) async fn ask<R: DeserializeOwned, T>(
        &self,
        system: String,
        data: &Value,
        check: impl Fn(R) -> Result<T, Vec<String>>,
    ) -> Result<T, PhaseError> {
        let phase = self.phase;
        let role = self.client.roles().get(self.role);
        let system = vec![SystemBlock::text(system)];
        let mut messages = vec![Message::user(prompts::data_message(data))];
        let max_attempts = 1 + self.config.max_format_retries;
        let mut attempts = 0;
        loop {
            attempts += 1;
            let req = role
                .request(system.clone(), messages.clone())
                .map_err(|source| PhaseError::Request { phase, source })?;
            let reservation = (self.budget.reserve(self.role, &req))
                .map_err(|source| PhaseError::CostCap { phase, source })?;
            let resp = self.client.complete(self.role, req).await;
            reservation.settle(resp.as_ref().ok());
            let resp = resp.map_err(|source| PhaseError::Llm { phase, source })?;
            if resp.stop_reason == StopReason::MaxTokens {
                return Err(PhaseError::Truncated { phase });
            }
            let text = resp.text();
            let cap = self.config.max_reply_bytes;
            if text.len() > cap {
                let len = text.len();
                return Err(PhaseError::ReplyTooLarge { phase, len, cap });
            }
            let problems = match parse_artifact::<R>(&text, self.free).map(&check) {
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
            let content = if text.trim().is_empty() {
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
            let listed = format!("- {}\n", problems.join("\n- "));
            messages.push(Message {
                role: MessageRole::User,
                content: vec![text_block(prompts::reask(&listed))],
            });
        }
    }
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

/// Room kept for the "… and N more problems" line (at most 41 bytes, plus "- " and a newline).
const MORE_LINE_BYTES: usize = 48;

/// Bytes `p` takes as a listed line ("- ", the text, a newline).
fn listed_len(p: &str) -> usize {
    p.len() + 3
}

/// At most [`MAX_PROBLEMS`] problems, at most `cap` bytes as listed (each line counted with
/// its "- " and newline). When something is cut, the kept problems fit in
/// `cap - MORE_LINE_BYTES` and one line counts the rest, so the whole list still fits in
/// `cap` for any `cap >= MORE_LINE_BYTES`.
fn summarize(problems: Vec<String>, cap: usize) -> Vec<String> {
    let total = problems.len();
    let all: usize = problems.iter().map(|p| listed_len(p)).sum();
    if total <= MAX_PROBLEMS && all <= cap {
        return problems;
    }
    let budget = cap.saturating_sub(MORE_LINE_BYTES);
    let mut kept = Vec::new();
    let mut bytes = 0;
    for p in problems.into_iter().take(MAX_PROBLEMS) {
        if bytes + listed_len(&p) > budget {
            break;
        }
        bytes += listed_len(&p);
        kept.push(p);
    }
    kept.push(format!("… and {} more problems", total - kept.len()));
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
/// never accepts a wrong artifact (accepted in review, D37). The top-level field `free`, if
/// any, is not checked for positional structs (free JSON, D44 f).
pub(crate) fn parse_artifact<R: DeserializeOwned>(
    text: &str,
    free: Option<&str>,
) -> Result<R, String> {
    let value = extract_json(text)?;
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

fn extract_json(text: &str) -> Result<Value, String> {
    const FENCE: &str = "```";
    let does_not_match = |e: serde_json::Error| format!("the JSON artifact does not match: {e}");
    let whole = text.trim();
    // A reply that starts with `{` is a bare object: parse it as one, so its own syntax error
    // is reported (even when a string in it holds ```).
    if whole.starts_with('{') {
        let mut stream = serde_json::Deserializer::from_str(whole).into_iter::<Value>();
        return match stream.next() {
            Some(Ok(value)) => {
                let rest = &whole[stream.byte_offset()..];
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
            Some(Err(e)) => Err(does_not_match(e)),
            None => Err(NO_JSON.to_owned()),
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
    let mut stream = serde_json::Deserializer::from_str(body).into_iter::<Value>();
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
    if !value.is_object() {
        return Err("the artifact must be a JSON object".to_owned());
    }
    Ok(value)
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
pub(crate) mod tests;

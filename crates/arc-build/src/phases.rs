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
use crate::error::{Phase, PhaseError};
use crate::{prompts, validate};

/// Runs B's analysis phases. Every call goes through the shared [`LlmClient`] with
/// `Role::Builder` and that role's config (model, effort, `max_tokens`; D9), so the budget
/// guard covers all of them.
#[derive(Debug, Clone)]
pub struct Builder {
    client: Arc<LlmClient>,
    config: BuilderConfig,
}

/// One phase's request, before it is sent.
struct Ask<'a> {
    phase: Phase,
    task: &'a str,
    data: Value,
}

impl Builder {
    /// A builder over `client`; fails if `config` is invalid ([`BuilderConfig::validate`]).
    pub fn new(client: Arc<LlmClient>, config: BuilderConfig) -> Result<Self, ConfigError> {
        config.validate()?;
        Ok(Self { client, config })
    }

    /// The config in use.
    pub fn config(&self) -> &BuilderConfig {
        &self.config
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
        let data = json!({ "query": query, "transcript": transcript });
        let ask = Ask {
            phase,
            task: prompts::ISOLATION,
            data,
        };
        self.run(ask, |iso: Isolation| {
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
        self.check_artifact(
            phase,
            "isolation",
            isolation,
            validate::isolation(isolation),
        )?;
        let data = json!({ "query": query, "transcript": transcript, "isolation": isolation });
        let ask = Ask {
            phase,
            task: prompts::DECOMPOSITION,
            data,
        };
        self.run(ask, |d: Decomposition| {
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
        self.check_artifact(
            phase,
            "isolation",
            isolation,
            validate::isolation(isolation),
        )?;
        let problems = validate::decomposition(decomposition, &self.config);
        self.check_artifact(phase, "decomposition", decomposition, problems)?;
        let data = json!({ "input": isolation.input, "decomposition": decomposition });
        let ask = Ask {
            phase,
            task: prompts::PARAMETERS,
            data,
        };
        self.run(ask, |p: Parameters| {
            let problems = validate::parameters(&p);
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
        Self::check_len(
            phase,
            "transcript",
            transcript,
            self.config.max_transcript_bytes,
        )?;
        let problems = validate::decomposition(decomposition, &self.config);
        self.check_artifact(phase, "decomposition", decomposition, problems)?;
        let problems = validate::parameters(parameters);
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
        let ask = Ask {
            phase,
            task: prompts::PLANNING,
            data,
        };
        self.run(ask, |reply: PlanReply| {
            let plan = reply.at(granularity);
            let problems = validate::plan(&plan, parameters, &self.config);
            (plan, problems)
        })
        .await
    }

    /// Query and transcript: non-blank and within their caps.
    fn check_texts(&self, phase: Phase, query: &str, transcript: &str) -> Result<(), PhaseError> {
        Self::check_len(phase, "query", query, self.config.max_query_bytes)?;
        Self::check_len(
            phase,
            "transcript",
            transcript,
            self.config.max_transcript_bytes,
        )
    }

    fn check_len(
        phase: Phase,
        what: &'static str,
        text: &str,
        cap: usize,
    ) -> Result<(), PhaseError> {
        if text.len() > cap {
            return Err(PhaseError::InputTooLarge {
                phase,
                what,
                len: text.len(),
                cap,
            });
        }
        if text.trim().is_empty() {
            let problems = vec![format!("the {what} is empty")];
            return Err(PhaseError::InvalidInput { phase, problems });
        }
        Ok(())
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
            let problems = problems
                .into_iter()
                .map(|p| format!("{what}: {p}"))
                .collect();
            return Err(PhaseError::InvalidInput { phase, problems });
        }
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

    /// Ask B, then parse and validate its reply; re-ask with the reply and its problems at
    /// most `max_format_retries` times. `check` turns the parsed reply into the artifact and
    /// its problems. Client errors, truncation and oversized replies end the phase at once.
    async fn run<R: DeserializeOwned, T>(
        &self,
        ask: Ask<'_>,
        check: impl Fn(R) -> (T, Vec<String>),
    ) -> Result<T, PhaseError> {
        let Ask { phase, task, data } = ask;
        let role = self.client.roles().get(Role::Builder);
        let system = vec![SystemBlock::text(prompts::system(task))];
        let mut messages = vec![Message::user(prompts::data_message(&data))];
        let max_attempts = 1 + self.config.max_format_retries;
        let mut attempts = 0;
        loop {
            attempts += 1;
            let req = role
                .request(system.clone(), messages.clone())
                .map_err(|source| PhaseError::Request { phase, source })?;
            let resp = self
                .client
                .complete(Role::Builder, req)
                .await
                .map_err(|source| PhaseError::Llm { phase, source })?;
            if resp.stop_reason == StopReason::MaxTokens {
                return Err(PhaseError::Truncated { phase });
            }
            let text = resp.text();
            let cap = self.config.max_reply_bytes;
            if text.len() > cap {
                let len = text.len();
                return Err(PhaseError::ReplyTooLarge { phase, len, cap });
            }
            let problems = match parse_artifact::<R>(&text) {
                Ok(reply) => {
                    let (artifact, problems) = check(reply);
                    if problems.is_empty() {
                        return Ok(artifact);
                    }
                    problems
                }
                Err(problem) => vec![problem],
            };
            if attempts >= max_attempts {
                return Err(PhaseError::Invalid {
                    phase,
                    attempts,
                    problems,
                });
            }
            let listed = cap_bytes(
                format!("- {}\n", problems.join("\n- ")),
                self.config.max_reply_bytes,
            );
            messages.push(Message {
                role: MessageRole::Assistant,
                content: resp
                    .content
                    .into_iter()
                    .map(ContentBlock::into_input)
                    .collect(),
            });
            messages.push(Message {
                role: MessageRole::User,
                content: vec![InputBlock::Text {
                    text: prompts::reask(&listed),
                    cache_control: None,
                }],
            });
        }
    }
}

/// The one JSON artifact in `text`: the content of its only ```` ```json ```` block, or else
/// the whole (trimmed) text. Unknown or missing fields and wrong types are serde errors.
fn parse_artifact<R: DeserializeOwned>(text: &str) -> Result<R, String> {
    const FENCE: &str = "```json";
    let json = match text.match_indices(FENCE).count() {
        0 => text.trim(),
        1 => {
            let start = text.find(FENCE).map_or(0, |i| i + FENCE.len());
            let rest = &text[start..];
            let end = rest
                .find("```")
                .ok_or_else(|| "unclosed ```json block".to_owned())?;
            rest[..end].trim()
        }
        n => {
            return Err(format!(
                "more than one ```json block ({n}); write exactly one"
            ));
        }
    };
    if json.is_empty() || !(json.starts_with('{') || json.starts_with('[')) {
        return Err(
            "no JSON artifact found: reply with one JSON object in a ```json block".to_owned(),
        );
    }
    serde_json::from_str(json).map_err(|e| format!("the JSON artifact does not match: {e}"))
}

/// `s` cut to at most `cap` bytes on a char boundary.
fn cap_bytes(mut s: String, cap: usize) -> String {
    if s.len() > cap {
        let mut end = cap;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

#[cfg(test)]
mod tests;

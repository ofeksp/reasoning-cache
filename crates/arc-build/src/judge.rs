//! [`Judge`]: the judge J of §2.2.1 Phase 5, as a committee that must be unanimous (§3.4,
//! D38).
//!
//! Phase 5 dispatches each candidate function with the original parameters and compares its
//! output to the matching transcript fragment, "validated by a judge J". The paper constructs
//! with a single J and evaluates with committees of two where "acceptance requires
//! unanimity" (§3.4); our committee size is [`BuilderConfig::judge_committee_size`]
//! (default 1). Members are independent calls, identical but for the member index, asked in order; the
//! first fail ends the committee, since unanimity is then out of reach and every member is a
//! paid call.
//!
//! Everything J sees about the run and the reference is model- or user-controlled text: it
//! goes only into the delimited data section, and J's system prompt says so ([`prompts`]).

use std::sync::Arc;

use arc_llm::{JsonSchema, LlmClient, Role};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{BuilderConfig, ConfigError};
use crate::cost::BuildBudget;
use crate::error::{Phase, PhaseError};
use crate::phases::{Asker, check_len, check_structured, checked};
use crate::{prompts, validate};

/// Most critiques one failing verdict may carry (D38).
pub const MAX_CRITIQUES: usize = 8;

/// What a candidate function did when run (§2.2.1 Phase 5): the input J judges.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CandidateRun {
    /// The function's description (its registry key).
    pub description: String,
    /// The inputs it was given, by description.
    pub inputs: Value,
    /// The outputs it stored, by description.
    pub outputs: Value,
    /// The narration trace it wrote (§2.2.2 IS4).
    pub narration: Vec<String>,
}

/// What J compares the run against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    /// S's visible solution (D20), holding the matching fragment.
    pub transcript: String,
    /// The expected answer, when known: Phase 1's expected output for the root in Phase 5
    /// (D41 d), the golden label in root validation (D44 c); `None` for a helper.
    pub expected_answer: Option<String>,
    /// Whether the question asks for a precision, by the host's phrase rule on the template
    /// (D73, M5/14 P5, `precision::states_precision`): set only for a root run (Phase 5's root,
    /// root validation). When set, J's request says so (`"question_states_precision": true`
    /// in `"reference"`) and J's one-way precision exception does not apply to the answer.
    pub states_precision: bool,
    /// Whether the run is the root's (Phase 5's root, root validation), set by the host
    /// (D73, M5/14 P5 round-2 amendment, Codex r2 B1). J's request always says so
    /// (`"root"` in `"reference"`); J's precision clauses apply only to the root's answer, and
    /// [`Self::states_precision`] reaches J only when this is set.
    pub root: bool,
}

/// The committee's verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every member passed the run.
    Pass,
    /// A member failed it; no later member was asked.
    Fail {
        /// 0-based index of the failing member.
        member: u8,
        /// Its critiques, for B (1..=[`MAX_CRITIQUES`], each obeying D37's text rules).
        critiques: Vec<String>,
    },
}

/// J's reply: strict JSON, `{"pass": bool, "critiques": [string]}` (D38), enforced by its
/// schema (D61 e).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerdictReply {
    pass: bool,
    critiques: Vec<String>,
}

/// Runs the judge committee. Every call goes through the shared [`LlmClient`] with
/// `Role::Judge` and that role's config, so the budget guard covers all of them, and each is
/// metered against the build's `budget` (D43).
#[derive(Debug, Clone)]
pub struct Judge {
    client: Arc<LlmClient>,
    config: BuilderConfig,
    budget: Arc<BuildBudget>,
    /// J's verdict schema, built and checked in [`Self::new`], before any call (D61 b, e).
    schema: Arc<JsonSchema>,
}

impl Judge {
    /// A judge over `client` whose calls are metered against `budget` (the build's one budget:
    /// [`crate::Builder::implement`] requires the builder's); fails if `config` is invalid
    /// ([`BuilderConfig::validate`]) or its `max_build_cost` is not the budget's cap. Builds
    /// and checks J's verdict schema here, before any call (D61 b).
    pub fn new(
        client: Arc<LlmClient>,
        config: BuilderConfig,
        budget: Arc<BuildBudget>,
    ) -> Result<Self, ConfigError> {
        budget.check(&config)?;
        let schema = crate::reply::verdict().map_err(|e| ConfigError::Schema(e.into()))?;
        let schema = Arc::new(schema);
        Ok(Self {
            client,
            config,
            budget,
            schema,
        })
    }

    /// The build budget its calls are metered against.
    pub fn budget(&self) -> &Arc<BuildBudget> {
        &self.budget
    }

    /// J's verdict schema (D61 e), read-only, for the `live-lite` report (D62).
    pub fn reply_schema(&self) -> &JsonSchema {
        &self.schema
    }

    /// The committee's verdict on `run` against `reference`. The case is checked against its
    /// caps before any call. Errors (client errors, truncation, oversized or persistently
    /// invalid replies) end the committee at once and are not a fail verdict.
    ///
    /// Each member's request carries its index (`"member"` in the data section), so the
    /// requests differ and each member gets its own record/replay fixture (D22, D38).
    pub async fn judge(
        &self,
        run: &CandidateRun,
        reference: &Reference,
    ) -> Result<Verdict, PhaseError> {
        self.check_case(run, reference)?;
        for member in 0..self.config.judge_committee_size {
            let phase = Phase::Judge {
                member: Some(member),
            };
            let mut refs = json!({
                "transcript": reference.transcript,
                "expected_answer": reference.expected_answer,
                "root": reference.root,
            });
            // Only a root run whose question asks for a precision carries the precision flag
            // (D73; round-2 amendment: never a helper's, whatever the caller set).
            if reference.root && reference.states_precision {
                refs["question_states_precision"] = Value::Bool(true);
            }
            let data = json!({
                "member": member,
                "function": run,
                "reference": refs,
            });
            let (client, budget) = (&self.client, &self.budget);
            let asker = Asker::new(client, &self.config, budget, Role::Judge, phase)
                .structured(&self.schema);
            let system = prompts::judge_system();
            let critiques = asker.ask(system, &data, |v| self.check_verdict(v)).await?;
            if !critiques.is_empty() {
                return Ok(Verdict::Fail { member, critiques });
            }
        }
        Ok(Verdict::Pass)
    }

    /// Refuses the case (no call made) when a part is over its cap or blank. The transcript
    /// and expected answer are measured as sent (escaped, D52 g), as in Phases 1-4, so a
    /// transcript B accepted is never refused here and none sent exceeds its cap. The run is measured
    /// as sent: JSON-escaped, every `<` as six bytes ([`prompts::escape`]).
    fn check_case(&self, run: &CandidateRun, reference: &Reference) -> Result<(), PhaseError> {
        self.check_reference(reference)?;
        let phase = Phase::Judge { member: None };
        let cfg = &self.config;
        let (len, cap) = (sent_len(run), cfg.max_judge_case_bytes);
        if len > cap {
            let what = "run";
            return Err(PhaseError::InputTooLarge {
                phase,
                what,
                len,
                cap,
            });
        }
        if run.description.trim().is_empty() {
            let problems = vec!["the description is empty".to_owned()];
            return Err(PhaseError::InvalidInput { phase, problems });
        }
        Ok(())
    }

    /// The reference part of [`Self::check_case`]: what [`Self::judge`] would refuse in
    /// `reference` whatever the run (root validation checks it before running, D44 b).
    pub(crate) fn check_reference(&self, reference: &Reference) -> Result<(), PhaseError> {
        let phase = Phase::Judge { member: None };
        let cfg = &self.config;
        check_len(
            phase,
            "transcript",
            &reference.transcript,
            cfg.max_transcript_bytes,
        )?;
        if let Some(expected) = &reference.expected_answer {
            let cap = expected_answer_cap(cfg);
            check_len(phase, "expected answer", expected, cap)?;
        }
        Ok(())
    }

    /// Refuses a J model (or D17 fallback) that does not support structured outputs (D61 c),
    /// with no call; the driver runs it before a build's first paid call.
    pub(crate) fn check_models(&self) -> Result<(), PhaseError> {
        let checks = [(Role::Judge, Phase::Judge { member: None })];
        check_structured(&self.client, &checks, &self.schema)
    }

    /// The critiques of a valid verdict (empty for a pass), or its problems.
    fn check_verdict(&self, v: VerdictReply) -> Result<Vec<String>, Vec<String>> {
        let n = v.critiques.len();
        if v.pass && n > 0 {
            return Err(vec![format!(
                "a pass carries no critiques, but this one has {n}"
            )]);
        }
        let mut problems = Vec::new();
        if !v.pass && n == 0 {
            problems.push("a fail needs at least one critique".to_owned());
        }
        if n > MAX_CRITIQUES {
            problems.push(format!(
                "a fail carries at most {MAX_CRITIQUES} critiques, this one has {n}"
            ));
        }
        let cap = self.config.max_text_bytes;
        problems.extend(
            v.critiques
                .iter()
                .enumerate()
                .filter_map(|(i, c)| validate::text_problem(format_args!("critique {i}"), c, cap)),
        );
        checked((v.critiques, problems))
    }
}

/// The most bytes J takes an expected answer at, as sent (D52 g): `max_query_bytes`. One rule
/// for [`Judge::check_reference`] and Phase 1, which refuses an `expected_output` over it, so
/// the root's Phase 5 reference is never refused after a paid call (D41 d, D57 k).
pub(crate) fn expected_answer_cap(cfg: &BuilderConfig) -> usize {
    cfg.max_query_bytes
}

/// Bytes `value` takes in the data section. Plain data (strings and JSON values), so
/// serialising cannot fail; a failure would still be refused, as too large.
fn sent_len(value: &(impl Serialize + ?Sized)) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| prompts::escape(&s).len())
}

#[cfg(test)]
mod tests;

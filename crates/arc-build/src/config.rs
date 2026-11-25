//! [`BuilderConfig`]: B's planning granularity, format retries and the size caps (D8, D37),
//! plus the judge committee and the static narration check of Phase 5 (D38) and the Phase 5
//! candidate loop (D39) with its reuse search (D41), the per-build cost cap (D43) and the
//! pipeline-wide caps of one `build_cache` run (D52 e).

use std::time::Duration;

use arc_llm::MicroUsd;
use arc_llm::budget::MONTHLY_CEILING;

use crate::summary::StopRule;
use serde::{Deserialize, Serialize};

/// How finely Phase 4 splits the computation into functions (§2.2.1 Phase 4). The paper names
/// the three levels but no default; ours is [`Granularity::Medium`], configurable (D8, D37).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Granularity {
    /// About one function per leaf operation.
    Fine,
    /// Related operations grouped into one function each (default).
    #[default]
    Medium,
    /// As few functions as keep the plan clear.
    Coarse,
}

/// Most format retries a config may ask for: each one is a paid B call.
pub const MAX_FORMAT_RETRIES_CEILING: u32 = 5;

/// Most members a judge committee may have: each one is up to `1 + max_format_retries` paid
/// J calls (D38).
pub const MAX_COMMITTEE_SIZE: u8 = 5;

/// Most candidates per function a config may ask for: each one is up to
/// `1 + max_format_retries` paid B calls (D39).
pub const MAX_FUNCTION_ITERATIONS_CEILING: u32 = 20;

/// Smallest `max_feedback_bytes` a config may ask for: room for a few problems and the
/// entry counting the dropped ones (D39).
pub const MIN_FEEDBACK_BYTES: usize = 1024;

/// Most reuse candidates a config may show B per function (D41 b): each one's source goes
/// into every candidate request of that function.
pub const MAX_REUSE_CANDIDATES: usize = 8;

/// Smallest `max_reuse_bytes` a config may ask for (D41 b).
pub const MIN_REUSE_BYTES: usize = 1024;

/// Smallest `max_reply_bytes` a config may ask for (D37, D57 d): no useful artifact fits in
/// less, and a re-ask's problem list with its counting line always fits in it.
pub const MIN_REPLY_BYTES: usize = 1024;

/// Most Stage 2 extraction round trips a config may ask for (D44 d): each one is up to
/// `1 + max_format_retries` paid T calls and a J committee.
pub const MAX_EXTRACTION_ROUND_TRIPS: u8 = 10;

/// Deepest `max_depth` a config may ask for (D61 e): Phase 2's schema is unrolled one level
/// per depth, so the cap keeps its grammar small.
pub const MAX_DEPTH_CEILING: usize = 8;

/// Most whole-pipeline attempts a config may ask for (D46 c): each one re-pays Phases 1–5 and
/// root validation.
pub const MAX_BUILD_ATTEMPTS: u8 = 3;

/// Longest `caps.max_wall_time` a config may ask for (D52 e): one week, so the deadline
/// always fits in an `Instant`.
pub const MAX_WALL_TIME: Duration = Duration::from_hours(24 * 7);

/// Hard ceilings on one `build_cache` run, counted across all its attempts, on top of the D43
/// cost cap (PLAN M4 row 07; the paper gives none; D52 e). Every B, J and T call is counted
/// when it is sent (format re-asks included; an errored or dropped call stays counted) and its
/// request and reply bytes measured in the shared re-ask loop; every candidate build (not a
/// reuse candidate) is counted before it starts. Each is at least 1. The defaults cover the
/// per-function and per-phase bounds of the default config for a plan of up to nine functions
/// (B or J: `4 × 3 + 9 × 5 × 3` calls) with a wide margin over the `e2e_build` workload (7 B,
/// 6 J, 2 T calls, 3 builds); see D52 e.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PipelineCaps {
    /// B calls (Phases 1–4, Phase 5 candidates, their re-asks). Default 160.
    pub max_builder_calls: u32,
    /// J calls (every committee member and re-ask). Default 160.
    pub max_judge_calls: u32,
    /// T calls (root-validation extraction rounds and re-asks). Default 32.
    pub max_target_calls: u32,
    /// Candidate builds (calls into the function build; reuse candidates build nothing).
    /// Default 64.
    pub max_candidate_builds: u32,
    /// Bytes of every B, J and T request as sent (the serialised request). Default 64 MiB.
    pub max_prompt_bytes: u64,
    /// Bytes of every reply's content blocks as received. Default 16 MiB.
    pub max_response_bytes: u64,
    /// Wall time from the call of `build_cache` until its save starts. Default 2 h.
    pub max_wall_time: Duration,
}

impl Default for PipelineCaps {
    fn default() -> Self {
        Self {
            max_builder_calls: 160,
            max_judge_calls: 160,
            max_target_calls: 32,
            max_candidate_builds: 64,
            max_prompt_bytes: 64 << 20,
            max_response_bytes: 16 << 20,
            max_wall_time: Duration::from_hours(2),
        }
    }
}

impl PipelineCaps {
    /// The first cap that is zero (the wall time: zero length), by its config field name.
    fn zero_field(&self) -> Option<&'static str> {
        let fields = [
            ("caps.max_builder_calls", u64::from(self.max_builder_calls)),
            ("caps.max_judge_calls", u64::from(self.max_judge_calls)),
            ("caps.max_target_calls", u64::from(self.max_target_calls)),
            (
                "caps.max_candidate_builds",
                u64::from(self.max_candidate_builds),
            ),
            ("caps.max_prompt_bytes", self.max_prompt_bytes),
            ("caps.max_response_bytes", self.max_response_bytes),
            (
                "caps.max_wall_time",
                u64::from(!self.max_wall_time.is_zero()),
            ),
        ];
        fields.into_iter().find(|(_, v)| *v == 0).map(|(f, _)| f)
    }
}

/// Settings of B's analysis phases (D37), of the judge J and of the narration check (D38). Build from [`BuilderConfig::default`] and set
/// fields; [`crate::Builder::new`] rejects an invalid config ([`BuilderConfig::validate`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BuilderConfig {
    /// Phase 4 granularity. Default [`Granularity::Medium`] (D8).
    pub granularity: Granularity,
    /// Re-asks after an invalid reply, per phase; a phase makes at most `1 + this` B calls.
    /// Default 2, at most [`MAX_FORMAT_RETRIES_CEILING`].
    pub max_format_retries: u32,
    /// Largest query in bytes. Default 32 KiB.
    pub max_query_bytes: usize,
    /// Largest transcript (S's visible solution, D20) in bytes. Default 128 KiB.
    pub max_transcript_bytes: usize,
    /// Largest text of one B reply in bytes; also bounds each artifact handed to a later
    /// phase. Default 128 KiB (B's default 16000 output tokens are well below it).
    pub max_reply_bytes: usize,
    /// Most operations in a Phase 2 decomposition, counting nested ones. Default 64.
    pub max_operations: usize,
    /// Deepest nesting of a decomposition (top-level operations are depth 1). Default 6.
    pub max_depth: usize,
    /// Most functions in a Phase 4 plan. Default 32.
    pub max_functions: usize,
    /// Longest description, input or output description, format example or valid-range note
    /// in an artifact, in bytes (ids have their own fixed limit, [`crate::validate::MAX_ID_BYTES`]).
    /// Default 1 KiB.
    pub max_text_bytes: usize,
    /// Judges in the committee that validates a Phase 5 candidate (§2.2.1 Phase 5, §3.4).
    /// Default 1, the paper's single construction judge; 2 reproduces the §3.4 evaluation
    /// committee. At most [`MAX_COMMITTEE_SIZE`] (D38).
    pub judge_committee_size: u8,
    /// Decision points one narrate call covers in the static narration check: a function
    /// needs at least `1 + decision_points / this` narrate call sites. Default 2 (D38).
    pub branches_per_narration: usize,
    /// Largest source the narration check parses, in bytes. Default 256 KiB, the source
    /// gate's own cap (D30, D38).
    pub max_narration_source_bytes: usize,
    /// Deepest bracket nesting the narration check accepts before parsing. Default 128, the
    /// source gate's own limit (D30, D38).
    pub max_narration_source_depth: usize,
    /// Largest serialised run (description, inputs, outputs, narration) handed to J, in
    /// bytes. Default 256 KiB (D38).
    pub max_judge_case_bytes: usize,
    /// Candidates B may write for one function in Phase 5 (§2.2.1 Phase 5, "a maximum number
    /// of iterations"). Default 5, at most [`MAX_FUNCTION_ITERATIONS_CEILING`] (D39).
    pub max_function_iterations: u32,
    /// Largest feedback list sent to B with the next candidate request, measured on the
    /// escaped JSON sent. Default 32 KiB, at least [`MIN_FEEDBACK_BYTES`] (D39).
    pub max_feedback_bytes: usize,
    /// Most inputs, and most outputs, of one planned function: they become a payload and a
    /// written set in Phase 5. Default 16 (D39).
    pub max_function_io: usize,
    /// Closest functions already in the library that B is shown, and may reuse, before
    /// writing a function (§2.2.1 Phase 5, "first searches the existing registry"). Default
    /// 3, at most [`MAX_REUSE_CANDIDATES`]; 0 disables reuse (D41 b).
    pub reuse_candidates: usize,
    /// Largest reuse-candidate list in a Phase 5 request, measured on the escaped JSON sent:
    /// sources are cut and hits dropped to fit. Default 64 KiB, at least
    /// [`MIN_REUSE_BYTES`] (D41 b).
    pub max_reuse_bytes: usize,
    /// Most one build may spend on model calls: every B and J call (B's Phases 1–4 and
    /// format re-asks, Phase 5 candidates, every J member), at the bundled prices, on top of
    /// the budget guard's caps (PLAN M4's cost cap). Each call reserves its maximum cost first
    /// and is refused if it does not fit ([`crate::BuildBudget`], whose cap must equal this).
    /// `build_cache` also meters the calls dispatched functions make through `Primitives`
    /// (D46 f). Default $10; at least one micro-dollar, at most
    /// [`MONTHLY_CEILING`] (D43).
    pub max_build_cost: MicroUsd,
    /// Stage 2 parameter-extraction round trips of root-level validation (§2.2.1, end of
    /// Phase 5: "repeated N times"; the paper gives no N). Default 3, at least 1, at most
    /// [`MAX_EXTRACTION_ROUND_TRIPS`]; D8 says calibrate later (D44 d).
    pub extraction_round_trips: u8,
    /// Whole-pipeline attempts of one `build_cache` (§2.2.1 gives no retry policy): a failed
    /// root validation or an `ImplementError::Exhausted` function (D52 h) starts the next
    /// attempt while attempts remain, from Phase 1 with a fresh library; every other error
    /// ends the build. Default 1 (no retry), at least 1, at most [`MAX_BUILD_ATTEMPTS`] (D46 c).
    pub build_attempts: u8,
    /// Pipeline-wide caps of one `build_cache` run (D52 e). The [`crate::BuildBudget`] counts
    /// against its own config's caps, which a builder's or judge's config must equal.
    pub caps: PipelineCaps,
    /// When live builds should stop (D66): the median tries limit, N of "failing after N
    /// tries" and the failing share limit. Defaults 3, 5 and 30%. The median limit and N are at
    /// least 1, the share at most 100; an N above `max_function_iterations` is allowed (then
    /// only `failed` functions count as failing). Both arms are judged at the end of the build.
    pub stop_rule: StopRule,
}

impl Default for BuilderConfig {
    fn default() -> Self {
        Self {
            granularity: Granularity::Medium,
            max_format_retries: 2,
            max_query_bytes: 32 * 1024,
            max_transcript_bytes: 128 * 1024,
            max_reply_bytes: 128 * 1024,
            max_operations: 64,
            max_depth: 6,
            max_functions: 32,
            max_text_bytes: 1024,
            judge_committee_size: 1,
            branches_per_narration: 2,
            max_narration_source_bytes: 256 * 1024,
            max_narration_source_depth: 128,
            max_judge_case_bytes: 256 * 1024,
            max_function_iterations: 5,
            max_feedback_bytes: 32 * 1024,
            max_function_io: 16,
            reuse_candidates: 3,
            max_reuse_bytes: 64 * 1024,
            max_build_cost: MicroUsd(10_000_000),
            extraction_round_trips: 3,
            build_attempts: 1,
            caps: PipelineCaps::default(),
            stop_rule: StopRule::default(),
        }
    }
}

/// An invalid [`BuilderConfig`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// A cap is zero.
    #[error("builder config: {field} must be at least 1")]
    Zero {
        /// The field.
        field: &'static str,
    },
    /// `max_format_retries` is above [`MAX_FORMAT_RETRIES_CEILING`].
    #[error("builder config: max_format_retries {value} is above {MAX_FORMAT_RETRIES_CEILING}")]
    TooManyRetries {
        /// The configured value.
        value: u32,
    },
    /// `max_function_iterations` is above [`MAX_FUNCTION_ITERATIONS_CEILING`].
    #[error(
        "builder config: max_function_iterations {value} is above {MAX_FUNCTION_ITERATIONS_CEILING}"
    )]
    TooManyIterations {
        /// The configured value.
        value: u32,
    },
    /// `max_feedback_bytes` is below [`MIN_FEEDBACK_BYTES`].
    #[error("builder config: max_feedback_bytes {value} is below {MIN_FEEDBACK_BYTES}")]
    FeedbackCapTooSmall {
        /// The configured value.
        value: usize,
    },
    /// `judge_committee_size` is above [`MAX_COMMITTEE_SIZE`].
    #[error("builder config: judge_committee_size {value} is above {MAX_COMMITTEE_SIZE}")]
    CommitteeTooLarge {
        /// The configured value.
        value: u8,
    },
    /// `reuse_candidates` is above [`MAX_REUSE_CANDIDATES`].
    #[error("builder config: reuse_candidates {value} is above {MAX_REUSE_CANDIDATES}")]
    TooManyReuseCandidates {
        /// The configured value.
        value: usize,
    },
    /// `max_reuse_bytes` is below [`MIN_REUSE_BYTES`].
    #[error("builder config: max_reuse_bytes {value} is below {MIN_REUSE_BYTES}")]
    ReuseCapTooSmall {
        /// The configured value.
        value: usize,
    },
    /// `max_reply_bytes` is below [`MIN_REPLY_BYTES`] (D57 d).
    #[error("builder config: max_reply_bytes {value} is below {MIN_REPLY_BYTES}")]
    ReplyCapTooSmall {
        /// The configured value.
        value: usize,
    },
    /// `max_build_cost` is above [`MONTHLY_CEILING`].
    #[error("builder config: max_build_cost {value} is above {MONTHLY_CEILING}")]
    BuildCostTooHigh {
        /// The configured value.
        value: MicroUsd,
    },
    /// `extraction_round_trips` is above [`MAX_EXTRACTION_ROUND_TRIPS`].
    #[error("builder config: extraction_round_trips {value} is above {MAX_EXTRACTION_ROUND_TRIPS}")]
    TooManyRoundTrips {
        /// The configured value.
        value: u8,
    },
    /// `build_attempts` is above [`MAX_BUILD_ATTEMPTS`].
    #[error("builder config: build_attempts {value} is above {MAX_BUILD_ATTEMPTS}")]
    TooManyAttempts {
        /// The configured value.
        value: u8,
    },
    /// `caps.max_wall_time` is above [`MAX_WALL_TIME`].
    #[error("builder config: caps.max_wall_time {value:?} is above {MAX_WALL_TIME:?}")]
    WallTimeTooLong {
        /// The configured value.
        value: Duration,
    },
    /// `stop_rule.failing_share_percent` is above 100 (D66).
    #[error("builder config: stop_rule.failing_share_percent {value} is above 100")]
    ShareAboveHundred {
        /// The configured value.
        value: u8,
    },
    /// `max_depth` is above [`MAX_DEPTH_CEILING`] (D61 e).
    #[error("builder config: max_depth {value} is above {MAX_DEPTH_CEILING}")]
    DepthTooLarge {
        /// The configured value.
        value: usize,
    },
    /// A reply schema failed the offline subset check (D61 b); a host bug, found before any
    /// call.
    #[error("builder config: a reply schema is invalid: {0}")]
    Schema(#[source] Box<arc_llm::SchemaError>),
    /// The build budget's pipeline caps differ from `caps` (D52 e: each cap has one value).
    #[error("builder config: the pipeline caps differ from the build budget's")]
    CapsMismatch,
    /// The build budget's cap differs from `max_build_cost` (D43 a: the cap has one value).
    #[error("builder config: max_build_cost {config} differs from the build budget's cap {budget}")]
    BudgetCapMismatch {
        /// The configured `max_build_cost`.
        config: MicroUsd,
        /// The budget's cap.
        budget: MicroUsd,
    },
}

impl BuilderConfig {
    /// Every cap must be at least 1, `max_depth` at most [`MAX_DEPTH_CEILING`] (D61 e),
    /// `max_format_retries` at most
    /// [`MAX_FORMAT_RETRIES_CEILING`], `max_function_iterations` at most
    /// [`MAX_FUNCTION_ITERATIONS_CEILING`], `judge_committee_size` at most [`MAX_COMMITTEE_SIZE`],
    /// `reuse_candidates` (which may be 0) at most [`MAX_REUSE_CANDIDATES`] and
    /// `max_reuse_bytes` at least [`MIN_REUSE_BYTES`], `max_reply_bytes` at least
    /// [`MIN_REPLY_BYTES`] (D57 d), `max_build_cost` at most
    /// [`MONTHLY_CEILING`], `extraction_round_trips` at most [`MAX_EXTRACTION_ROUND_TRIPS`],
    /// `build_attempts` at most [`MAX_BUILD_ATTEMPTS`], `caps.max_wall_time` at most
    /// [`MAX_WALL_TIME`]; every pipeline cap ([`PipelineCaps`]) at
    /// least 1 (the wall time non-zero); the stop rule's median limit and N at least 1, its share
    /// at most 100 (D66).
    pub fn validate(&self) -> Result<(), ConfigError> {
        let caps = [
            ("max_query_bytes", self.max_query_bytes),
            ("max_transcript_bytes", self.max_transcript_bytes),
            ("max_operations", self.max_operations),
            ("max_depth", self.max_depth),
            ("max_functions", self.max_functions),
            ("max_text_bytes", self.max_text_bytes),
            (
                "judge_committee_size",
                usize::from(self.judge_committee_size),
            ),
            ("branches_per_narration", self.branches_per_narration),
            (
                "max_narration_source_bytes",
                self.max_narration_source_bytes,
            ),
            (
                "max_narration_source_depth",
                self.max_narration_source_depth,
            ),
            ("max_judge_case_bytes", self.max_judge_case_bytes),
            (
                "max_function_iterations",
                usize::try_from(self.max_function_iterations).unwrap_or(usize::MAX),
            ),
            ("max_feedback_bytes", self.max_feedback_bytes),
            ("max_function_io", self.max_function_io),
            ("max_reuse_bytes", self.max_reuse_bytes),
            (
                "max_build_cost",
                usize::try_from(self.max_build_cost.0).unwrap_or(usize::MAX),
            ),
            (
                "extraction_round_trips",
                usize::from(self.extraction_round_trips),
            ),
            ("build_attempts", usize::from(self.build_attempts)),
        ];
        let zero = caps
            .into_iter()
            .find(|(_, v)| *v == 0)
            .map(|(field, _)| field);
        if let Some(field) = zero.or_else(|| self.caps.zero_field()) {
            return Err(ConfigError::Zero { field });
        }
        self.check_ceilings()?;
        if self.max_function_iterations > MAX_FUNCTION_ITERATIONS_CEILING {
            return Err(ConfigError::TooManyIterations {
                value: self.max_function_iterations,
            });
        }
        if self.max_feedback_bytes < MIN_FEEDBACK_BYTES {
            return Err(ConfigError::FeedbackCapTooSmall {
                value: self.max_feedback_bytes,
            });
        }
        if self.judge_committee_size > MAX_COMMITTEE_SIZE {
            return Err(ConfigError::CommitteeTooLarge {
                value: self.judge_committee_size,
            });
        }
        if self.reuse_candidates > MAX_REUSE_CANDIDATES {
            return Err(ConfigError::TooManyReuseCandidates {
                value: self.reuse_candidates,
            });
        }
        if self.max_reply_bytes < MIN_REPLY_BYTES {
            let value = self.max_reply_bytes;
            return Err(ConfigError::ReplyCapTooSmall { value });
        }
        if self.max_reuse_bytes < MIN_REUSE_BYTES {
            return Err(ConfigError::ReuseCapTooSmall {
                value: self.max_reuse_bytes,
            });
        }
        if self.max_build_cost > MONTHLY_CEILING {
            return Err(ConfigError::BuildCostTooHigh {
                value: self.max_build_cost,
            });
        }
        if self.extraction_round_trips > MAX_EXTRACTION_ROUND_TRIPS {
            return Err(ConfigError::TooManyRoundTrips {
                value: self.extraction_round_trips,
            });
        }
        if self.build_attempts > MAX_BUILD_ATTEMPTS {
            return Err(ConfigError::TooManyAttempts {
                value: self.build_attempts,
            });
        }
        self.check_stop_rule()?;
        if self.caps.max_wall_time > MAX_WALL_TIME {
            return Err(ConfigError::WallTimeTooLong {
                value: self.caps.max_wall_time,
            });
        }
        Ok(())
    }

    /// The stop rule (D66): its median limit and N at least 1, its share at most 100.
    fn check_stop_rule(&self) -> Result<(), ConfigError> {
        let rule = &self.stop_rule;
        if rule.median_tries_limit == 0 {
            let field = "stop_rule.median_tries_limit";
            return Err(ConfigError::Zero { field });
        }
        if rule.failing_tries == 0 {
            let field = "stop_rule.failing_tries";
            return Err(ConfigError::Zero { field });
        }
        if rule.failing_share_percent > 100 {
            let value = rule.failing_share_percent;
            return Err(ConfigError::ShareAboveHundred { value });
        }
        Ok(())
    }

    /// `max_depth` at most [`MAX_DEPTH_CEILING`] (D61 e), `max_format_retries` at most
    /// [`MAX_FORMAT_RETRIES_CEILING`].
    fn check_ceilings(&self) -> Result<(), ConfigError> {
        if self.max_depth > MAX_DEPTH_CEILING {
            let value = self.max_depth;
            return Err(ConfigError::DepthTooLarge { value });
        }
        if self.max_format_retries > MAX_FORMAT_RETRIES_CEILING {
            let value = self.max_format_retries;
            return Err(ConfigError::TooManyRetries { value });
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default, clippy::type_complexity)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_documented_values_and_valid() {
        let c = BuilderConfig::default();
        assert_eq!(c.granularity, Granularity::Medium);
        assert_eq!(c.max_format_retries, 2);
        assert_eq!(c.judge_committee_size, 1);
        assert_eq!(c.branches_per_narration, 2);
        assert_eq!(c.max_narration_source_bytes, 256 * 1024);
        assert_eq!(c.max_narration_source_depth, 128);
        assert_eq!(c.max_judge_case_bytes, 256 * 1024);
        assert_eq!(c.max_function_iterations, 5);
        assert_eq!(c.max_feedback_bytes, 32 * 1024);
        assert_eq!(c.max_function_io, 16);
        assert_eq!(c.reuse_candidates, 3);
        assert_eq!(c.max_reuse_bytes, 64 * 1024);
        assert_eq!(c.max_build_cost, MicroUsd(10_000_000));
        assert_eq!(c.validate(), Ok(()));
    }

    /// C1: every pipeline cap is configurable, documented by its default and rejected at zero.
    #[test]
    fn zero_pipeline_caps_rejected() {
        let d = PipelineCaps::default();
        assert_eq!(
            (d.max_builder_calls, d.max_judge_calls, d.max_target_calls),
            (160, 160, 32)
        );
        assert_eq!(d.max_candidate_builds, 64);
        assert_eq!(
            (d.max_prompt_bytes, d.max_response_bytes),
            (64 << 20, 16 << 20)
        );
        assert_eq!(d.max_wall_time, Duration::from_secs(7200));
        assert_eq!(BuilderConfig::default().caps, d);
        let fields: [(&str, fn(&mut PipelineCaps)); 7] = [
            ("caps.max_builder_calls", |c| c.max_builder_calls = 0),
            ("caps.max_judge_calls", |c| c.max_judge_calls = 0),
            ("caps.max_target_calls", |c| c.max_target_calls = 0),
            ("caps.max_candidate_builds", |c| c.max_candidate_builds = 0),
            ("caps.max_prompt_bytes", |c| c.max_prompt_bytes = 0),
            ("caps.max_response_bytes", |c| c.max_response_bytes = 0),
            ("caps.max_wall_time", |c| c.max_wall_time = Duration::ZERO),
        ];
        for (field, zero) in fields {
            let mut c = BuilderConfig::default();
            zero(&mut c.caps);
            assert_eq!(c.validate(), Err(ConfigError::Zero { field }));
            // One unit is valid.
            let mut c = BuilderConfig::default();
            c.caps = PipelineCaps {
                max_builder_calls: 1,
                max_judge_calls: 1,
                max_target_calls: 1,
                max_candidate_builds: 1,
                max_prompt_bytes: 1,
                max_response_bytes: 1,
                max_wall_time: Duration::from_nanos(1),
            };
            assert_eq!(c.validate(), Ok(()));
        }
    }

    /// A wall time too long for a deadline (security n3) is refused; the ceiling itself is valid.
    #[test]
    fn wall_time_ceiling() {
        let mut c = BuilderConfig::default();
        c.caps.max_wall_time = MAX_WALL_TIME;
        assert_eq!(c.validate(), Ok(()));
        for value in [MAX_WALL_TIME + Duration::from_nanos(1), Duration::MAX] {
            c.caps.max_wall_time = value;
            assert_eq!(c.validate(), Err(ConfigError::WallTimeTooLong { value }));
        }
    }

    #[test]
    fn extraction_round_trips_bounds() {
        let mut c = BuilderConfig::default();
        assert_eq!(c.extraction_round_trips, 3);
        c.extraction_round_trips = 0;
        let field = "extraction_round_trips";
        assert_eq!(c.validate(), Err(ConfigError::Zero { field }));
        c.extraction_round_trips = 1;
        assert_eq!(c.validate(), Ok(()));
        c.extraction_round_trips = MAX_EXTRACTION_ROUND_TRIPS;
        assert_eq!(c.validate(), Ok(()));
        let value = MAX_EXTRACTION_ROUND_TRIPS + 1;
        assert_eq!(value, 11);
        c.extraction_round_trips = value;
        assert_eq!(c.validate(), Err(ConfigError::TooManyRoundTrips { value }));
    }

    #[test]
    fn build_attempts_bounds() {
        let mut c = BuilderConfig::default();
        assert_eq!(c.build_attempts, 1);
        c.build_attempts = 0;
        let field = "build_attempts";
        assert_eq!(c.validate(), Err(ConfigError::Zero { field }));
        c.build_attempts = MAX_BUILD_ATTEMPTS;
        assert_eq!(c.validate(), Ok(()));
        c.build_attempts = 4;
        assert_eq!(c.validate(), Err(ConfigError::TooManyAttempts { value: 4 }));
    }

    #[test]
    fn max_build_cost_validated() {
        let mut c = BuilderConfig::default();
        c.max_build_cost = MicroUsd::ZERO;
        let field = "max_build_cost";
        assert_eq!(c.validate(), Err(ConfigError::Zero { field }));
        c.max_build_cost = MicroUsd(1);
        assert_eq!(c.validate(), Ok(()));
        c.max_build_cost = MONTHLY_CEILING;
        assert_eq!(c.validate(), Ok(()));
        let value = MONTHLY_CEILING.saturating_add(MicroUsd(1));
        c.max_build_cost = value;
        assert_eq!(c.validate(), Err(ConfigError::BuildCostTooHigh { value }));
    }

    #[test]
    fn invalid_config_rejected() {
        let fields: [(&str, fn(&mut BuilderConfig)); 15] = [
            ("max_query_bytes", |c| c.max_query_bytes = 0),
            ("max_transcript_bytes", |c| c.max_transcript_bytes = 0),
            ("max_operations", |c| c.max_operations = 0),
            ("max_depth", |c| c.max_depth = 0),
            ("max_functions", |c| c.max_functions = 0),
            ("max_text_bytes", |c| c.max_text_bytes = 0),
            ("judge_committee_size", |c| c.judge_committee_size = 0),
            ("branches_per_narration", |c| c.branches_per_narration = 0),
            ("max_narration_source_bytes", |c| {
                c.max_narration_source_bytes = 0;
            }),
            ("max_narration_source_depth", |c| {
                c.max_narration_source_depth = 0;
            }),
            ("max_judge_case_bytes", |c| c.max_judge_case_bytes = 0),
            ("max_function_iterations", |c| c.max_function_iterations = 0),
            ("max_feedback_bytes", |c| c.max_feedback_bytes = 0),
            ("max_function_io", |c| c.max_function_io = 0),
            ("max_reuse_bytes", |c| c.max_reuse_bytes = 0),
        ];
        for (field, zero) in fields {
            let mut c = BuilderConfig::default();
            zero(&mut c);
            assert_eq!(c.validate(), Err(ConfigError::Zero { field }));
        }
        let mut c = BuilderConfig::default();
        c.max_format_retries = MAX_FORMAT_RETRIES_CEILING;
        assert_eq!(c.validate(), Ok(()));
        c.max_format_retries = MAX_FORMAT_RETRIES_CEILING + 1;
        assert_eq!(
            c.validate(),
            Err(ConfigError::TooManyRetries {
                value: MAX_FORMAT_RETRIES_CEILING + 1
            })
        );
        let mut c = BuilderConfig::default();
        c.max_function_iterations = MAX_FUNCTION_ITERATIONS_CEILING;
        assert_eq!(c.validate(), Ok(()));
        c.max_function_iterations = MAX_FUNCTION_ITERATIONS_CEILING + 1;
        assert_eq!(
            c.validate(),
            Err(ConfigError::TooManyIterations {
                value: MAX_FUNCTION_ITERATIONS_CEILING + 1
            })
        );
        let mut c = BuilderConfig::default();
        c.max_feedback_bytes = MIN_FEEDBACK_BYTES;
        assert_eq!(c.validate(), Ok(()));
        c.max_feedback_bytes = MIN_FEEDBACK_BYTES - 1;
        assert_eq!(
            c.validate(),
            Err(ConfigError::FeedbackCapTooSmall {
                value: MIN_FEEDBACK_BYTES - 1
            })
        );
        let mut c = BuilderConfig::default();
        c.judge_committee_size = MAX_COMMITTEE_SIZE;
        assert_eq!(c.validate(), Ok(()));
        c.judge_committee_size = MAX_COMMITTEE_SIZE + 1;
        assert_eq!(
            c.validate(),
            Err(ConfigError::CommitteeTooLarge {
                value: MAX_COMMITTEE_SIZE + 1
            })
        );
        // Reuse (D41 b): 0 disables it, at most the ceiling; the data cap has a floor.
        let mut c = BuilderConfig::default();
        c.reuse_candidates = 0;
        assert_eq!(c.validate(), Ok(()));
        c.reuse_candidates = MAX_REUSE_CANDIDATES;
        assert_eq!(c.validate(), Ok(()));
        c.reuse_candidates = MAX_REUSE_CANDIDATES + 1;
        assert_eq!(
            c.validate(),
            Err(ConfigError::TooManyReuseCandidates {
                value: MAX_REUSE_CANDIDATES + 1
            })
        );
        let mut c = BuilderConfig::default();
        c.max_reuse_bytes = MIN_REUSE_BYTES;
        assert_eq!(c.validate(), Ok(()));
        c.max_reuse_bytes = MIN_REUSE_BYTES - 1;
        assert_eq!(
            c.validate(),
            Err(ConfigError::ReuseCapTooSmall {
                value: MIN_REUSE_BYTES - 1
            })
        );
    }

    /// D57 d (C15): `max_reply_bytes` has a 1 KiB minimum (zero included), so a re-ask's
    /// problem list always fits it.
    #[test]
    fn max_reply_bytes_below_one_kib_is_refused() {
        let mut c = BuilderConfig::default();
        for value in [0, 1, 48, MIN_REPLY_BYTES - 1] {
            c.max_reply_bytes = value;
            let err = c.validate().unwrap_err();
            assert_eq!(err, ConfigError::ReplyCapTooSmall { value });
            let text = err.to_string();
            assert!(
                text.contains("max_reply_bytes") && text.contains("1024"),
                "{text}"
            );
        }
        c.max_reply_bytes = MIN_REPLY_BYTES;
        assert_eq!(c.validate(), Ok(()));
        assert_eq!(MIN_REPLY_BYTES, 1024);
        assert_eq!(BuilderConfig::default().max_reply_bytes, 128 * 1024);
    }

    /// D66 A5: the stop rule refuses a median limit of 0, an N of 0 and a share above 100; an
    /// N above `max_function_iterations` and a share of exactly 0 or 100 are allowed.
    #[test]
    fn stop_rule_settings_are_validated() {
        let with = |f: fn(&mut StopRule)| {
            let mut c = BuilderConfig::default();
            f(&mut c.stop_rule);
            c.validate()
        };
        assert_eq!(
            with(|r| r.median_tries_limit = 0),
            Err(ConfigError::Zero {
                field: "stop_rule.median_tries_limit"
            })
        );
        assert_eq!(
            with(|r| r.failing_tries = 0),
            Err(ConfigError::Zero {
                field: "stop_rule.failing_tries"
            })
        );
        assert_eq!(
            with(|r| r.failing_share_percent = 101),
            Err(ConfigError::ShareAboveHundred { value: 101 })
        );
        assert_eq!(with(|r| r.failing_share_percent = 100), Ok(()));
        assert_eq!(with(|r| r.failing_share_percent = 0), Ok(()));
        assert_eq!(with(|r| r.median_tries_limit = 1), Ok(()));
        assert_eq!(with(|r| r.failing_tries = 1), Ok(()));
        let mut c = BuilderConfig::default();
        c.stop_rule.failing_tries = c.max_function_iterations + 10;
        assert_eq!(c.validate(), Ok(()));
    }
}

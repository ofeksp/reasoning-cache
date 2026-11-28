//! The construction pipeline of paper §2.2.1, run by the builder model B (`Role::Builder`).
//!
//! This crate (D37) holds B's four analysis phases: Phase 1 input–output isolation
//! ([`Builder::isolate`]), Phase 2 decomposition ([`Builder::decompose`]), Phase 3 parameter
//! recognition ([`Builder::recognize_parameters`]) and Phase 4 planning ([`Builder::plan`]).
//! Each phase sends one request to B over [`arc_llm::LlmClient`] (the only, budget-guarded
//! path to the model), reads one strict JSON artifact from B's visible reply, and validates
//! it on the host ([`validate`]); an invalid reply is re-asked with the problems, at most
//! [`BuilderConfig::max_format_retries`] times. B's input is S's **visible** solution, never
//! its thinking (D20).
//!
//! Phase 3 also gives each parameter a contract (kind, shape, bounds), the answer's contract and
//! a closed list of conditions between parameters (D67 a, [`Contracts`]); the one contract check
//! ([`validate::contract::check`]) runs on Phase 3's seed values, on every Stage 2 extraction
//! before the root runs, and is public for serve.
//!
//! The query and the transcript are untrusted data: they reach B only inside the delimited
//! data section of the user message, and the system prompt says so ([`prompts`]).
//!
//! Phase 5's building blocks (D38): the judge committee J ([`Judge`], `Role::Judge`, §2.2.1
//! Phase 5 and §3.4) and the static narration check ([`narration::check`]) on the Rust
//! source B writes for one function.
//!
//! The Phase 5 candidate loop (D39, [`Builder::implement`]): B writes one planned function as
//! one Rust file, the host builds it (`arc_host::build_component`; published at acceptance),
//! runs the narration check and dispatches it; every failure B's code caused goes back to B as
//! structured [`Feedback`], at most [`BuilderConfig::max_function_iterations`] times. B first
//! sees the closest functions already in the build's [`FunctionLibrary`] and may reuse one;
//! J judges every candidate that passes the checks (its critiques are feedback), and the
//! accepted function is registered in the library (D41).
//!
//! **Cost cap** (D43): every B and J call of one build is metered against one shared
//! [`BuildBudget`] with cap [`BuilderConfig::max_build_cost`], on top of the budget guard. Under
//! [`build_cache`], the calls dispatched functions make through `Primitives` are metered too
//! (D46 f); a caller of `implement` with its own `HostEnv` supplies its own primitives. A
//! call whose maximum cost at the bundled prices does not fit in what is left is not sent
//! ([`CostCapError`]); a reply is charged its actual cost, a failed or dropped call its
//! estimate. `implement` also removes the components of the failed candidates it built.
//!
//! **Root-level validation** (D44, [`Builder::validate_root`]): once Phase 5 has registered the
//! root, Stage 1 runs it on the Phase 3 values and J judges it against the golden label; Stage 2
//! has T (`Role::Target`, metered like B and J) extract the parameters from the raw query
//! [`BuilderConfig::extraction_round_trips`] times, each run and judged. A [`ValidatedRoot`] is
//! registered in [`EntryPoints`] under both the template and the raw query.
//!
//! **Cache store** (D45, [`CacheStore`]): the library and entry points are saved as a manifest
//! signed with this user's [`StoreKey`] next to their content-addressed components in the
//! build's cache directory. Only a manifest this user signed loads; every source is re-checked
//! and every component digest-checked before it is compiled (§2.2.1 registration, §2.2.2
//! lookup).
//!
//! **Driver** (D46, [`build_cache`]): the whole §2.2.1 pipeline in one call, from the three texts
//! to a saved store, with the store-directory lock, the component sweep, whole-pipeline retries
//! after a failed root validation and every model call (primitives included) under one budget.
//!
//! The pipeline is async; it calls the sync `arc-host` through `spawn_blocking` (D25, D37).

pub mod artifacts;
pub mod config;
pub mod cost;
pub mod display;
mod driver;
mod error;
pub mod implement;
pub mod judge;
pub mod library;
pub mod narration;
mod phases;
pub mod precision;
pub mod prompts;
pub mod render;
mod reply;
pub mod root;
pub mod store;
mod summary;
#[cfg(test)]
mod test_support;
pub mod validate;

pub use artifacts::{
    Analysis, Condition, Contract, Contracts, Decomposition, Isolation, Kind, Operation, Parameter,
    Parameters, Plan, PlannedFunction, Relation, Shape, ToolDescription,
};
pub use config::{BuilderConfig, ConfigError, Granularity, PipelineCaps};
pub use cost::{
    BuildBudget, BuildBudgetError, Cap, CapExceeded, CostCapError, MeterBusy, PipelineUsage,
    ServeMeter, SpendSnapshot, guard_settled,
};
pub use display::{CUT_MARKER, MAX_DISPLAY_BYTES, display_safe};
pub use driver::{
    BuildEnv, BuildError, BuildFailure, BuildOutcome, FunctionTests, LOCK_FILE, TestCase,
    build_cache,
};
pub use error::{Phase, PhaseError};
pub use implement::{Candidate, Feedback, HostEnv, HostFault, ImplementError, Stage};
pub use judge::{CandidateRun, Judge, MAX_CRITIQUES, Reference, Verdict};
pub use library::{FunctionLibrary, LibraryEntry};
pub use narration::NarrationError;
pub use phases::{Builder, MAX_PROBLEMS};
pub use precision::PrecisionError;
pub use root::{
    DispatchError, EntryPointError, EntryPoints, EntryRecord, EntryRun, ParameterSpec, RootError,
    RootFailReason, RootFailure, RootStage, RootTexts, RootValidation, ValidatedRoot,
};
pub use store::{
    CacheStore, EmbedderIdentity, LoadEnv, LoadedCache, Provenance, StoreError, StoreKey,
};
pub use summary::{
    AttemptSummary, BuildSummary, FunctionOutcome, FunctionRecord, MedianTries, PhaseTimes,
    RootResult, RootSummary, StopReason, StopRule, StopVerdict, SummaryHandle, TryOutcome,
};
pub use validate::contract::{Violation, ViolationKind};

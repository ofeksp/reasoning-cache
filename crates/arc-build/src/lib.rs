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
//! The query and the transcript are untrusted data: they reach B only inside the delimited
//! data section of the user message, and the system prompt says so ([`prompts`]).
//!
//! The pipeline is async; later slices (Phase 5, validation, registration) call the sync
//! `arc-host` through `spawn_blocking` (D25, D37).

pub mod artifacts;
pub mod config;
mod error;
mod phases;
pub mod prompts;
pub mod validate;

pub use artifacts::{
    Analysis, Decomposition, Isolation, Operation, Parameter, Parameters, Plan, PlannedFunction,
    ToolDescription,
};
pub use config::{BuilderConfig, ConfigError, Granularity};
pub use error::{Phase, PhaseError};
pub use phases::{Builder, MAX_PROBLEMS};

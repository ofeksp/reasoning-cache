//! IS3 at serve (§2.2.2, Figure 1's `serve`; D67 d, E2–E3): the matched entry's signed root
//! runs on the checked values, then the output check of [`Checked::answer`].

use arc_build::{CandidateRun, EntryRun, FunctionLibrary, HostEnv, MeterScope};
use serde_json::Value;

use crate::Reason;
use crate::check::{Answered, Checked, Fallback};

/// A root run that passed Phase 5's checks and the output check (E3): what the acceptance
/// step ([`Answered::accept`]) decides on.
#[derive(Debug)]
#[non_exhaustive]
pub struct Dispatched {
    /// The checked answer.
    pub answered: Answered,
    /// The run: its outputs (IS4's named results) and narration trace.
    pub run: CandidateRun,
}

/// Runs `checked`'s entry root in `library` with `env` (a fresh `Context`, D29/D31 limits),
/// its primitives metered by `scope` (E6), then checks its outputs (E3). A fallback is
/// `run-failed`, `cache-fault`, `cache-cap`, `answer-missing` or `answer-kind`.
///
/// # Errors
/// The [`Fallback`] that sends the question to S.
pub async fn dispatch(
    checked: Checked,
    library: &FunctionLibrary,
    env: &HostEnv,
    scope: Option<&MeterScope>,
) -> Result<Dispatched, Fallback> {
    let run = (checked.entry()).dispatch(library, env, scope, checked.values());
    let run = classify(run.await)?;
    let Value::Object(outputs) = &run.outputs else {
        return Err(Reason::CacheFault.into());
    };
    let answered = checked.answer(outputs)?;
    Ok(Dispatched { answered, run })
}

/// E2's IS3 classification: a guest error or a failed Phase 5 check is `run-failed`, a host
/// fault or trap `cache-fault`, a refused primitive `cache-cap`.
pub(crate) fn classify(run: EntryRun) -> Result<CandidateRun, Reason> {
    match run {
        EntryRun::Ran(run) => Ok(run),
        EntryRun::Failed(_) => Err(Reason::RunFailed),
        EntryRun::CostCap(_) => Err(Reason::CacheCap),
        _ => Err(Reason::CacheFault),
    }
}

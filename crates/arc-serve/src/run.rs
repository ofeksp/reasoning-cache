//! IS3 at serve (§2.2.2, Figure 1's `serve`; D67 d, E2–E3): the matched entry's signed root
//! runs on the checked values, then the output check of [`Checked::answer`].

use std::sync::Arc;

use arc_build::{CandidateRun, EntryRun, FunctionLibrary, HostEnv, HostFault, ServeMeter};
use arc_host::ExecError;
use serde_json::Value;

use crate::Reason;
use crate::check::{Answered, Checked, Fallback, FaultClass};
use crate::error::ServeError;
use crate::money::ServeBudget;

/// A root run that passed Phase 5's checks and the output check (E3): what the acceptance
/// step ([`crate::equivalence`]) decides on.
#[derive(Debug)]
#[non_exhaustive]
pub struct Dispatched {
    /// The checked answer.
    pub answered: Answered,
    /// The run: its outputs (IS4's named results) and narration trace.
    pub run: CandidateRun,
}

/// Runs `checked`'s entry root in `library` with `env` (a fresh `Context`, D29/D31 limits;
/// its executor built by [`ServeMeter::executor`] on `meter`), its primitives metered against
/// `budget`'s cache-path share for as long as the guest runs (E6), then checks its outputs
/// (E3). `Ok(Err(fallback))` is `run-failed`, `cache-fault`, `cache-cap`, `answer-missing` or
/// `answer-kind`; `cache-cap` with nothing run when the budget has no share.
///
/// # Errors
/// [`ServeError::Dispatch`]: a wiring or caller error (nothing ran), or a primitive call that
/// failed in the client (its guest's result is not used).
pub async fn dispatch(
    checked: Checked,
    library: &FunctionLibrary,
    env: &HostEnv,
    meter: &Arc<ServeMeter>,
    budget: &ServeBudget,
) -> Result<Result<Dispatched, Fallback>, ServeError> {
    let Some(builder) = budget.builder() else {
        return Ok(Err(Reason::CacheCap.into()));
    };
    let entry = checked.entry();
    let run = entry.dispatch(library, env, meter, builder.budget(), checked.values());
    let run = match classify(run.await?) {
        Ok(run) => run,
        Err(fallback) => return Ok(Err(fallback)),
    };
    let Value::Object(outputs) = &run.outputs else {
        return Ok(Err(Fallback::cache_fault(
            FaultClass::Outputs,
            &"the root's outputs are not an object",
        )));
    };
    Ok(checked
        .answer(outputs)
        .map(|answered| Dispatched { answered, run }))
}

/// E2's IS3 classification: a guest error or a failed Phase 5 check is `run-failed`, a trap,
/// limit or host fault `cache-fault` (its cause kept in [`Fallback::detail`] for the serve's
/// log), a refused primitive `cache-cap`.
pub(crate) fn classify(run: EntryRun) -> Result<CandidateRun, Fallback> {
    match run {
        EntryRun::Ran(run) => Ok(run),
        EntryRun::Failed(_) => Err(Reason::RunFailed.into()),
        EntryRun::CostCap(_) => Err(Reason::CacheCap.into()),
        EntryRun::Fault(fault) => Err(Fallback::cache_fault(fault_class(&fault), &fault)),
        _ => Err(Fallback::cache_fault(
            FaultClass::Host,
            &"an unknown run outcome",
        )),
    }
}

/// A host fault's class for the non-raw serve record (M5/08f2): fixed text, never the
/// fault's message (which can carry question values through the guest).
pub(crate) fn fault_class(fault: &HostFault) -> FaultClass {
    match fault {
        HostFault::Exec(e) => match e {
            ExecError::OutOfFuel => FaultClass::Fuel,
            ExecError::Timeout => FaultClass::Time,
            ExecError::ResourceLimit(_) => FaultClass::ResourceLimit,
            ExecError::Trap(_) => FaultClass::Trap,
            ExecError::Instantiate(_) => FaultClass::Instantiate,
            _ => FaultClass::Exec,
        },
        HostFault::Build(_) => FaultClass::Build,
        HostFault::Registry(_) => FaultClass::Registry,
        HostFault::Narration(_) => FaultClass::Narration,
        HostFault::Context(_) => FaultClass::Context,
        HostFault::Task(_) => FaultClass::Task,
        _ => FaultClass::Host,
    }
}

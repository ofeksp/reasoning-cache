//! The `do` import (§2, §2.1; D13, D23, D27, D29, D31).
//!
//! §2.1: `do` "dispatches to the callee found by semantic search over the function registry";
//! "Each invocation of `do()` pushes a new layer and pops it upon completion"; the callee "stores
//! its outputs into the same layer". §2: functions are addressed by natural-language
//! descriptions, not names.
//!
//! `do` is host-atomic (D27): resolve → `enter` → instantiate and run the callee in the **same**
//! `Store` (shared fuel, guest-time budget, store limits and per-invocation counters, D29) →
//! `exit` → filter to the written set. No frame crosses the WIT boundary, and `do` exits
//! exactly the frame it entered, on every path, before it looks at the callee's result (D23).
//! It is bound with `func_wrap`, which gives the store needed to instantiate the callee,
//! shadowing the bindgen binding of [`crate::bindings::arc::cache::host::Host::do_`].

use std::sync::Arc;

use arc_core::{Frame, Layer, Outputs, Value};
use wasmtime::component::{Linker, Resource};
use wasmtime::{Engine, StoreContextMut};

use crate::error::cap_name;
use crate::exec::classify;
use crate::imports::{Abort, HostFault, HostState, OutputsRep, Scope, WitError, parse_json};
use crate::module::HOST_INTERFACE;
use crate::{CacheModule, ExecError};

/// Binds `do` into `linker`'s `arc:cache/host`, replacing the bindgen binding.
pub(crate) fn add_to_linker(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    let bound = linker.instance(HOST_INTERFACE).and_then(|mut host| {
        host.func_wrap(
            "do",
            |store: StoreContextMut<'_, HostState>, (description, payload): (String, String)| {
                Ok((call(store, &description, &payload)?,))
            },
        )
    });
    linker.allow_shadowing(false);
    bound
}

/// A callee that passed `do`'s checks.
pub(crate) struct Callee {
    /// The registered description it resolved to (narration label, §2.2.2 IS4).
    description: String,
    module: Arc<CacheModule>,
    pub(crate) payload: Outputs,
    /// The payload's JSON text length, charged to `max_stored_bytes` until the frame exits.
    payload_bytes: usize,
}

/// §2.1 `do(description, payload)`.
///
/// Recoverable refusals are returned to the guest (D31): a description or payload key over
/// `max_text_bytes` or `max_embed_text_bytes` (D60 e), a payload that is not a JSON object (`invalid-json`) or over the JSON
/// limits, no registered function scoring `do_min_score` within `arc_core::SCORE_TOLERANCE`
/// (D49) (`not-found`), depth past
/// `max_call_depth`, any per-invocation cap (`limit`), a callee whose instantiation would pass
/// the instance, memory or table count by the host's own count (`limit`), and a callee whose
/// `run` returned `Err` (`callee-failed`). A trap in the callee, and any other instantiation
/// failure, is returned as the import's own error, so it aborts the whole invocation (D31).
///
/// Counted against the shared per-invocation caps (D29): both arguments first
/// (`max_import_arg_bytes`), the payload's JSON bytes (`max_parsed_json_bytes`), one embedder
/// call to resolve `description` plus one per payload key (`max_embed_calls`, and their text
/// to `max_embed_bytes`), one `outputs` handle (`max_outputs_handles`), and the payload's
/// JSON text against `max_stored_bytes` while the callee's frame lives, given back when it
/// exits on every path (ok, `Err`, trap). The resolve (none in an empty registry) and each
/// chunk of at most 8 payload keys run within the shared `max_embed_time`, checked before and
/// after each call; once it is spent the invocation aborts as `ExecError::ResourceLimit`
/// (D60 e).
fn call(
    mut store: StoreContextMut<'_, HostState>,
    description: &str,
    payload: &str,
) -> wasmtime::Result<Result<Resource<OutputsRep>, WitError>> {
    let callee = match store
        .data_mut()
        .timed(|s| prepare(s, description, payload))?
    {
        Ok(callee) => callee,
        Err(e) => return Ok(Err(e)),
    };
    if !Engine::same(store.engine(), callee.module.component().engine()) {
        return Err(wasmtime::Error::new(Abort(ExecError::WrongEngine)));
    }
    let module = Arc::clone(&callee.module);
    let frame = store.data_mut().timed(|s| enter(s, callee))?;
    // The callee's own time is guest time: only the host work around it is timed.
    let ran = run(&mut store, &module);
    let exited = store.data_mut().timed(|s| exit(s, frame));
    // A broken invariant while exiting wins over the callee's outcome (as in `Executor`).
    let (scope, mut layer) = exited?;
    match ran? {
        Ran::Refused(e) => Ok(Err(e)),
        Ran::Returned(Err(msg)) => {
            let max = store.data().config.max_text_bytes;
            Ok(Err(WitError::CalleeFailed(crate::imports::truncate_text(
                msg, max,
            ))))
        }
        Ran::Returned(Ok(())) => store.data_mut().timed(|s| {
            layer.retain(|d| scope.written.contains_key(d));
            Ok(s.push_outputs(layer).map(Resource::new_own))
        }),
    }
}

/// The checks and charges before anything runs (§2.1; D29).
pub(crate) fn prepare(
    s: &mut HostState,
    description: &str,
    payload: &str,
) -> wasmtime::Result<Result<Callee, WitError>> {
    if let Err(e) = s
        .charge_args(&[description, payload])
        .and_then(|()| s.embed_text_limit("description", description))
    {
        return Ok(Err(e));
    }
    let payload_bytes = payload.len();
    // As in `store`, only text within `max_json_bytes` reaches the parser.
    if payload.len() <= s.config.max_json_bytes
        && let Err(e) = s.charge_parse(payload.len())
    {
        return Ok(Err(e));
    }
    let payload = match parse_json(payload, &s.config) {
        Ok(Value::Object(map)) => map,
        Ok(_) => {
            return Ok(Err(WitError::InvalidJson(
                "the do payload must be a JSON object".into(),
            )));
        }
        Err(e) => return Ok(Err(e)),
    };
    if let Some(e) = payload
        .keys()
        .find_map(|k| s.embed_text_limit("payload description", k).err())
    {
        return Ok(Err(e));
    }
    if let Err(e) = s.charge_embed(description) {
        return Ok(Err(e));
    }
    let registry = Arc::clone(&s.registry);
    // An empty registry resolves nothing without embedding, so it needs no embedding time.
    let resolved = if registry.is_empty() {
        Ok(None)
    } else {
        s.embedding(|_| registry.resolve(description))?
    }
    .map_err(|e| wasmtime::Error::new(HostFault(format!("do: {e}"))))?;
    let Some(hit) = resolved else {
        return Ok(Err(WitError::NotFound(description.to_owned())));
    };
    let max = s.config.max_call_depth;
    if s.call_depth() >= max {
        return Ok(Err(WitError::Limit(format!(
            "do nested {} deep, limit is {max}",
            s.call_depth() + 1
        ))));
    }
    // Checked before the callee runs, so a refused `do` costs no callee work; the callee's own
    // handles are freed when it returns, so the count cannot grow while it runs.
    if let Err(e) = s.outputs_room() {
        return Ok(Err(e));
    }
    if let Err(e) = s.charge_embeds(payload.keys().map(String::as_str)) {
        return Ok(Err(e));
    }
    // Last, so nothing can refuse the `do` after the payload is charged; `enter` hands the
    // charge to the callee's scope, whose exit gives it back.
    if let Err(e) = s.charge_payload(payload_bytes) {
        return Ok(Err(e));
    }
    Ok(Ok(Callee {
        description: hit.description.to_owned(),
        module: Arc::clone(hit.item),
        payload,
        payload_bytes,
    }))
}

/// Pushes the callee's layer, pre-populated with the payload moved into it (§2.1; D11, D23),
/// and its scope.
///
/// The payload's keys are embedded within `max_embed_time`, checked per chunk
/// ([`HostState::enter_payload`], D60 e).
pub(crate) fn enter(s: &mut HostState, callee: Callee) -> wasmtime::Result<Frame> {
    let frame = s
        .enter_payload(callee.payload)?
        .map_err(|e| wasmtime::Error::new(HostFault(format!("do: {e}"))))?;
    s.push_scope(callee.description, callee.payload_bytes);
    Ok(frame)
}

/// Ends the callee's scope and pops exactly the layer `enter` pushed (D23), after checking
/// that the context is as deep as right after the push.
pub(crate) fn exit(s: &mut HostState, frame: Frame) -> wasmtime::Result<(Scope, Layer)> {
    let fault = |msg: String| wasmtime::Error::new(HostFault(format!("do: {msg}")));
    let scope = s
        .pop_scope()
        .ok_or_else(|| fault("no callee scope to end".into()))?;
    let depth = s.ctx.depth();
    if depth != scope.ctx_depth {
        // Still pop the frame, so nothing the callee pushed stays on the stack.
        let _ = s.ctx.exit(frame);
        return Err(fault(format!(
            "context depth is {depth} after the callee, expected {}",
            scope.ctx_depth
        )));
    }
    let layer = s.ctx.exit(frame).map_err(|e| fault(e.to_string()))?;
    Ok((scope, layer))
}

/// How a callee run ended without trapping.
enum Ran {
    /// Its `run` returned.
    Returned(Result<(), String>),
    /// Instantiating it would pass the store's instance, memory or table count (D29).
    Refused(WitError),
}

/// Instantiates the callee in the caller's store and calls its `run`. A trap is `Err`.
fn run(store: &mut StoreContextMut<'_, HostState>, module: &CacheModule) -> wasmtime::Result<Ran> {
    // Linking is host work (cached per module, D29 guest time excludes it).
    let engine = store.engine().clone();
    let pre = store
        .data_mut()
        .timed(|s| s.pres.get(&engine, module))
        .map_err(|e| wasmtime::Error::new(Abort(e)))?;
    // wasmtime's count error is untyped, so the host checks the counts itself first (D29): a
    // callee that would pass them is refused recoverably and never instantiated.
    let footprint = module.footprint();
    if !store.data().instantiation_fits(footprint) {
        return Ok(Ran::Refused(WitError::Limit(
            "cannot instantiate the callee: instance, memory or table count limit".into(),
        )));
    }
    let instance = match pre.instantiate(&mut *store) {
        Ok(instance) => instance,
        // Typed failures (fuel, memory growth, a host fault) keep their meaning; anything else
        // is not recognised and aborts (D31). The host's count is exact (`CacheModule::compile`
        // rejects uncountable components), so wasmtime's own count error is a host bug here.
        Err(e) if classify(&e).is_some() => return Err(e),
        Err(e) => {
            return Err(wasmtime::Error::new(Abort(ExecError::Instantiate(
                cap_name(&e.to_string()),
            ))));
        }
    };
    store.data_mut().count_instantiation(footprint);
    Ok(Ran::Returned(instance.call_run(&mut *store)?))
}

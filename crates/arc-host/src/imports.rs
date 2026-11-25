//! The host side of `arc:cache/host` (D26): the store data of one invocation and the imports a
//! guest calls (§2.1 `load`, `store`, `narrate`, and the `outputs` resource `do` returns; `do`
//! itself is in [`crate::dispatch`]).
//!
//! A recoverable problem (a size limit, invalid JSON, an unsupported primitive) is returned to
//! the guest as a `host-error` (D31). A host-side fault (an embedding error, a broken
//! invariant) is returned as a [`HostFault`] trap, which aborts the whole invocation (D31).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_core::{Context, Frame, Layer, LoadHit, Value};
use wasmtime::component::Resource;
use wasmtime::{ResourceLimiter, StoreLimits, StoreLimitsBuilder};

use crate::bindings::arc::cache::host::{Host, HostOutputs, Loaded};
use crate::convert::{ConvertError, convert};
use crate::module::Footprint;
use crate::primitives::PrimitiveError;
use crate::{FunctionRegistry, HostConfig, InvocationStats, Primitives};

pub(crate) use crate::bindings::arc::cache::host::HostError as WitError;

/// A host-side fault inside an import (D31): aborts the invocation as `ExecError::Host`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct HostFault(pub(crate) String);

/// The guest exceeded its guest-time budget (D29): raised by the epoch callback.
#[derive(Debug, thiserror::Error)]
#[error("guest-time budget exceeded")]
pub(crate) struct GuestTimeout;

/// A store limit refused memory or table growth (D29).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct LimitExceeded(pub(crate) &'static str);

/// The guest called a trapped WASI stub (D28). Carries `<interface>#<function>`.
#[derive(Debug, thiserror::Error)]
#[error("called the trapped WASI stub {0}")]
pub(crate) struct WasiStubCalled(pub(crate) String);

/// A nested `do` aborts the invocation with this exact [`crate::ExecError`] (D31): a callee
/// compiled by another engine, or one that does not link against this host.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct Abort(pub(crate) crate::ExecError);

/// [`StoreLimits`] whose refusals are a typed [`LimitExceeded`] error, so the executor can
/// tell a limit from other faults by downcasting rather than by message text (D31), plus the
/// store-wide `max_total_memory_bytes` (D29): a `do` tree shares one store, and every instance
/// in it may own a linear memory up to `max_memory_bytes`.
pub(crate) struct Limiter {
    limits: StoreLimits,
    /// Bytes of all linear memories of the store, as approved by `memory_growing`.
    total_memory: usize,
    max_total_memory: usize,
    /// Largest single linear memory and table approved so far (stats).
    peak_memory: usize,
    peak_table_elements: usize,
}

impl Limiter {
    pub(crate) fn new(config: &HostConfig) -> Self {
        Self {
            limits: StoreLimitsBuilder::new()
                .memory_size(config.max_memory_bytes)
                .instances(usize::try_from(config.max_instances).unwrap_or(usize::MAX))
                .tables(usize::try_from(config.max_tables).unwrap_or(usize::MAX))
                .memories(usize::try_from(config.max_memories).unwrap_or(usize::MAX))
                .table_elements(config.max_table_elements)
                .trap_on_grow_failure(true)
                .build(),
            total_memory: 0,
            max_total_memory: config.max_total_memory_bytes,
            peak_memory: 0,
            peak_table_elements: 0,
        }
    }
}

impl ResourceLimiter for Limiter {
    /// Also called for a memory's initial allocation (`current` = 0), so the total covers
    /// every memory of every instance in the store.
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        match self.limits.memory_growing(current, desired, maximum) {
            Ok(true) => {}
            _ => return Err(wasmtime::Error::new(LimitExceeded("linear memory"))),
        }
        let total = self
            .total_memory
            .saturating_add(desired.saturating_sub(current));
        if total > self.max_total_memory {
            return Err(wasmtime::Error::new(LimitExceeded("total linear memory")));
        }
        // A failed allocation after this traps (`memory_grow_failed`), so the invocation is
        // aborted and the over-count never matters.
        self.total_memory = total;
        self.peak_memory = self.peak_memory.max(desired);
        Ok(true)
    }

    fn memory_grow_failed(&mut self, _error: wasmtime::Error) -> wasmtime::Result<()> {
        Err(wasmtime::Error::new(LimitExceeded("linear memory")))
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        match self.limits.table_growing(current, desired, maximum) {
            Ok(true) => {
                self.peak_table_elements = self.peak_table_elements.max(desired);
                Ok(true)
            }
            _ => Err(wasmtime::Error::new(LimitExceeded("table elements"))),
        }
    }

    fn table_grow_failed(&mut self, _error: wasmtime::Error) -> wasmtime::Result<()> {
        Err(wasmtime::Error::new(LimitExceeded("table elements")))
    }

    fn instances(&self) -> usize {
        self.limits.instances()
    }

    fn tables(&self) -> usize {
        self.limits.tables()
    }

    fn memories(&self) -> usize {
        self.limits.memories()
    }
}

/// One narration line (§2, §2.2.2 IS4): what a function reported while it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NarrationEntry {
    /// Call depth of the narrating function: 0 for the function invoked directly.
    pub depth: usize,
    /// The description the function was invoked under, or [`ENTRY_FUNCTION`] for a direct
    /// [`crate::Executor::invoke`].
    pub function: String,
    /// The narrated text.
    pub text: String,
}

impl NarrationEntry {
    /// A narration entry.
    pub fn new(depth: usize, function: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            depth,
            function: function.into(),
            text: text.into(),
        }
    }
}

/// [`NarrationEntry::function`] of a function run by [`crate::Executor::invoke`].
pub const ENTRY_FUNCTION: &str = "<entry>";

/// The host side of an `outputs` handle (D27): its own resource type, so no other host
/// resource (the WASI stubs use `()`) can pass as one. Never constructed: a handle is a
/// `Resource<OutputsRep>` whose rep keys [`HostState`]'s outputs table.
#[derive(Debug)]
#[allow(unreachable_pub, reason = "bindgen re-exports it with `pub use`")]
pub enum OutputsRep {}

/// One live `outputs` handle (D27): a callee's written set with its embeddings, owned by the
/// call scope whose `do` created it. Nothing is serialised when the handle is created: `load`,
/// `get` and `to-json` serialise what they return into the remaining `max_returned_bytes`
/// (D29), so a written set larger than the budget is never serialised whole.
struct OutputsSlot {
    /// Call depth of the owning scope (0 = the entry function).
    scope: usize,
    layer: Layer,
}

/// One active call scope (§2.1 `do`; D23, D27): the entry function, or a `do` callee.
pub(crate) struct Scope {
    /// The description the function runs under: the resolved registry description for a
    /// callee, or the entry function's (narration labels, D29 narration bytes).
    function: String,
    /// `ctx.depth()` right after this scope's layer was pushed.
    pub(crate) ctx_depth: usize,
    /// Descriptions stored while this scope's layer was on top, the written set (D27), each
    /// with its stored size (description plus JSON text) for `max_stored_bytes` (D29).
    pub(crate) written: BTreeMap<String, usize>,
    /// The JSON text length of the payload `do` handed this scope (0 for the entry function),
    /// charged to `max_stored_bytes` while the scope lives (D29).
    payload_bytes: usize,
}

/// The store data of one top-level invocation and every `do` under it (D25).
///
/// The caller's `Context` is moved in for the call (`Store<T>` needs `T: 'static`) and moved
/// back on every path by the executor. The per-invocation counters (D29) live here once and are
/// shared by the whole `do` tree; nothing resets them for a callee.
pub(crate) struct HostState {
    pub(crate) ctx: Context,
    /// The payload layer's frame (§2.1, D23), exited by the executor.
    pub(crate) frame: Option<Frame>,
    /// The function registry `do` resolves in (§2.1; D13).
    pub(crate) registry: Arc<FunctionRegistry>,
    /// The executor's linked components, used by `do` to instantiate callees.
    pub(crate) pres: Arc<crate::exec::PreCache>,
    /// The model- and tool-backed primitives (§2.1; D26).
    primitives: Arc<dyn Primitives>,
    /// The per-invocation counters (D29), the running totals the limits are checked against
    /// and the peaks reported. [`Self::stats`] fills in the values it derives (guest time,
    /// memory and table peaks, narration count); fuel is the executor's.
    stats: InvocationStats,
    /// The entry function's call scope.
    entry: Scope,
    /// Active `do` callees' scopes, outermost first; the last one is running (D23).
    callees: Vec<Scope>,
    /// Stored bytes so far in the whole tree (`max_stored_bytes`, D29); a popped callee's
    /// entries are not given back, an overwrite in the same layer replaces the old size.
    stored_bytes: usize,
    /// JSON text bytes of the payloads of live `do` callee frames (`max_stored_bytes`, D29),
    /// given back when each frame exits.
    payload_bytes: usize,
    /// Where the last value refused by `json_out` stopped serialising (bytes written).
    #[cfg(test)]
    pub(crate) returned_stopped_at: Option<usize>,
    pub(crate) narration: Vec<NarrationEntry>,
    /// Live `outputs` handles by rep (`max_outputs_handles`, D29).
    outputs: BTreeMap<u32, OutputsSlot>,
    next_rep: u32,
    /// Bytes serialised for the guest so far, refused or not (tests: nothing is serialised
    /// beyond the returned-bytes budget).
    #[cfg(test)]
    pub(crate) serialised_bytes: usize,
    pub(crate) config: HostConfig,
    pub(crate) limiter: Limiter,
    started: Instant,
    #[cfg(test)]
    pub(crate) hooks: TestHooks,
}

/// Test hooks of an invocation, set on the `Executor` and copied into its state.
#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(crate) struct TestHooks {
    /// Extra host-side time inside `load`, `store` and `narrate`.
    pub(crate) host_delay: Duration,
    /// Makes the executor lose the payload frame, so restoring the context fails.
    pub(crate) lose_frame: bool,
    /// Set by the executor to the context depth it finds when it restores the context, before
    /// it exits the payload frame (shows whether nested `do`s exited their own frames).
    pub(crate) restore_depth: Arc<std::sync::Mutex<Option<usize>>>,
    /// Set by the executor, when it restores the context, to the live `do` payload bytes
    /// (D29) it finds: 0 once every callee frame has exited.
    pub(crate) restore_payload_bytes: Arc<std::sync::Mutex<Option<usize>>>,
    /// Makes `do` skip its instance/memory/table count check, so wasmtime's own (untyped)
    /// count error is what stops a callee.
    pub(crate) skip_count_check: bool,
    /// Counts the executor's entry payload admissions (D51).
    pub(crate) admissions: Arc<std::sync::atomic::AtomicUsize>,
}

impl HostState {
    pub(crate) fn new(
        ctx: Context,
        frame: Frame,
        registry: Arc<FunctionRegistry>,
        pres: Arc<crate::exec::PreCache>,
        primitives: Arc<dyn Primitives>,
        function: &str,
        config: &HostConfig,
    ) -> Self {
        let entry = Scope {
            function: function.to_owned(),
            ctx_depth: ctx.depth(),
            written: BTreeMap::new(),
            payload_bytes: 0,
        };
        Self {
            ctx,
            frame: Some(frame),
            registry,
            pres,
            primitives,
            stats: InvocationStats::default(),
            entry,
            callees: Vec::new(),
            stored_bytes: 0,
            payload_bytes: 0,
            #[cfg(test)]
            returned_stopped_at: None,
            narration: Vec::new(),
            outputs: BTreeMap::new(),
            next_rep: 0,
            #[cfg(test)]
            serialised_bytes: 0,
            config: config.clone(),
            limiter: Limiter::new(config),
            started: Instant::now(),
            #[cfg(test)]
            hooks: TestHooks::default(),
        }
    }

    /// Test hook: sleeps for `hooks.host_delay`. Called inside each import body, so removing
    /// an import's `timed` wrapper makes the delay count as guest time.
    #[cfg(test)]
    fn test_delay(&self) {
        std::thread::sleep(self.hooks.host_delay);
    }

    /// The running function's written set's descriptions, in order.
    #[cfg(test)]
    pub(crate) fn written_descriptions(&self) -> Vec<String> {
        self.scope().written.keys().cloned().collect()
    }

    /// The running call scope.
    fn scope(&self) -> &Scope {
        self.callees.last().unwrap_or(&self.entry)
    }

    fn scope_mut(&mut self) -> &mut Scope {
        self.callees.last_mut().unwrap_or(&mut self.entry)
    }

    /// Call depth of the running function: 0 for the entry function.
    pub(crate) fn call_depth(&self) -> usize {
        self.callees.len()
    }

    /// Takes the entry function's written set (D27).
    pub(crate) fn take_entry_written(&mut self) -> BTreeMap<String, usize> {
        std::mem::take(&mut self.entry.written)
    }

    /// Starts a callee's scope (§2.1 `do`) right after its layer was pushed. `payload_bytes`
    /// were charged by [`Self::charge_payload`] and are given back by [`Self::pop_scope`].
    pub(crate) fn push_scope(&mut self, function: String, payload_bytes: usize) {
        let ctx_depth = self.ctx.depth();
        self.callees.push(Scope {
            function,
            ctx_depth,
            written: BTreeMap::new(),
            payload_bytes,
        });
        self.stats.peak_call_depth = self.stats.peak_call_depth.max(self.callees.len());
    }

    /// Ends the running callee's scope, gives back its payload bytes (D29) and frees the
    /// `outputs` handles it owned: they lived in the callee instance's handle table, which
    /// nothing can reach again (D27). `None` if the entry function is running (a host bug).
    pub(crate) fn pop_scope(&mut self) -> Option<Scope> {
        let depth = self.call_depth();
        let scope = self.callees.pop()?;
        self.payload_bytes = self.payload_bytes.saturating_sub(scope.payload_bytes);
        self.outputs.retain(|_, slot| slot.scope != depth);
        Some(scope)
    }

    /// Live `do` payload bytes (D29).
    #[cfg(test)]
    pub(crate) fn live_payload_bytes(&self) -> usize {
        self.payload_bytes
    }

    /// Charges a `do` payload's JSON text length to `max_stored_bytes` (D29) until the callee's
    /// frame exits, or refuses it.
    pub(crate) fn charge_payload(&mut self, len: usize) -> Result<(), WitError> {
        let total = self
            .stored_bytes
            .saturating_add(self.payload_bytes)
            .saturating_add(len);
        let max = self.config.max_stored_bytes;
        if total > max {
            return Err(WitError::Limit(format!(
                "stored values and live do payloads would be {total} bytes, limit is {max}"
            )));
        }
        self.payload_bytes = self.payload_bytes.saturating_add(len);
        self.stats.peak_stored_bytes = self.stats.peak_stored_bytes.max(total);
        Ok(())
    }

    /// Charges the byte length of an import's string and JSON arguments to
    /// `max_import_arg_bytes` (D29), before the import does any other host work, or refuses
    /// them. The canonical-ABI copy of the arguments has already happened by then (bounded by
    /// guest time and `max_total_memory_bytes`).
    pub(crate) fn charge_args(&mut self, args: &[&str]) -> Result<(), WitError> {
        let len = args.iter().fold(0usize, |n, a| n.saturating_add(a.len()));
        let total = self.stats.import_arg_bytes.saturating_add(len);
        let max = self.config.max_import_arg_bytes;
        if total > max {
            return Err(WitError::Limit(format!(
                "this invocation would pass {total} bytes of import arguments, limit is {max}"
            )));
        }
        self.stats.import_arg_bytes = total;
        Ok(())
    }

    /// Whether one more `outputs` handle fits in `max_outputs_handles` (D29). `do` checks it
    /// before running the callee, so a refused `do` costs no callee work.
    pub(crate) fn outputs_room(&self) -> Result<(), WitError> {
        let max = self.config.max_outputs_handles;
        if self.outputs.len() >= max {
            return Err(WitError::Limit(format!(
                "this invocation holds {max} outputs handles, the limit"
            )));
        }
        Ok(())
    }

    /// Adds a callee's outputs as a handle owned by the running scope, within
    /// `max_outputs_handles` (D29). Serialises nothing (see [`OutputsSlot`]).
    pub(crate) fn push_outputs(&mut self, layer: Layer) -> Result<u32, WitError> {
        self.outputs_room()?;
        let rep = self.next_rep;
        let next = rep.checked_add(1).ok_or_else(|| {
            WitError::Limit("this invocation created too many outputs handles".into())
        })?;
        self.next_rep = next;
        let scope = self.call_depth();
        self.outputs.insert(rep, OutputsSlot { scope, layer });
        self.stats.peak_outputs_handles = self.stats.peak_outputs_handles.max(self.outputs.len());
        Ok(rep)
    }

    /// Whether instantiating `footprint` more keeps the store within `max_instances`,
    /// `max_memories` and `max_tables` (D29), by the host's own count: `wasmtime`'s count
    /// error is untyped, so `do` checks this first and refuses a callee recoverably.
    pub(crate) fn instantiation_fits(&self, footprint: Footprint) -> bool {
        #[cfg(test)]
        if self.hooks.skip_count_check {
            return true;
        }
        let after = self.instantiated().plus(footprint);
        after.instances <= self.config.max_instances
            && after.memories <= self.config.max_memories
            && after.tables <= self.config.max_tables
    }

    /// Instances, memories and tables instantiated so far, as the host counts them.
    fn instantiated(&self) -> Footprint {
        let s = &self.stats;
        Footprint {
            instances: s.instances,
            memories: s.memories,
            tables: s.tables,
        }
    }

    /// Counts a successful instantiation.
    pub(crate) fn count_instantiation(&mut self, footprint: Footprint) {
        let after = self.instantiated().plus(footprint);
        (self.stats.instances, self.stats.memories, self.stats.tables) =
            (after.instances, after.memories, after.tables);
    }

    /// What this invocation used so far (D29), except fuel, which the store holds.
    pub(crate) fn stats(&self) -> InvocationStats {
        InvocationStats {
            guest_time: self.guest_time(),
            peak_memory_bytes: self.limiter.peak_memory,
            total_memory_bytes: self.limiter.total_memory,
            peak_table_elements: self.limiter.peak_table_elements,
            narration_entries: self.narration.len(),
            ..self.stats.clone()
        }
    }

    /// The `outputs` handle's slot, if it belongs to the running scope. A rep of another scope
    /// is a host fault: wasmtime keeps handle tables per instance, so it cannot happen (D27).
    fn outputs_slot(&self, handle: &Resource<OutputsRep>) -> wasmtime::Result<&OutputsSlot> {
        match self.outputs.get(&handle.rep()) {
            Some(slot) if slot.scope == self.call_depth() => Ok(slot),
            _ => Err(fault("outputs", "handle is not live in this call scope")),
        }
    }

    /// Counts `len` bytes of JSON returned to the guest against `max_returned_bytes` (D29), or
    /// refuses them. Copying values out happens in host time, outside the guest-time budget.
    pub(crate) fn charge_returned(&mut self, len: usize) -> Result<(), WitError> {
        let total = self.stats.returned_bytes.saturating_add(len);
        let max = self.config.max_returned_bytes;
        if total > max {
            return Err(WitError::Limit(format!(
                "this invocation would return {total} JSON bytes, limit is {max}"
            )));
        }
        self.stats.returned_bytes = total;
        Ok(())
    }

    /// Charges the entry payload's `keys` keys of `bytes` bytes, admitted by the executor
    /// within the limits, to `max_embed_calls` and `max_embed_bytes`, as a `do` payload's keys
    /// are charged for its callee (D51).
    pub(crate) fn count_entry_keys(&mut self, keys: usize, bytes: usize) {
        self.stats.embed_calls = self.stats.embed_calls.saturating_add(keys);
        self.stats.embed_bytes = self.stats.embed_bytes.saturating_add(bytes);
    }

    /// Counts embedding `text` against `max_embed_calls` and `max_embed_bytes` (D29), or
    /// refuses it.
    pub(crate) fn charge_embed(&mut self, text: &str) -> Result<(), WitError> {
        self.charge_embeds([text])
    }

    /// Counts one embedder call per text against `max_embed_calls` and their UTF-8 bytes
    /// against `max_embed_bytes` (D29), or refuses them all.
    pub(crate) fn charge_embeds<'a>(
        &mut self,
        texts: impl IntoIterator<Item = &'a str>,
    ) -> Result<(), WitError> {
        let (n, len) = texts.into_iter().fold((0usize, 0usize), |(n, len), t| {
            (n.saturating_add(1), len.saturating_add(t.len()))
        });
        let max = self.config.max_embed_calls;
        let calls = self.stats.embed_calls.saturating_add(n);
        if calls > max {
            return Err(WitError::Limit(format!(
                "this invocation would make {calls} embedder calls, limit is {max}"
            )));
        }
        let max = self.config.max_embed_bytes;
        let bytes = self.stats.embed_bytes.saturating_add(len);
        if bytes > max {
            return Err(WitError::Limit(format!(
                "this invocation would embed {bytes} bytes of text, limit is {max}"
            )));
        }
        self.stats.embed_calls = calls;
        self.stats.embed_bytes = bytes;
        Ok(())
    }

    /// Counts `len` JSON bytes against `max_parsed_json_bytes` (D29), or refuses them.
    pub(crate) fn charge_parse(&mut self, len: usize) -> Result<(), WitError> {
        let total = self.stats.parsed_json_bytes.saturating_add(len);
        let max = self.config.max_parsed_json_bytes;
        if total > max {
            return Err(WitError::Limit(format!(
                "this invocation would parse {total} JSON bytes, limit is {max}"
            )));
        }
        self.stats.parsed_json_bytes = total;
        Ok(())
    }

    /// Wall time since the invocation started, minus time spent inside host imports (D29).
    pub(crate) fn guest_time(&self) -> Duration {
        self.started.elapsed().saturating_sub(self.stats.host_time)
    }

    /// Runs one import body, adding its duration to the host time (D29).
    pub(crate) fn timed<R>(&mut self, body: impl FnOnce(&mut Self) -> R) -> R {
        let start = Instant::now();
        let result = body(self);
        self.stats.host_time = self.stats.host_time.saturating_add(start.elapsed());
        result
    }

    pub(crate) fn text_limit(&self, what: &str, text: &str) -> Result<(), WitError> {
        let max = self.config.max_text_bytes;
        if text.len() > max {
            return Err(WitError::Limit(format!(
                "{what} is {} bytes, limit is {max}",
                text.len()
            )));
        }
        Ok(())
    }

    /// [`HostState::text_limit`], then `max_embed_text_bytes` (D60 e): for a text the
    /// embedder may be handed. A refusal names the limit; nothing is truncated.
    pub(crate) fn embed_text_limit(&self, what: &str, text: &str) -> Result<(), WitError> {
        self.text_limit(what, text)?;
        let max = self.config.max_embed_text_bytes;
        if text.len() > max {
            return Err(WitError::Limit(format!(
                "{what} is {} bytes, max_embed_text_bytes is {max}",
                text.len()
            )));
        }
        Ok(())
    }

    /// Checks `max_embed_time` right before an embedder call (D60 e): once the invocation's
    /// embedder time is spent, no call starts and the invocation aborts as
    /// [`crate::ExecError::ResourceLimit`]. Stopping the returned clock adds the call's time
    /// and checks again, so a call that spends the budget fails too, even as the last one.
    pub(crate) fn embed_clock(&self) -> wasmtime::Result<EmbedClock> {
        within_embed_time(self.stats.embed_time, self.config.max_embed_time)?;
        Ok(EmbedClock(Instant::now()))
    }

    /// Runs one embedder call within `max_embed_time` ([`HostState::embed_clock`]).
    pub(crate) fn embedding<R>(
        &mut self,
        call: impl FnOnce(&mut Self) -> R,
    ) -> wasmtime::Result<R> {
        let clock = self.embed_clock()?;
        let result = call(self);
        clock.stop(&mut self.stats, &self.config)?;
        Ok(result)
    }

    /// Pushes a `do` callee's payload layer (§2.1; D11) with [`enter_metered`], within the
    /// invocation's `max_embed_time` (D60 e). Over the budget nothing is pushed and the
    /// invocation aborts; another failure (the embedder's own) is the context's error.
    pub(crate) fn enter_payload(
        &mut self,
        payload: arc_core::Outputs,
    ) -> wasmtime::Result<Result<Frame, arc_core::ContextError>> {
        let entered = enter_metered(
            &mut self.ctx,
            payload,
            self.stats.embed_time,
            self.config.max_embed_time,
        );
        self.stats.embed_time = entered.spent;
        if entered.budget_hit {
            return Err(wasmtime::Error::new(LimitExceeded(EMBED_TIME_SPENT)));
        }
        Ok(entered.result)
    }

    /// Adds the embedder time of the entry payload's keys, metered by the executor before the
    /// guest ran, to `max_embed_time` (D60 e).
    pub(crate) fn count_entry_embed_time(&mut self, spent: Duration) {
        self.stats.embed_time = self.stats.embed_time.saturating_add(spent);
    }
}

/// `Err` (the [`LimitExceeded`] abort) once `spent` has reached `max_embed_time` (D60 e).
fn within_embed_time(spent: Duration, max: Duration) -> wasmtime::Result<()> {
    if spent >= max {
        return Err(wasmtime::Error::new(LimitExceeded(EMBED_TIME_SPENT)));
    }
    Ok(())
}

/// What [`enter_metered`] did.
pub(crate) struct MeteredEntry {
    /// The pushed frame, or why nothing was pushed.
    pub(crate) result: Result<Frame, arc_core::ContextError>,
    /// The invocation's embedder time afterwards.
    pub(crate) spent: Duration,
    /// The budget stopped the embedding (nothing was pushed). `false` when the embedder
    /// itself failed, even in the call that crossed the budget.
    pub(crate) budget_hit: bool,
}

/// Pushes `payload` onto `ctx` (§2.1; D11) with its keys embedded by the context's own
/// embedder in calls of at most [`EMBED_CHUNK`] texts, `max` checked against the embedder
/// time before each call and after it (D60 e): no call starts once `spent` reaches `max`,
/// and a call that reaches it stops the embedding. An empty payload embeds nothing and needs
/// no budget. Used for `do` payloads and for the entry payload.
pub(crate) fn enter_metered(
    ctx: &mut Context,
    payload: arc_core::Outputs,
    spent: Duration,
    max: Duration,
) -> MeteredEntry {
    let budget = EmbedBudget {
        spent: std::cell::Cell::new(spent),
        max,
        hit: std::cell::Cell::new(false),
    };
    let result = ctx.enter_metered(payload, EMBED_CHUNK, &budget);
    MeteredEntry {
        result,
        spent: budget.spent.get(),
        budget_hit: budget.hit.get(),
    }
}

/// The [`arc_core::EmbedMeter`] of [`enter_metered`].
struct EmbedBudget {
    /// The invocation's embedder time, this payload's calls included.
    spent: std::cell::Cell<Duration>,
    max: Duration,
    /// Set when this meter stopped the embedding.
    hit: std::cell::Cell<bool>,
}

impl EmbedBudget {
    fn over(&self) -> Result<(), arc_embed::EmbedError> {
        if self.spent.get() >= self.max {
            self.hit.set(true);
            return Err(arc_embed::EmbedError::backend(EMBED_TIME_SPENT));
        }
        Ok(())
    }
}

impl arc_core::EmbedMeter for EmbedBudget {
    fn before(&self) -> Result<(), arc_embed::EmbedError> {
        self.over()
    }

    fn after(&self, elapsed: Duration) -> Result<(), arc_embed::EmbedError> {
        self.spent.set(self.spent.get().saturating_add(elapsed));
        self.over()
    }
}

/// The [`crate::ExecError::ResourceLimit`] text of a spent `max_embed_time` (D60 e).
pub(crate) const EMBED_TIME_SPENT: &str = "embedding time (max_embed_time)";

/// Most texts per embedder call of a payload's keys (D60 e): `max_embed_time` is checked
/// before and after each such call, so a spent budget is passed by at most one call of 8
/// texts. M5/05 measured 12.85 s for 8 texts at 2048 tokens (unloaded) and 1.84-2.14 s per
/// such text on a loaded machine, so about 17 s at worst (derived, 8 x 2.14 s).
pub(crate) const EMBED_CHUNK: usize = 8;

/// Times one embedder call against `max_embed_time` (D60 e); from [`HostState::embed_clock`].
#[must_use = "stop the clock to charge the call's time"]
pub(crate) struct EmbedClock(Instant);

impl EmbedClock {
    /// Adds the time since the clock started to `stats.embed_time`, then checks
    /// `max_embed_time` again (D60 e): `Err` (the abort) if the call spent it.
    fn stop(self, stats: &mut InvocationStats, config: &HostConfig) -> wasmtime::Result<()> {
        stats.embed_time = stats.embed_time.saturating_add(self.0.elapsed());
        within_embed_time(stats.embed_time, config.max_embed_time)
    }
}

/// `text` cut to at most `max` bytes on a char boundary.
pub(crate) fn truncate_text(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut cut = max;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    text
}

/// Deepest nesting of arrays and objects in `text`, ignoring brackets inside strings. Exact for
/// valid JSON; for invalid JSON it is only an estimate, and parsing then fails anyway.
fn json_depth(text: &str) -> usize {
    let (mut depth, mut max) = (0usize, 0usize);
    let (mut in_string, mut escaped) = (false, false);
    for b in text.bytes() {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                max = max.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// Parses a guest's JSON text (D26) under `max_json_bytes` and `max_json_depth` (D29), both
/// checked before parsing. `serde_json`'s own recursion limit stays on (never
/// `unbounded_depth`). Error messages never quote the input.
pub(crate) fn parse_json(text: &str, config: &HostConfig) -> Result<Value, WitError> {
    if text.len() > config.max_json_bytes {
        return Err(WitError::Limit(format!(
            "JSON value is {} bytes, limit is {}",
            text.len(),
            config.max_json_bytes
        )));
    }
    let depth = json_depth(text);
    if depth > config.max_json_depth {
        return Err(WitError::Limit(format!(
            "JSON value is nested {depth} deep, limit is {}",
            config.max_json_depth
        )));
    }
    serde_json::from_str(text).map_err(|e| {
        WitError::InvalidJson(format!(
            "invalid JSON at line {} column {}",
            e.line(),
            e.column()
        ))
    })
}

/// A writer that refuses to grow past `max` bytes.
struct Bounded {
    buf: Vec<u8>,
    max: usize,
}

impl std::io::Write for Bounded {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.len() > self.max.saturating_sub(self.buf.len()) {
            return Err(std::io::Error::other("over the returned-bytes budget"));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What `write` writes, if it fits in `max` bytes. Otherwise writing stops as soon as the next
/// write would pass `max`, and `Err(n)` gives the `n` bytes written by then.
fn within(
    max: usize,
    write: impl FnOnce(&mut Bounded) -> Result<(), serde_json::Error>,
) -> Result<String, usize> {
    let mut out = Bounded {
        buf: Vec::new(),
        max,
    };
    write(&mut out).map_err(|_| out.buf.len())?;
    // `serde_json` writes UTF-8 only, so the lossy branch never runs.
    Ok(String::from_utf8(out.buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// `value` as JSON text if it fits in `max` bytes, else `Err` with the bytes written when
/// serialisation stopped ([`within`]). Serialising a `Value` can only fail when the writer
/// refuses (its keys are strings).
pub(crate) fn json_within(value: &Value, max: usize) -> Result<String, usize> {
    within(max, |out| serde_json::to_writer(out, value))
}

/// Why a value fails [`min_json_len`] (D51).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TooBig {
    /// Its JSON takes at least this many bytes, more than the room.
    Long(usize),
    /// It nests at least this many levels, more than the depth limit.
    Deep(usize),
}

fn grow(used: &mut usize, n: usize, room: usize) -> Result<(), TooBig> {
    *used = used.saturating_add(n);
    if *used > room {
        return Err(TooBig::Long(*used));
    }
    Ok(())
}

/// The fewest JSON bytes `value` can take (a string's raw bytes plus its quotes, the
/// structure bytes, one byte per number), if that fits `room` and it nests at most
/// `max_depth` levels, `value` itself being at `level` (D51). Iterative and stops as soon as
/// either limit is passed, so it visits at most about `room` values, never recurses and never
/// reads a string's contents: a cheap pre-pass before serialising a borrowed value.
pub(crate) fn min_json_len(
    value: &Value,
    level: usize,
    room: usize,
    max_depth: usize,
) -> Result<usize, TooBig> {
    let mut used = 0usize;
    let mut stack = vec![(value, level)];
    while let Some((value, level)) = stack.pop() {
        match value {
            Value::Null | Value::Bool(true) => grow(&mut used, 4, room)?,
            Value::Bool(false) => grow(&mut used, 5, room)?,
            Value::Number(_) => grow(&mut used, 1, room)?,
            Value::String(s) => grow(&mut used, s.len().saturating_add(2), room)?,
            Value::Array(items) => {
                if level > max_depth {
                    return Err(TooBig::Deep(level));
                }
                // Brackets plus one comma between items: at least one byte per item, so the
                // stack never holds more than `room` values.
                grow(&mut used, items.len().saturating_add(1).max(2), room)?;
                stack.extend(items.iter().map(|v| (v, level + 1)));
            }
            Value::Object(map) => {
                if level > max_depth {
                    return Err(TooBig::Deep(level));
                }
                grow(&mut used, map.len().saturating_add(1).max(2), room)?;
                for (key, v) in map {
                    grow(&mut used, key.len().saturating_add(3), room)?;
                    stack.push((v, level + 1));
                }
            }
        }
    }
    Ok(used)
}

/// [`min_json_len`] of `entries` as one JSON object (an `outputs` layer, an entry payload).
pub(crate) fn entries_min_len<'a>(
    entries: impl ExactSizeIterator<Item = (&'a str, &'a Value)>,
    room: usize,
    max_depth: usize,
) -> Result<usize, TooBig> {
    let mut used = 0usize;
    grow(&mut used, entries.len().saturating_add(1).max(2), room)?;
    for (key, value) in entries {
        grow(&mut used, key.len().saturating_add(3), room)?;
        let inner =
            min_json_len(value, 2, room.saturating_sub(used), max_depth).map_err(|e| match e {
                TooBig::Long(n) => TooBig::Long(used.saturating_add(n)),
                deep @ TooBig::Deep(_) => deep,
            })?;
        grow(&mut used, inner, room)?;
    }
    Ok(used)
}

/// Why a borrowed value was not serialised for the guest.
pub(crate) enum Stop {
    /// Over the room: serialisation stopped after this many bytes (0 when the pre-pass refused).
    Written(usize),
    /// Nested deeper than `max_json_depth` (this many levels at least).
    Deep(usize),
}

impl From<TooBig> for Stop {
    fn from(e: TooBig) -> Self {
        match e {
            TooBig::Long(_) => Self::Written(0),
            TooBig::Deep(level) => Self::Deep(level),
        }
    }
}

/// A borrowed context value as JSON within `room`, after the [`min_json_len`] pre-pass (D51).
fn value_within(value: &Value, room: usize, max_depth: usize) -> Result<String, Stop> {
    min_json_len(value, 1, room, max_depth)?;
    json_within(value, room).map_err(Stop::Written)
}

/// A whole `outputs` layer as JSON within `room`, after the pre-pass (D51).
fn layer_within(layer: &Layer, room: usize, max_depth: usize) -> Result<String, Stop> {
    entries_min_len(layer.iter(), room, max_depth)?;
    entries_json_within(layer.iter(), room).map_err(Stop::Written)
}

/// A `load` hit for the guest if its description's raw bytes plus its value's JSON fit in
/// `room` (D51): the description copied and the value serialised. If the description alone
/// does not fit, the value is not looked at.
fn hit_within(hit: &LoadHit<'_>, room: usize, max_depth: usize) -> Result<(String, String), Stop> {
    let rest = room
        .checked_sub(hit.description.len())
        .ok_or(Stop::Written(0))?;
    let value = value_within(hit.value, rest, max_depth)?;
    Ok((hit.description.to_owned(), value))
}

/// A writer that only counts, and refuses once the count passes `max`.
struct Counter {
    written: usize,
    max: usize,
}

impl std::io::Write for Counter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.written = self.written.saturating_add(data.len());
        if self.written > self.max {
            return Err(std::io::Error::other("over the limit"));
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The JSON length of `payload` if it is at most `max`; otherwise `Err` with the count where
/// counting stopped, just past `max` (D51). Builds no text.
pub(crate) fn payload_json_len(payload: &arc_core::Outputs, max: usize) -> Result<usize, usize> {
    let mut counter = Counter { written: 0, max };
    match serde_json::to_writer(&mut counter, payload) {
        Ok(()) => Ok(counter.written),
        Err(_) => Err(counter.written),
    }
}

/// `entries` as one JSON object (in their order) if it fits in `max` bytes, like
/// [`json_within`]: an `outputs` layer, or an entry payload (D51).
pub(crate) fn entries_json_within<'a>(
    entries: impl Iterator<Item = (&'a str, &'a Value)>,
    max: usize,
) -> Result<String, usize> {
    use std::io::Write as _;
    within(max, |out| {
        out.write_all(b"{").map_err(serde_json::Error::io)?;
        for (i, (description, value)) in entries.enumerate() {
            if i > 0 {
                out.write_all(b",").map_err(serde_json::Error::io)?;
            }
            serde_json::to_writer(&mut *out, description)?;
            out.write_all(b":").map_err(serde_json::Error::io)?;
            serde_json::to_writer(&mut *out, value)?;
        }
        out.write_all(b"}").map_err(serde_json::Error::io)
    })
}

fn fault(what: &str, e: impl std::fmt::Display) -> wasmtime::Error {
    wasmtime::Error::new(HostFault(format!("{what}: {e}")))
}

impl HostState {
    /// The checks of `store` that come before any work: text limits (`max_text_bytes`,
    /// `max_embed_text_bytes`), `max_stored_entries` and
    /// `max_stored_bytes` (D29), counted over the whole `do` tree together with the live `do`
    /// payloads; only an overwrite in the running scope's own layer replaces an earlier size.
    /// Returns the entry's size and the new stored total (payloads not included).
    fn admit_store(&self, description: &str, value: &str) -> Result<(usize, usize), WitError> {
        // Every description in the top layer came through this cap or the payload-key cap,
        // so checking an overwrite too refuses nothing that could be stored.
        self.embed_text_limit("description", description)?;
        let previous = self.scope().written.get(description).copied();
        let max_entries = self.config.max_stored_entries;
        if previous.is_none() && self.stats.stored_entries >= max_entries {
            return Err(WitError::Limit(format!(
                "this invocation stored {max_entries} descriptions, the limit"
            )));
        }
        let size = description.len().saturating_add(value.len());
        let total = self
            .stored_bytes
            .saturating_sub(previous.unwrap_or(0))
            .saturating_add(size);
        let max_bytes = self.config.max_stored_bytes;
        let live = total.saturating_add(self.payload_bytes);
        if live > max_bytes {
            return Err(WitError::Limit(format!(
                "stored values and live do payloads would be {live} bytes, limit is {max_bytes}"
            )));
        }
        Ok((size, total))
    }
}

impl Host for HostState {
    /// §2.1 `load`: searches the layers top-down (D12), so a guest also sees its callers'
    /// layers below its payload layer (D27). A miss is `Ok(None)`. Each call embeds the query
    /// and counts against `max_embed_calls` and `max_embed_bytes` (D29); the query must fit
    /// `max_embed_text_bytes`, and the call (with its search) runs within `max_embed_time`
    /// (D60 e).
    fn load(&mut self, query: String) -> wasmtime::Result<Result<Option<Loaded>, WitError>> {
        self.timed(|s| {
            #[cfg(test)]
            s.test_delay();
            if let Err(e) = s
                .charge_args(&[&query])
                .and_then(|()| s.embed_text_limit("query", &query))
                .and_then(|()| s.charge_embed(&query))
            {
                return Ok(Err(e));
            }
            // Borrowed, never copied (D51): the hit is serialised within the remaining budget,
            // so a refused value stops there instead of being copied or serialised whole.
            let room = s.returned_room();
            let clock = s.embed_clock()?;
            let found = s.ctx.load_ref(&query);
            clock.stop(&mut s.stats, &s.config)?;
            let found = found.map_err(|e| fault("load", e))?;
            let Some((_, hit)) = found else {
                return Ok(Ok(None));
            };
            let (serialised, score) = (hit_within(&hit, room, s.config.max_json_depth), hit.score);
            Ok(s.returned_hit(serialised, score).map(Some))
        })
    }

    /// §2.1 `store`: writes to the top layer, which is the payload layer (D11: an exact
    /// description is overwritten in place), and records the description in the written set
    /// (D27).
    ///
    /// Bounded per invocation (D29): `max_stored_entries` distinct descriptions,
    /// `max_stored_bytes` of live description plus JSON text (an overwrite replaces the old
    /// size), `max_parsed_json_bytes` handed to the parser (accepted or not), and
    /// `max_embed_calls`/`max_embed_bytes` (a new description is embedded; an overwrite is
    /// not). Both arguments are charged to `max_import_arg_bytes` first. The description must
    /// fit `max_embed_text_bytes`, and embedding a new one runs within `max_embed_time`
    /// (D60 e).
    fn store(
        &mut self,
        description: String,
        value: String,
    ) -> wasmtime::Result<Result<(), WitError>> {
        self.timed(|s| {
            #[cfg(test)]
            s.test_delay();
            if let Err(e) = s.charge_args(&[&description, &value]) {
                return Ok(Err(e));
            }
            let (size, total) = match s.admit_store(&description, &value) {
                Ok(admitted) => admitted,
                Err(e) => return Ok(Err(e)),
            };
            let value = match s.guest_json(&value) {
                Ok(v) => v,
                Err(e) => return Ok(Err(e)),
            };
            let stored = if s.ctx.top().get_exact(&description).is_none() {
                if let Err(e) = s.charge_embed(&description) {
                    return Ok(Err(e));
                }
                s.embedding(|s| s.ctx.store(&description, value))?
            } else {
                // An overwrite embeds nothing (D11), so it needs no embedding time.
                s.ctx.store(&description, value)
            };
            stored.map_err(|e| fault("store", e))?;
            if s.scope_mut().written.insert(description, size).is_none() {
                s.stats.stored_entries += 1;
            }
            s.stored_bytes = total;
            s.stats.peak_stored_bytes = s
                .stats
                .peak_stored_bytes
                .max(total.saturating_add(s.payload_bytes));
            Ok(Ok(()))
        })
    }

    /// §2 `narrate`: appends to the trace returned with the outputs, within
    /// `max_text_bytes`, `max_narration_entries` and `max_narration_bytes` (D29). Each entry
    /// counts its text plus the description of the narrating function, which it carries.
    fn narrate(&mut self, text: String) -> wasmtime::Result<Result<(), WitError>> {
        self.timed(|s| {
            #[cfg(test)]
            s.test_delay();
            if let Err(e) = s
                .charge_args(&[&text])
                .and_then(|()| s.text_limit("narration", &text))
            {
                return Ok(Err(e));
            }
            let max_entries = s.config.max_narration_entries;
            if s.narration.len() >= max_entries {
                return Ok(Err(WitError::Limit(format!(
                    "narration has {max_entries} entries, the limit"
                ))));
            }
            let function = s.scope().function.clone();
            let bytes = s
                .stats
                .narration_bytes
                .saturating_add(function.len())
                .saturating_add(text.len());
            let max_bytes = s.config.max_narration_bytes;
            if bytes > max_bytes {
                return Ok(Err(WitError::Limit(format!(
                    "narration would be {bytes} bytes, limit is {max_bytes}"
                ))));
            }
            s.stats.narration_bytes = bytes;
            let depth = s.call_depth();
            s.narration.push(NarrationEntry::new(depth, function, text));
            Ok(Ok(()))
        })
    }

    /// Never called: the executor shadows this binding with [`crate::dispatch`]'s `do`, which
    /// needs the store to instantiate the callee. Faults if it ever is.
    fn do_(
        &mut self,
        _description: String,
        _payload: String,
    ) -> wasmtime::Result<Result<Resource<OutputsRep>, WitError>> {
        Err(fault("do", "bound without the executor's dispatcher"))
    }

    /// §2.1 `lm(prompt)` (D26): one [`Primitives::lm`] call. The prompt must fit
    /// `max_text_bytes`; the text returned is cut to it and charged to `max_returned_bytes`.
    fn lm(&mut self, prompt: String) -> wasmtime::Result<Result<String, WitError>> {
        Ok(self.timed(|s| {
            s.charge_args(&[&prompt])?;
            s.text_limit("prompt", &prompt)?;
            let text = s.call_primitive(false, |p| p.lm(&prompt))?;
            let text = truncate_text(text, s.config.max_text_bytes);
            let max = s.config.max_returned_bytes;
            if s.charge_returned(text.len()).is_err() {
                // As for a refused value (`returned`): the budget is used up, so the next
                // primitive is refused before it is called (D51).
                s.stats.returned_bytes = max;
                return Err(WitError::Limit(format!(
                    "this invocation would return {} more bytes of lm text, over the \
                     returned-bytes limit of {max}",
                    text.len()
                )));
            }
            Ok(text)
        }))
    }

    /// §2.1 `extract(text, description)` (D26): one [`Primitives::extract`] call, whose output
    /// must be one JSON value within the JSON limits (else `invalid-json`).
    fn extract(
        &mut self,
        text: String,
        description: String,
    ) -> wasmtime::Result<Result<String, WitError>> {
        Ok(self.timed(|s| {
            s.charge_args(&[&text, &description])?;
            s.text_limit("text", &text)?;
            s.text_limit("description", &description)?;
            let out = s.call_primitive(true, |p| p.extract(&text, &description))?;
            let value = s.model_value(&out)?;
            s.json_out(&value)
        }))
    }

    /// §2.1 `convert(value, target)` (D26): deterministic, in the host ([`crate::convert`]);
    /// never calls [`Primitives`] and is not counted against `max_primitive_calls`.
    fn convert(
        &mut self,
        value: String,
        target: String,
    ) -> wasmtime::Result<Result<String, WitError>> {
        Ok(self.timed(|s| {
            s.charge_args(&[&value, &target])?;
            s.text_limit("target", &target)?;
            let value = s.guest_json(&value)?;
            match convert(&value, &target, s.config.convert_percent_as_fraction) {
                Ok(converted) => s.json_out(&converted),
                Err(ConvertError::UnknownTarget) => Err(WitError::Unsupported(
                    "convert targets are integer, number, string and boolean".into(),
                )),
                Err(ConvertError::Failed(why)) => Err(WitError::InvalidJson(truncate_text(
                    format!("{why}, so cannot convert to {target}"),
                    s.config.max_text_bytes,
                ))),
            }
        }))
    }

    /// §2.1 `smart_convert(value, target)` (D26): `convert`, and only if that fails (an
    /// unknown target included) one [`Primitives::smart_convert_fallback`] call, whose output
    /// is validated like `extract`'s. Invalid input JSON never reaches the model. For a known
    /// `convert` target the model's answer goes back through `convert`, so the guest gets a
    /// value of that type (`"12"` → 12) or `invalid-json` (`{"value": 12}`).
    fn smart_convert(
        &mut self,
        value: String,
        target: String,
    ) -> wasmtime::Result<Result<String, WitError>> {
        Ok(self.timed(|s| {
            s.charge_args(&[&value, &target])?;
            s.text_limit("target", &target)?;
            let value = s.guest_json(&value)?;
            if let Ok(converted) = convert(&value, &target, s.config.convert_percent_as_fraction) {
                return s.json_out(&converted);
            }
            let out = s.call_primitive(true, |p| p.smart_convert_fallback(&value, &target))?;
            let answer = s.model_value(&out)?;
            let answer = match convert(&answer, &target, s.config.convert_percent_as_fraction) {
                Ok(typed) => typed,
                Err(ConvertError::UnknownTarget) => answer,
                Err(ConvertError::Failed(why)) => {
                    return Err(WitError::InvalidJson(truncate_text(
                        format!("model answer: {why}, so not a valid {target}"),
                        s.config.max_text_bytes,
                    )));
                }
            };
            s.json_out(&answer)
        }))
    }

    /// §2.1 `invoke_tool(name, args)` (D26): one [`Primitives::invoke_tool`] call; its output
    /// is validated like `extract`'s.
    fn invoke_tool(
        &mut self,
        name: String,
        args: String,
    ) -> wasmtime::Result<Result<String, WitError>> {
        Ok(self.timed(|s| {
            s.charge_args(&[&name, &args])?;
            s.text_limit("tool name", &name)?;
            let args = s.guest_json(&args)?;
            let out = s.call_primitive(true, |p| p.invoke_tool(&name, &args))?;
            let value = s.model_value(&out)?;
            s.json_out(&value)
        }))
    }
}

/// Helpers of the model- and tool-backed primitives (§2.1; D26, D29).
impl HostState {
    /// Runs one [`Primitives`] call within `max_primitive_calls` and `max_primitive_time`
    /// (D29), both checked **before** the call and shared by the whole `do` tree; once either
    /// is used up the guest gets `limit` and the implementation is not called. So it is once
    /// `max_returned_bytes` is used up, and, for a primitive whose reply is JSON (`json_reply`:
    /// `extract`, `smart-convert`'s model half, `invoke-tool`), once `max_parsed_json_bytes` is
    /// (D51): the result could not be returned or parsed, so no (paid) call is made for it. A
    /// reply refused by either budget uses it up, so the next call is refused here. A call in
    /// flight is not pre-empted. Never retries: an error is returned once, as is (D17, D31).
    fn call_primitive<R>(
        &mut self,
        json_reply: bool,
        call: impl FnOnce(&dyn Primitives) -> Result<R, PrimitiveError>,
    ) -> Result<R, WitError> {
        let max_calls = self.config.max_primitive_calls;
        if self.stats.primitive_calls >= max_calls {
            return Err(WitError::Limit(format!(
                "this invocation made {max_calls} primitive calls, the limit"
            )));
        }
        let max_time = self.config.max_primitive_time;
        if self.stats.primitive_time >= max_time {
            return Err(WitError::Limit(format!(
                "this invocation spent {:?} in primitive calls, limit is {max_time:?}",
                self.stats.primitive_time
            )));
        }
        let max_returned = self.config.max_returned_bytes;
        if self.stats.returned_bytes >= max_returned {
            return Err(WitError::Limit(format!(
                "this invocation returned {max_returned} bytes, the limit"
            )));
        }
        let max_parsed = self.config.max_parsed_json_bytes;
        if json_reply && self.stats.parsed_json_bytes >= max_parsed {
            return Err(WitError::Limit(format!(
                "this invocation parsed {max_parsed} JSON bytes, the limit"
            )));
        }
        self.stats.primitive_calls += 1;
        let primitives = Arc::clone(&self.primitives);
        let start = Instant::now();
        let result = call(primitives.as_ref());
        self.stats.primitive_time = self.stats.primitive_time.saturating_add(start.elapsed());
        result.map_err(|e| e.into_wit(self.config.max_text_bytes))
    }

    /// Parses a guest's JSON argument (`store` and the primitives): within the JSON limits, and charged to
    /// `max_parsed_json_bytes` when it reaches the parser (D29).
    fn guest_json(&mut self, text: &str) -> Result<Value, WitError> {
        if text.len() <= self.config.max_json_bytes {
            self.charge_parse(text.len())?;
        }
        parse_json(text, &self.config)
    }

    /// Validates a model's or tool's JSON output, which is untrusted: over `max_json_bytes` or
    /// `max_json_depth`, or not JSON, it is `invalid-json`. Parsing is charged to
    /// `max_parsed_json_bytes` (D29); a reply that budget refuses uses it up (D51). The guest
    /// gets the value re-serialised ([`Self::json_out`]).
    fn model_value(&mut self, text: &str) -> Result<Value, WitError> {
        let max = self.config.max_json_bytes;
        if text.len() > max {
            return Err(WitError::InvalidJson(format!(
                "model output is {} bytes, limit is {max}",
                text.len()
            )));
        }
        self.charge_parse(text.len()).inspect_err(|_| {
            self.stats.parsed_json_bytes = self.config.max_parsed_json_bytes;
        })?;
        parse_json(text, &self.config).map_err(|e| match e {
            WitError::Limit(msg) => WitError::InvalidJson(format!("model output: {msg}")),
            other => other,
        })
    }

    /// `value` as JSON text for the guest (`load` and the primitives), serialised into a writer
    /// bounded by the remaining `max_returned_bytes` and charged to it (D29): a value over the
    /// budget stops serialising at the budget, is `limit` and uses the budget up ([`Self::returned`]).
    fn json_out(&mut self, value: &Value) -> Result<String, WitError> {
        let serialised = json_within(value, self.returned_room());
        self.returned(serialised)
    }

    /// What is left of `max_returned_bytes`.
    fn returned_room(&self) -> usize {
        self.config
            .max_returned_bytes
            .saturating_sub(self.stats.returned_bytes)
    }

    /// Charges text serialised within [`Self::returned_room`] to `max_returned_bytes`, or turns
    /// a serialisation stopped at the budget into `limit`.
    fn returned(&mut self, serialised: Result<String, usize>) -> Result<String, WitError> {
        #[cfg(test)]
        {
            self.serialised_bytes += serialised.as_ref().map_or_else(|n| *n, String::len);
            if let Err(written) = serialised {
                self.returned_stopped_at = Some(written);
            }
        }
        let max = self.config.max_returned_bytes;
        let text = serialised.map_err(|_| {
            // A refusal uses up the budget (the guest asked for more than was left), so the
            // host's serialisation work over the whole invocation stays within
            // `max_returned_bytes`: every later value stops at its first write (D29).
            self.stats.returned_bytes = max;
            WitError::Limit(format!(
                "this invocation would return more than {max} JSON bytes, the limit"
            ))
        })?;
        self.charge_returned(text.len())?;
        Ok(text)
    }

    /// A `load` or `outputs.load` hit from [`hit_within`]: description and value charged
    /// together to `max_returned_bytes` (D51), or refused like a value over the budget, which
    /// uses the budget up ([`Self::returned`]).
    fn returned_hit(
        &mut self,
        hit: Result<(String, String), Stop>,
        score: f32,
    ) -> Result<Loaded, WitError> {
        let (description, serialised) = match hit {
            Ok((description, value)) => (description, Ok(value)),
            Err(stop) => (String::new(), Err(stop)),
        };
        let value = self.returned_value(serialised)?;
        // Fits: `hit_within` serialised the value within the room left by the description.
        self.charge_returned(description.len())?;
        Ok(Loaded {
            description,
            value,
            score,
        })
    }

    /// A borrowed value from [`value_within`] or [`layer_within`], charged like
    /// [`Self::returned`]. Nested past `max_json_depth` it is `limit` without using the budget up
    /// (D51): nothing was serialised.
    fn returned_value(&mut self, serialised: Result<String, Stop>) -> Result<String, WitError> {
        match serialised {
            Ok(text) => self.returned(Ok(text)),
            Err(Stop::Written(n)) => self.returned(Err(n)),
            Err(Stop::Deep(level)) => Err(WitError::Limit(format!(
                "the value is nested at least {level} deep, limit is {}",
                self.config.max_json_depth
            ))),
        }
    }
}

/// The `outputs` resource (§2.1, Figure 2; D27): a `do` callee's written set with its
/// embeddings, usable only by the call scope whose `do` created it.
impl HostOutputs for HostState {
    /// Searches **only** this outputs layer, with the context's `load_min_score` (D12). Embeds
    /// the query (one embedder call, `max_embed_calls`, D29; within `max_embed_text_bytes`
    /// and `max_embed_time`, D60 e) and nothing else: the outputs keep
    /// the callee's embeddings (D27). The hit's value is serialised within the remaining
    /// `max_returned_bytes` and charged to it.
    fn load(
        &mut self,
        self_: Resource<OutputsRep>,
        query: String,
    ) -> wasmtime::Result<Result<Option<Loaded>, WitError>> {
        self.timed(|s| {
            if let Err(e) = s.charge_args(&[&query]) {
                return Ok(Err(e));
            }
            s.outputs_slot(&self_)?;
            if let Err(e) = s
                .embed_text_limit("query", &query)
                .and_then(|()| s.charge_embed(&query))
            {
                return Ok(Err(e));
            }
            let embedder = Arc::clone(s.ctx.embedder());
            let q = s
                .embedding(|_| embedder.embed_one(&query))?
                .map_err(|e| fault("outputs.load", e))?;
            let (min_score, room) = (s.ctx.config().load_min_score, s.returned_room());
            let slot = s.outputs_slot(&self_)?;
            let Some(hit) = slot
                .layer
                .load(&q, min_score)
                .map_err(|e| fault("outputs.load", e))?
            else {
                return Ok(Ok(None));
            };
            let (serialised, score) = (hit_within(&hit, room, s.config.max_json_depth), hit.score);
            Ok(s.returned_hit(serialised, score).map(Some))
        })
    }

    /// The value stored under exactly `description`, as JSON text; no embedding. A description
    /// over `max_text_bytes` is `limit`, as for `load` and `store` (D51). Serialised within the
    /// remaining `max_returned_bytes` and charged to it.
    fn get(
        &mut self,
        self_: Resource<OutputsRep>,
        description: String,
    ) -> wasmtime::Result<Result<Option<String>, WitError>> {
        self.timed(|s| {
            if let Err(e) = s
                .charge_args(&[&description])
                .and_then(|()| s.text_limit("description", &description))
            {
                return Ok(Err(e));
            }
            let (room, depth) = (s.returned_room(), s.config.max_json_depth);
            let Some(serialised) = s
                .outputs_slot(&self_)?
                .layer
                .get_exact(&description)
                .map(|v| value_within(v, room, depth))
            else {
                return Ok(Ok(None));
            };
            Ok(s.returned_value(serialised).map(Some))
        })
    }

    /// The whole written set as one JSON object (the §2.1 output dict), serialised within the
    /// remaining `max_returned_bytes` and charged to it.
    fn to_json(
        &mut self,
        self_: Resource<OutputsRep>,
    ) -> wasmtime::Result<Result<String, WitError>> {
        self.timed(|s| {
            let (room, depth) = (s.returned_room(), s.config.max_json_depth);
            let serialised = layer_within(&s.outputs_slot(&self_)?.layer, room, depth);
            Ok(s.returned_value(serialised))
        })
    }

    /// Frees the handle, which counts against `max_outputs_handles` (D29) until then.
    fn drop(&mut self, rep: Resource<OutputsRep>) -> wasmtime::Result<()> {
        self.outputs_slot(&rep)?;
        self.outputs.remove(&rep.rep());
        Ok(())
    }
}

/// Test helper: a state for a direct `<entry>` invocation in a fresh context (`FakeEmbedder`,
/// empty payload layer on top).
#[cfg(test)]
pub(crate) fn test_state(config: &HostConfig) -> HostState {
    test_state_named(config, ENTRY_FUNCTION)
}

/// Test helper: as [`test_state`], with the function invoked under `function`.
#[cfg(test)]
pub(crate) fn test_state_named(config: &HostConfig, function: &str) -> HostState {
    test_state_with(config, function, Arc::new(crate::NoPrimitives))
}

/// Test helper: as [`test_state_named`], with `primitives`.
#[cfg(test)]
pub(crate) fn test_state_with(
    config: &HostConfig,
    function: &str,
    primitives: Arc<dyn Primitives>,
) -> HostState {
    test_state_embedder(
        config,
        function,
        primitives,
        Arc::new(arc_embed::FakeEmbedder::new(64).unwrap()),
    )
}

/// Test helper: as [`test_state_with`], with `embedder` for the context and the (empty)
/// function registry.
#[cfg(test)]
pub(crate) fn test_state_embedder(
    config: &HostConfig,
    function: &str,
    primitives: Arc<dyn Primitives>,
    embedder: Arc<dyn arc_embed::Embedder>,
) -> HostState {
    let registry = Arc::new(config.function_registry(embedder.clone()).unwrap());
    let mut ctx = Context::new(embedder, arc_core::ContextConfig::default()).unwrap();
    let frame = ctx.enter(arc_core::Outputs::new()).unwrap();
    HostState::new(
        ctx,
        frame,
        registry,
        Arc::new(crate::exec::PreCache::new(config.max_cached_components)),
        primitives,
        function,
        config,
    )
}

/// Test helper: calls every model- or tool-backed primitive on a fresh state with the
/// executor's config and [`crate::NoPrimitives`]; `smart-convert` gets a value `convert` fails on.
#[cfg(test)]
pub(crate) fn unsupported_results(exec: &crate::Executor) -> Vec<(&'static str, WitError)> {
    let mut s = test_state(exec.config());
    let e = |r: wasmtime::Result<Result<String, WitError>>| r.unwrap().unwrap_err();
    vec![
        ("lm", e(s.lm(String::new()))),
        ("extract", e(s.extract(String::new(), String::new()))),
        (
            "smart-convert",
            e(s.smart_convert("\"x\"".into(), "integer".into())),
        ),
        ("invoke-tool", e(s.invoke_tool(String::new(), "{}".into()))),
    ]
}

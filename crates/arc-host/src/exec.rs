//! Running one cache function against a `Context` (§2.1; D25, D27, D29, D31).
//!
//! [`Executor::invoke`] does what §2.1's `do` does for a callee: it pushes a layer
//! "pre-populated with the given payloads", runs the function, which "accesses its inputs via
//! `load()`" and "stores its outputs into the same layer", and pops the layer "upon completion".
//! The outputs are the function's written set (D27). The run is bounded by fuel, a guest-time
//! budget, store limits and size limits (D29), and every failure aborts the invocation with the
//! caller's `Context` back as it was (D31).

use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::Weak;
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use arc_core::{Context, ContextError, Layer, Outputs};
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{HasSelf, Linker, ResourceType};
use wasmtime::{Engine, Store, Trap, UpdateDeadline};

use crate::bindings::SemanticFunctionPre;
use crate::bindings::arc::cache::host::add_to_linker;
use crate::error::cap_name;
#[cfg(test)]
use crate::imports::TestHooks;
use crate::imports::{
    Abort, EMBED_TIME_SPENT, ENTRY_FUNCTION, GuestTimeout, HostFault, HostState, LimitExceeded,
    NarrationEntry, TooBig, WasiStubCalled, enter_metered, entries_min_len, payload_json_len,
    truncate_text,
};
use crate::module::{HOST_INTERFACE, import_allowed};
use crate::{
    CacheModule, ComponentDigest, ExecError, FunctionRegistry, HostConfig, HostEngine, HostError,
    NoPrimitives, Primitives,
};

/// The result of a successful [`Executor::invoke`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Invocation {
    /// The function's written set (D27): every description it `store`d into its layer (last
    /// write wins), including overwritten payload entries (D11). Payload entries it did not
    /// write are inputs, not outputs.
    pub outputs: Outputs,
    /// What the function narrated, in order, bounded by `HostConfig::max_narration_entries`
    /// and `max_narration_bytes` (D29).
    pub narration: Vec<NarrationEntry>,
    /// What the invocation used of the D29 limits.
    pub stats: InvocationStats,
}

/// What one invocation used of the D29 limits, summed (or, for peaks, maximised) over its whole
/// `do` tree, like the limits themselves. Each field names the `HostConfig` limit it is
/// measured against; the D29 calibration (M3/05b) is based on these numbers.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct InvocationStats {
    /// Fuel consumed (`fuel_per_invocation`).
    pub fuel_used: u64,
    /// Wall time spent running guest code, host imports excluded (`guest_time_budget`).
    pub guest_time: Duration,
    /// Wall time spent inside host imports (not capped as such; see D29).
    pub host_time: Duration,
    /// Core instances created (`max_instances`), counted by the host from each component's
    /// static footprint, which `wasmtime` counts the same way.
    pub instances: u32,
    /// Linear memories created (`max_memories`), counted likewise.
    pub memories: u32,
    /// Tables created (`max_tables`), counted likewise.
    pub tables: u32,
    /// Largest single linear memory, in bytes (`max_memory_bytes`).
    pub peak_memory_bytes: usize,
    /// All linear memories together, in bytes (`max_total_memory_bytes`).
    pub total_memory_bytes: usize,
    /// Largest single table, in elements (`max_table_elements`).
    pub peak_table_elements: usize,
    /// Deepest `do` nesting reached; the entry function is 0 (`max_call_depth`).
    pub peak_call_depth: usize,
    /// Most `outputs` handles live at once (`max_outputs_handles`).
    pub peak_outputs_handles: usize,
    /// JSON bytes returned to the guest (`max_returned_bytes`).
    pub returned_bytes: usize,
    /// JSON bytes handed to the parser (`max_parsed_json_bytes`).
    pub parsed_json_bytes: usize,
    /// Embedder calls caused by imports, plus the entry payload's keys (`max_embed_calls`, D51).
    pub embed_calls: usize,
    /// Bytes of text handed to the embedder by imports, plus the entry payload's keys
    /// (`max_embed_bytes`, D51).
    pub embed_bytes: usize,
    /// Bytes of import arguments (`max_import_arg_bytes`).
    pub import_arg_bytes: usize,
    /// Distinct descriptions stored (`max_stored_entries`).
    pub stored_entries: usize,
    /// Most stored bytes plus live `do` payload bytes at once (`max_stored_bytes`).
    pub peak_stored_bytes: usize,
    /// Narration entries (`max_narration_entries`).
    pub narration_entries: usize,
    /// Narration bytes (`max_narration_bytes`).
    pub narration_bytes: usize,
    /// Calls into `Primitives` (`max_primitive_calls`).
    pub primitive_calls: usize,
    /// Wall time inside `Primitives` (`max_primitive_time`).
    pub primitive_time: Duration,
    /// Wall time of embedder calls caused by imports, plus the entry payload's keys
    /// (`max_embed_time`, D60 e): measured around each call, so a `load`'s span includes its
    /// vector search.
    pub embed_time: Duration,
}

/// Runs cache functions (D25): owns the [`HostEngine`], its epoch ticker and the limits.
///
/// Synchronous (D25): [`Executor::invoke`] blocks the calling thread; async callers use
/// `spawn_blocking`. Each top-level invocation gets a fresh `Store`.
///
/// The ticker is one background thread that advances the engine's epoch every
/// `HostConfig::epoch_tick`, so a running guest checks its guest-time budget (D29). Dropping
/// the executor stops and joins it.
#[derive(Debug)]
pub struct Executor {
    engine: HostEngine,
    stop: Option<mpsc::Sender<()>>,
    ticker: Option<JoinHandle<()>>,
    /// Linked, type-checked components by digest, shared with every invocation and nested `do`.
    pres: Arc<PreCache>,
    /// The model- and tool-backed primitives (§2.1; D26), shared with every invocation.
    primitives: Arc<dyn Primitives>,
    /// Released by the ticker thread when it exits.
    #[cfg(test)]
    ticker_alive: Weak<()>,
    /// Test hooks copied into each invocation's state.
    #[cfg(test)]
    pub(crate) hooks: TestHooks,
}

impl Executor {
    /// Creates the engine and starts the epoch ticker, with [`NoPrimitives`]: `lm`, `extract`,
    /// `smart-convert` (when `convert` fails) and `invoke-tool` are `unsupported`.
    ///
    /// # Errors
    /// [`HostError::InvalidConfig`] if `config` fails [`HostConfig::validate`];
    /// [`HostError::Engine`] if `wasmtime` rejects the engine; [`HostError::Ticker`] if the
    /// ticker thread cannot be spawned.
    pub fn new(config: &HostConfig) -> Result<Self, HostError> {
        Self::with_primitives(config, Arc::new(NoPrimitives))
    }

    /// As [`Executor::new`], with `primitives` behind the model- and tool-backed §2.1
    /// primitives (D26), shared by every invocation and nested `do`.
    ///
    /// # Errors
    /// As [`Executor::new`].
    pub fn with_primitives(
        config: &HostConfig,
        primitives: Arc<dyn Primitives>,
    ) -> Result<Self, HostError> {
        let engine = HostEngine::new(config)?;
        let (stop, stopped) = mpsc::channel::<()>();
        #[expect(
            clippy::disallowed_methods,
            reason = "the epoch ticker only increments the epoch; it compiles nothing"
        )]
        let ticking = engine.engine().clone();
        let tick = config.epoch_tick;
        let alive = Arc::new(());
        #[cfg(test)]
        let ticker_alive = Arc::downgrade(&alive);
        let ticker = std::thread::Builder::new()
            .name("arc-epoch-ticker".into())
            .spawn(move || {
                // Wakes every tick; a message or a dropped sender stops it.
                while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(tick) {
                    ticking.increment_epoch();
                }
                drop(alive);
            })
            .map_err(HostError::Ticker)?;
        Ok(Self {
            engine,
            stop: Some(stop),
            ticker: Some(ticker),
            pres: Arc::new(PreCache::new(config.max_cached_components)),
            primitives,
            #[cfg(test)]
            ticker_alive,
            #[cfg(test)]
            hooks: TestHooks::default(),
        })
    }

    /// The engine to compile modules with ([`CacheModule::compile`]).
    pub fn engine(&self) -> &HostEngine {
        &self.engine
    }

    /// The limits this executor runs with (D29).
    pub fn config(&self) -> &HostConfig {
        self.engine.config()
    }

    /// The component cache.
    #[cfg(test)]
    pub(crate) fn pres(&self) -> &Arc<PreCache> {
        &self.pres
    }

    /// A handle that dies when the ticker thread exits.
    #[cfg(test)]
    pub(crate) fn ticker_alive(&self) -> Weak<()> {
        self.ticker_alive.clone()
    }

    /// Runs `module` as the entry function: [`Executor::invoke_named`] with the description
    /// [`ENTRY_FUNCTION`].
    ///
    /// # Errors
    /// As [`Executor::invoke_named`].
    pub fn invoke(
        &self,
        ctx: &mut Context,
        registry: &Arc<FunctionRegistry>,
        module: &CacheModule,
        payload: &Outputs,
    ) -> Result<Invocation, ExecError> {
        self.invoke_named(ctx, registry, module, payload, ENTRY_FUNCTION)
    }

    /// Resolves `description` in `registry` the way `do` does (§2, §2.1; D13) and runs the
    /// function it finds with [`Executor::invoke_named`], under the registered description.
    ///
    /// # Blocking
    /// Embeds `description` (not counted against `HostConfig::max_embed_calls`: the caller,
    /// not a guest, asked for it), then as [`Executor::invoke_named`].
    ///
    /// # Errors
    /// [`ExecError::DescriptionTooLong`], [`ExecError::RegistryThreshold`],
    /// [`ExecError::EmbeddingMemory`] and [`ExecError::EntryPayload`] are caller errors found
    /// before anything is embedded or run;
    /// [`ExecError::NotFound`] if nothing scores at least `HostConfig::do_min_score` (within
    /// `arc_core::SCORE_TOLERANCE`, D49);
    /// [`ExecError::Host`] if embedding the description fails; then
    /// [`ExecError::WrongEngine`] and [`ExecError::DescriptionTooLong`] for the resolved
    /// function and its registered description; otherwise as [`Executor::invoke_named`]. The
    /// payload is admitted once, before resolving.
    pub fn call(
        &self,
        ctx: &mut Context,
        registry: &Arc<FunctionRegistry>,
        description: &str,
        payload: &Outputs,
    ) -> Result<Invocation, ExecError> {
        self.check_description(description)?;
        self.check_registry(registry)?;
        // Before resolving, so a refused payload costs no embedder call (D51).
        let admitted = self.admit(ctx, payload)?;
        let resolved = registry
            .resolve(description)
            .map_err(|e| ExecError::Host(e.to_string()))?
            .map(|hit| (hit.description.to_owned(), Arc::clone(hit.item)));
        let Some((function, module)) = resolved else {
            return Err(ExecError::NotFound(cap_name(description)));
        };
        self.check_engine(&module)?;
        self.check_description(&function)?;
        self.run_admitted(ctx, registry, &module, payload, &function, admitted)
    }

    /// Runs `module` in a new layer of `ctx` pre-populated with `payload` (§2.1 `do`; D11)
    /// and returns its written set plus its narration (D27). `description` is what the
    /// narration names the function by.
    ///
    /// The guest's `load` searches `ctx` top-down from its payload layer (§2.1; D12), so it
    /// also sees the caller's layers; its `store`s go to its own layer, which is popped on
    /// every path, so nothing it wrote stays in `ctx`. On success and on failure `ctx` has the
    /// same depth and the same entries in every layer as before.
    ///
    /// The guest runs in a fresh `Store` with `HostConfig::fuel_per_invocation` fuel, the
    /// guest-time budget, and the memory, instance and table limits (D29). It can reach only
    /// `arc:cache/host`; the std-baseline WASI interfaces it imports are bound to traps (D28).
    ///
    /// Its `do` resolves callees in `registry` (§2.1; D13) and runs each in a new layer of
    /// `ctx` in the same `Store` (D25, D27): fuel, guest time, store limits and every
    /// per-invocation cap (D29) are shared by the whole `do` tree, and a trap anywhere in it
    /// aborts this call (D31).
    ///
    /// # Blocking
    /// Runs the guest on the calling thread; `load` and `store` embed on the CPU (D10).
    ///
    /// # Errors
    /// Every error aborts the invocation (D31): [`ExecError::Guest`] if `run` returned `Err`;
    /// [`ExecError::OutOfFuel`], [`ExecError::Timeout`], [`ExecError::ResourceLimit`] or
    /// [`ExecError::Trap`] if the guest trapped; [`ExecError::Instantiate`] if the component
    /// does not link against this host; [`ExecError::Host`] for a host-side fault.
    /// [`ExecError::WrongEngine`], [`ExecError::DescriptionTooLong`] (over
    /// `HostConfig::max_text_bytes`, since every narration entry carries it),
    /// [`ExecError::RegistryThreshold`], [`ExecError::EmbeddingMemory`] and then [`ExecError::EntryPayload`] (a `payload` a
    /// guest's `do` could not carry, D51) are caller errors found before anything runs: the
    /// embedder is not called and `ctx` is untouched. An admitted payload's keys count against
    /// `HostConfig::max_embed_calls` and `max_embed_bytes`, as a `do` payload's do.
    ///
    /// If restoring `ctx` fails (a broken invariant), that is [`ExecError::Host`] even when the
    /// guest also failed: the message then carries both errors, and `ctx` may still hold the
    /// payload layer.
    pub fn invoke_named(
        &self,
        ctx: &mut Context,
        registry: &Arc<FunctionRegistry>,
        module: &CacheModule,
        payload: &Outputs,
        description: &str,
    ) -> Result<Invocation, ExecError> {
        self.check_engine(module)?;
        self.check_description(description)?;
        self.check_registry(registry)?;
        let admitted = self.admit(ctx, payload)?;
        self.run_admitted(ctx, registry, module, payload, description, admitted)
    }
}

impl Executor {
    /// [`Executor::invoke_named`] after its caller checks, with `payload` admitted once.
    fn run_admitted(
        &self,
        ctx: &mut Context,
        registry: &Arc<FunctionRegistry>,
        module: &CacheModule,
        payload: &Outputs,
        description: &str,
        Admitted { keys, key_bytes }: Admitted,
    ) -> Result<Invocation, ExecError> {
        #[expect(
            clippy::disallowed_methods,
            reason = "instantiates an already compiled CacheModule; compiles nothing"
        )]
        let engine = self.engine.engine();
        let pre = self.pres.get(engine, module)?;
        // A placeholder that stands in the caller's slot while its `Context` is inside the
        // store (`Store<T>` needs `T: 'static`). It has an empty root layer and is never used.
        let placeholder =
            Context::new(Arc::clone(ctx.embedder()), ctx.config()).map_err(|e| host_fault(&e))?;
        // The entry payload's keys count against the invocation's `max_embed_time` too (D60 e):
        // in arc-build they are model-written test inputs.
        let max_embed_time = self.config().max_embed_time;
        let entered = enter_metered(ctx, payload.clone(), Duration::ZERO, max_embed_time);
        if entered.budget_hit {
            return Err(ExecError::ResourceLimit(EMBED_TIME_SPENT));
        }
        let entry_embed_time = entered.spent;
        let frame = entered.result.map_err(|e| host_fault(&e))?;
        let original = std::mem::replace(ctx, placeholder);
        let mut state = HostState::new(
            original,
            frame,
            Arc::clone(registry),
            Arc::clone(&self.pres),
            Arc::clone(&self.primitives),
            description,
            self.config(),
        );
        state.count_entry_keys(keys, key_bytes);
        state.count_entry_embed_time(entry_embed_time);
        #[cfg(test)]
        {
            state.hooks = self.hooks.clone();
        }
        let mut guard = Restore {
            slot: ctx,
            store: Store::new(engine, state),
            restored: false,
        };

        let run = run(&mut guard.store, &pre, module, self.config());
        let layer = guard.restore();
        // Fuel metering is always on (`engine_config`), so `get_fuel` cannot fail.
        let fuel_left = guard.store.get_fuel().unwrap_or(0);
        let state = guard.store.data_mut();
        let mut used = state.stats();
        used.fuel_used = self.config().fuel_per_invocation.saturating_sub(fuel_left);
        let written = state.take_entry_written();
        let narration = std::mem::take(&mut state.narration);

        // A failed restore wins over the guest's outcome: the caller must learn that `ctx`
        // may not be as it was (D31).
        let mut layer = match (run, layer) {
            (Ok(()), Ok(layer)) => layer,
            (Err(run), Ok(_)) => return Err(run),
            (Ok(()), Err(restore)) => return Err(host_fault(&restore)),
            (Err(run), Err(restore)) => {
                return Err(ExecError::Host(format!(
                    "{restore} (restoring the context after: {run})"
                )));
            }
        };
        layer.retain(|d| written.contains_key(d));
        Ok(Invocation {
            outputs: layer.into_outputs(),
            narration,
            stats: used,
        })
    }

    /// `module` must have been compiled by this executor's engine.
    fn check_engine(&self, module: &CacheModule) -> Result<(), ExecError> {
        #[expect(
            clippy::disallowed_methods,
            reason = "compares engines (Engine::same); compiles nothing"
        )]
        let raw = self.engine.engine();
        if Engine::same(raw, module.component().engine()) {
            Ok(())
        } else {
            Err(ExecError::WrongEngine)
        }
    }

    /// A description must fit `HostConfig::max_text_bytes`: every narration entry carries it,
    /// and [`Executor::call`] would embed it.
    fn check_description(&self, description: &str) -> Result<(), ExecError> {
        let max = self.config().max_text_bytes;
        if description.len() > max {
            return Err(ExecError::DescriptionTooLong {
                len: description.len(),
                max,
            });
        }
        Ok(())
    }

    /// The checks on the caller's context and entry payload before anything runs (D51): the
    /// embedding memory cap first, then the `do` payload rules of D29 (nesting, JSON size, key
    /// length against `max_text_bytes` and `max_embed_text_bytes` (D60 e), key count and key
    /// bytes against the embed budgets).
    fn admit(&self, ctx: &Context, payload: &Outputs) -> Result<Admitted, ExecError> {
        #[cfg(test)]
        self.hooks.admissions.fetch_add(1, Ordering::SeqCst);
        let c = self.config();
        let (dim, max_embed_calls) = (ctx.embedder().dim(), c.max_embed_calls);
        // An overflow is over any cap.
        let product = dim
            .checked_mul(max_embed_calls)
            .and_then(|n| n.checked_mul(4));
        let max = c.max_embedding_memory_bytes;
        if product.is_none_or(|bytes| bytes > max) {
            let bytes = product.unwrap_or(usize::MAX);
            return Err(ExecError::EmbeddingMemory {
                dim,
                max_embed_calls,
                bytes,
                max,
            });
        }
        let refuse = |limit, size, max| Err(ExecError::EntryPayload { limit, size, max });
        // Iterative pre-pass first (depth, and a lower bound on the JSON length), so neither a
        // deeply nested nor a huge payload reaches the recursive serialiser.
        let entries = payload.iter().map(|(k, v)| (k.as_str(), v));
        match entries_min_len(entries, c.max_json_bytes, c.max_json_depth) {
            Err(TooBig::Deep(level)) => return refuse("max_json_depth", level, c.max_json_depth),
            Err(TooBig::Long(n)) => return refuse("max_json_bytes", n, c.max_json_bytes),
            Ok(_) => {}
        }
        if let Err(n) = payload_json_len(payload, c.max_json_bytes) {
            return refuse("max_json_bytes", n, c.max_json_bytes);
        }
        if let Some(len) = payload
            .keys()
            .map(String::len)
            .find(|&n| n > c.max_text_bytes)
        {
            return refuse("max_text_bytes", len, c.max_text_bytes);
        }
        if let Some(len) = payload
            .keys()
            .map(String::len)
            .find(|&n| n > c.max_embed_text_bytes)
        {
            return refuse("max_embed_text_bytes", len, c.max_embed_text_bytes);
        }
        if payload.len() > max_embed_calls {
            return refuse("max_embed_calls", payload.len(), max_embed_calls);
        }
        let key_bytes = payload
            .keys()
            .fold(0usize, |n, k| n.saturating_add(k.len()));
        if key_bytes > c.max_embed_bytes {
            return refuse("max_embed_bytes", key_bytes, c.max_embed_bytes);
        }
        Ok(Admitted {
            keys: payload.len(),
            key_bytes,
        })
    }

    /// `HostConfig::do_min_score` is the single source of truth for the `do` threshold (D13,
    /// D29): [`HostConfig::function_registry`] takes it from the config, and the executor
    /// refuses a registry built with another value.
    fn check_registry(&self, registry: &FunctionRegistry) -> Result<(), ExecError> {
        // Plain `==`: `-0.0` and `0.0` are one threshold; NaN is refused by `validate`.
        #[expect(
            clippy::float_cmp,
            reason = "an exact configured value, not a computed one"
        )]
        let same = registry.min_score() == self.config().do_min_score;
        if same {
            Ok(())
        } else {
            Err(ExecError::RegistryThreshold)
        }
    }
}

/// An entry payload [`Executor::admit`] accepted (D51), built only there: its key count and key
/// bytes, charged once to the invocation's embed budgets.
#[derive(Debug)]
struct Admitted {
    keys: usize,
    key_bytes: usize,
}

impl Drop for Executor {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(ticker) = self.ticker.take() {
            // The thread only loops on `recv_timeout`; a panic there would already be gone.
            let _ = ticker.join();
        }
    }
}

/// Puts the caller's `Context` back and pops the payload layer. [`Restore::restore`] does it
/// on the normal path; `Drop` does it if the executor unwinds first.
struct Restore<'a> {
    slot: &'a mut Context,
    store: Store<HostState>,
    restored: bool,
}

impl Restore<'_> {
    /// Swaps the caller's `Context` back into its slot and exits the payload frame, returning
    /// the popped layer (D23).
    fn restore(&mut self) -> Result<Layer, ContextError> {
        self.restored = true;
        let state = self.store.data_mut();
        std::mem::swap(self.slot, &mut state.ctx);
        #[cfg(test)]
        if let Ok(mut depth) = state.hooks.restore_depth.lock() {
            *depth = Some(self.slot.depth());
        }
        #[cfg(test)]
        if let Ok(mut bytes) = state.hooks.restore_payload_bytes.lock() {
            *bytes = Some(state.live_payload_bytes());
        }
        #[cfg(test)]
        if state.hooks.lose_frame {
            state.frame = None;
        }
        let frame = state
            .frame
            .take()
            .ok_or(ContextError::Internal("payload frame already exited"))?;
        self.slot.exit(frame)
    }
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        if !self.restored {
            let _ = self.restore();
        }
    }
}

/// Linked, import-type-checked components ([`SemanticFunctionPre`]) by digest, one cache per
/// [`Executor`]: an invocation and every nested `do` reuse them instead of building a `Linker`
/// per call. A digest identifies the bytes, and every module the executor runs was compiled by
/// its engine (checked before lookup), so an entry is valid for any module with that digest.
///
/// Bounded by `HostConfig::max_cached_components` (D29): inserting past it evicts the least
/// recently used entry. Linking runs **without** the lock (look up, release, link, re-lock,
/// insert), so a slow link never blocks other invocations; two concurrent first uses of a
/// module may therefore both link it, and the cache keeps one result. Every update is a single map
/// operation, so the map is never left half-updated and a poisoned lock is recovered rather
/// than reported.
pub(crate) struct PreCache {
    max: usize,
    lru: Mutex<Lru>,
    #[cfg(test)]
    links: std::sync::atomic::AtomicUsize,
    /// Runs right before linking and right after it, before re-locking (concurrency tests).
    #[cfg(test)]
    link_hook: Mutex<Option<LinkHook>>,
}

#[cfg(test)]
pub(crate) type LinkHook = Arc<dyn Fn(LinkStage) + Send + Sync>;

/// Where [`PreCache::get`] runs its test hook: in the middle of linking (the `Linker` built,
/// `instantiate_pre` not run yet), or after linking, before re-locking. The lock is held at
/// neither.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkStage {
    Linking,
    Linked,
}

type Pre = SemanticFunctionPre<HostState>;

/// Entries with the use-counter value of their last use.
#[derive(Default)]
struct Lru {
    entries: BTreeMap<ComponentDigest, (u64, Pre)>,
    clock: u64,
    /// Inserts that kept an entry another thread linked meanwhile.
    #[cfg(test)]
    kept_existing: usize,
}

impl Lru {
    fn get(&mut self, digest: &ComponentDigest) -> Option<Pre> {
        self.clock = self.clock.wrapping_add(1);
        let (used, pre) = self.entries.get_mut(digest)?;
        *used = self.clock;
        Some(pre.clone())
    }

    /// Inserts `pre` unless another thread linked the same digest meanwhile (that entry is then
    /// kept), evicting the least recently used entry when full.
    fn insert(&mut self, digest: ComponentDigest, pre: Pre, max: usize) -> Pre {
        if let Some(existing) = self.get(&digest) {
            #[cfg(test)]
            {
                self.kept_existing += 1;
            }
            return existing;
        }
        if self.entries.len() >= max
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(digest, _)| *digest)
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(digest, (self.clock, pre.clone()));
        pre
    }
}

impl std::fmt::Debug for PreCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreCache")
            .field("max", &self.max)
            .finish_non_exhaustive()
    }
}

impl PreCache {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            max,
            lru: Mutex::new(Lru::default()),
            #[cfg(test)]
            links: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            link_hook: Mutex::new(None),
        }
    }

    /// The map, recovered if a thread panicked while holding the lock.
    fn lock(&self) -> MutexGuard<'_, Lru> {
        self.lru.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The cached entry for `module`, linked and type-checked on first use, without holding
    /// the lock while linking.
    ///
    /// # Errors
    /// [`ExecError::Instantiate`] if the component does not link against this host.
    pub(crate) fn get(&self, engine: &Engine, module: &CacheModule) -> Result<Pre, ExecError> {
        let digest = module.digest();
        if let Some(pre) = self.lock().get(&digest) {
            return Ok(pre);
        }
        let pre = linker(engine, module).and_then(|linker| {
            #[cfg(test)]
            self.at_link(LinkStage::Linking);
            linker
                .instantiate_pre(module.component())
                .and_then(SemanticFunctionPre::new)
                .map_err(|e| ExecError::Instantiate(cap_name(&e.to_string())))
        })?;
        #[cfg(test)]
        self.at_link(LinkStage::Linked);
        Ok(self.lock().insert(digest, pre, self.max))
    }
}

#[cfg(test)]
impl PreCache {
    /// Counts a link (at [`LinkStage::Linking`]) and runs the link hook, if any.
    fn at_link(&self, stage: LinkStage) {
        if stage == LinkStage::Linking {
            self.links.fetch_add(1, Ordering::SeqCst);
        }
        let hook = self
            .link_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook(stage);
        }
    }

    pub(crate) fn links(&self) -> usize {
        self.links.load(Ordering::SeqCst)
    }

    pub(crate) fn kept_existing(&self) -> usize {
        self.lock().kept_existing
    }

    /// Sets the hook that runs at each [`LinkStage`].
    pub(crate) fn set_link_hook(&self, hook: LinkHook) {
        *self
            .link_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    pub(crate) fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub(crate) fn contains(&self, digest: &ComponentDigest) -> bool {
        self.lock().entries.contains_key(digest)
    }

    /// Poisons the lock: a thread panics while holding it.
    pub(crate) fn poison(&self) {
        std::thread::scope(|scope| {
            let _ = scope
                .spawn(|| {
                    let _guard = self.lru.lock();
                    panic!("poisoning the component cache on purpose");
                })
                .join();
        });
        assert!(self.lru.is_poisoned());
    }
}

/// Configures the store's limits, instantiates the component and calls `run`.
fn run(
    store: &mut Store<HostState>,
    pre: &SemanticFunctionPre<HostState>,
    module: &CacheModule,
    config: &HostConfig,
) -> Result<(), ExecError> {
    store.limiter(|s| &mut s.limiter);
    store
        .set_fuel(config.fuel_per_invocation)
        .map_err(|e| ExecError::Host(cap_name(&e.to_string())))?;
    // Guest-time budget (D29): every epoch tick, compare the time spent outside host imports
    // with the budget. A slow host import alone never trips it.
    let budget = config.guest_time_budget;
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(move |ctx| {
        if ctx.data().guest_time() >= budget {
            Err(wasmtime::Error::new(GuestTimeout))
        } else {
            Ok(UpdateDeadline::Continue(1))
        }
    });

    let instance = pre.instantiate(&mut *store).map_err(|e| {
        classify(&e).unwrap_or_else(|| ExecError::Instantiate(cap_name(&e.to_string())))
    })?;
    store.data_mut().count_instantiation(module.footprint());
    match instance.call_run(&mut *store) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(msg)) => Err(ExecError::Guest(truncate_text(msg, config.max_text_bytes))),
        Err(e) => Err(classify(&e).unwrap_or_else(|| ExecError::Trap(cap_name(&e.to_string())))),
    }
}

/// Maps the typed errors a run can end with to [`ExecError`] by downcasting, never by message
/// text (D31). `None` for anything else.
pub(crate) fn classify(e: &wasmtime::Error) -> Option<ExecError> {
    if let Some(Abort(exec)) = e.downcast_ref::<Abort>() {
        return Some(exec.clone());
    }
    if let Some(trap) = e.downcast_ref::<Trap>() {
        return Some(match trap {
            Trap::OutOfFuel => ExecError::OutOfFuel,
            Trap::Interrupt => ExecError::Timeout,
            other => ExecError::Trap(other.to_string()),
        });
    }
    if e.is::<GuestTimeout>() {
        return Some(ExecError::Timeout);
    }
    if let Some(LimitExceeded(what)) = e.downcast_ref::<LimitExceeded>() {
        return Some(ExecError::ResourceLimit(what));
    }
    if let Some(stub) = e.downcast_ref::<WasiStubCalled>() {
        return Some(ExecError::Trap(cap_name(&stub.to_string())));
    }
    if let Some(HostFault(msg)) = e.downcast_ref::<HostFault>() {
        return Some(ExecError::Host(msg.clone()));
    }
    None
}

fn host_fault(e: &ContextError) -> ExecError {
    ExecError::Host(e.to_string())
}

/// A linker with `arc:cache/host` and, for each std-baseline WASI interface the component
/// imports, a stub instance whose functions trap with [`WasiStubCalled`] (D28).
///
/// The stubs are bound only under allow-listed names, never a real implementation:
/// [`CacheModule::compile`] checks import names, not instance contents, so an allowed WASI
/// name is safe only because everything under it traps. Stub resources use
/// `ResourceType::host::<()>`, a type no real resource uses. Anything else under an allowed
/// WASI name (a core module, a component, a nested instance) is [`ExecError::Instantiate`].
pub(crate) fn linker(
    engine: &Engine,
    module: &CacheModule,
) -> Result<Linker<HostState>, ExecError> {
    let instantiate = |e: wasmtime::Error| ExecError::Instantiate(cap_name(&e.to_string()));
    let mut linker = Linker::<HostState>::new(engine);
    add_to_linker::<HostState, HasSelf<HostState>>(&mut linker, |s| s).map_err(instantiate)?;
    crate::dispatch::add_to_linker(&mut linker).map_err(instantiate)?;
    for (name, import) in module.component().component_type().imports(engine) {
        if name == HOST_INTERFACE {
            continue;
        }
        // `compile` admitted only allow-listed instances; re-checked so this function never
        // binds anything under another name.
        let ComponentItem::ComponentInstance(instance) = import.ty else {
            return Err(ExecError::Host(cap_name(&format!(
                "unexpected import {name}"
            ))));
        };
        if !import_allowed(name) {
            return Err(ExecError::Host(cap_name(&format!(
                "unexpected import {name}"
            ))));
        }
        let mut stubs = linker.instance(name).map_err(instantiate)?;
        for (export, item) in instance.exports(engine) {
            match item.ty {
                ComponentItem::ComponentFunc(_) => {
                    let called = format!("{name}#{export}");
                    stubs
                        .func_new(export, move |_, _, _, _| {
                            Err(wasmtime::Error::new(WasiStubCalled(called.clone())))
                        })
                        .map_err(instantiate)?;
                }
                ComponentItem::Resource(_) => {
                    stubs
                        .resource(export, ResourceType::host::<()>(), |_, _| Ok(()))
                        .map_err(instantiate)?;
                }
                ComponentItem::Type(_) => {}
                _ => {
                    return Err(ExecError::Instantiate(cap_name(&format!(
                        "{name} declares {export}, which is not a function, resource or type"
                    ))));
                }
            }
        }
    }
    Ok(linker)
}

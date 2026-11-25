//! The shared `wasmtime` engine (D25, D28).

use std::time::Duration;

use wasmtime::{Config, Engine, WasmFeatures};

use crate::HostError;

/// Host limits (D29). Every field is public and its [`Default`] is the D29 value.
///
/// The defaults are calibrated on the GSM8K-style e2e workload (M3/05b; table, rule and machine
/// in D29): each is at least 10x what that workload uses (a test enforces it) and stays within
/// the bound that motivated its cap. Those marked **uncalibrated** depend on something not
/// measurable offline (a real model's latency, the real embedder's cost). [`HostConfig::validate`]
/// rejects zeros; [`HostEngine::new`] calls it.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct HostConfig {
    /// Largest component accepted by [`crate::CacheModule::compile`], checked before parsing
    /// (D29 addition, default 16 MiB; a guest built from `guests/` is ~60–130 KiB).
    pub max_component_bytes: usize,
    /// Largest core function body accepted by [`crate::CacheModule::compile`], checked on the
    /// validated binary before native compilation (D29 addition, D55 e, default 1 MiB; the
    /// GSM8K guests' largest is 6.1 KiB): one huge function is Cranelift's worst case in time
    /// and memory (two of ~7.4 MB took 122 s and +17 GiB).
    pub max_function_body_bytes: usize,
    /// Fuel for one top-level invocation, shared by everything it runs (D29, default 100 M).
    /// Running out is [`crate::ExecError::OutOfFuel`].
    pub fuel_per_invocation: u64,
    /// Period of the [`crate::Executor`]'s epoch ticker (D29, default 10 ms): how often the
    /// guest-time budget is checked.
    pub epoch_tick: Duration,
    /// Wall time a guest may spend running its own code, excluding time spent inside host
    /// imports (D29, default 5 s), so a slow host call (an LLM, later) does not by itself time
    /// the guest out. Exceeding it is [`crate::ExecError::Timeout`]; it is checked once per
    /// [`HostConfig::epoch_tick`].
    pub guest_time_budget: Duration,
    /// Largest size of each linear memory, enforced only by the store's limiter (D29, default
    /// 64 MiB): a module may declare a larger maximum and still compile. Growing past it is
    /// [`crate::ExecError::ResourceLimit`].
    pub max_memory_bytes: usize,
    /// Most core instances per store (D29, default 384).
    ///
    /// A per-invocation budget for the **total** number of instantiations: a `do` tree shares
    /// one store, and `wasmtime` counts a store's instances for its whole lifetime, so a callee
    /// that has returned still counts. A guest takes [`GUEST_INSTANCES`] (3 on the pinned
    /// toolchain), so the default allows the entry function plus 127 sequential callees.
    /// [`HostConfig::validate`] requires at least `GUEST_INSTANCES * (max_call_depth + 1)`, so
    /// a full-depth `do` chain always fits. Exceeding it while instantiating is
    /// [`crate::ExecError::Instantiate`] for the entry function; a `do` callee that would
    /// exceed it by the host's own count is refused with `host-error::limit` before it is
    /// instantiated.
    pub max_instances: u32,
    /// Most tables per store (D29 addition, default 256: two per guest for as many guests as
    /// [`HostConfig::max_memories`] allows), counted like [`HostConfig::max_instances`].
    pub max_tables: u32,
    /// Most elements per table (D29 addition, default 10 000).
    pub max_table_elements: usize,
    /// Largest JSON text a guest may pass to `store` (D26, D29, default 1 MiB), checked before
    /// parsing. Over it, the guest gets `host-error::limit`.
    pub max_json_bytes: usize,
    /// Deepest nesting of arrays and objects in such JSON (D26, D29, default 64; at most
    /// [`MAX_JSON_DEPTH_LIMIT`]), checked before parsing. Over it, the guest gets
    /// `host-error::limit`.
    pub max_json_depth: usize,
    /// Largest guest text: a description, a query, a narration line (D29, default 64 KiB).
    /// A guest's `Err` message is cut to this length.
    pub max_text_bytes: usize,
    /// Most narration entries per invocation (D29, default 4096).
    pub max_narration_entries: usize,
    /// Most narration bytes per invocation, summed over entries: each entry's text plus the
    /// description of the function that narrated it (D29, default 1 MiB).
    pub max_narration_bytes: usize,
    /// Most linear memories per store (D29 addition, default 128; a guest has
    /// [`GUEST_MEMORIES`], i.e. one, of about 1 MiB initially, so 128 guests start with about
    /// half of [`HostConfig::max_total_memory_bytes`] and this recoverable count binds before
    /// that aborting cap). Like [`HostConfig::max_instances`] it counts every instantiation of
    /// the invocation, dead callees included, and must be at least
    /// `GUEST_MEMORIES * (max_call_depth + 1)` ([`HostConfig::validate`]). Exceeding it while
    /// instantiating is [`crate::ExecError::Instantiate`] for the entry function and
    /// `host-error::limit` for a `do` callee.
    pub max_memories: u32,
    /// Most bytes of all linear memories of one store together, i.e. of a whole `do` tree
    /// (D29 addition, default 256 MiB), on top of the per-memory
    /// [`HostConfig::max_memory_bytes`]. Growing past it is
    /// [`crate::ExecError::ResourceLimit`].
    pub max_total_memory_bytes: usize,
    /// Deepest `do` nesting (§2.1; D29, default 16): the entry function is depth 0, and a `do`
    /// whose callee would run deeper gets `host-error::limit`.
    pub max_call_depth: usize,
    /// Most live `outputs` handles (D27) per invocation, summed over the whole `do` tree (D29,
    /// default 1024). A `do` that would create one more gets `host-error::limit`.
    pub max_outputs_handles: usize,
    /// Inclusive cosine threshold for resolving a `do` description in the function registry
    /// (§2.1; D13, D29, default 0.5, **uncalibrated**: needs the real embedder's scores). Must
    /// lie in `[-1, 1]`.
    pub do_min_score: f32,
    /// Most embedder calls the guest's imports may cause per invocation (D29 addition, default
    /// 4096, **uncalibrated** for the real embedder, whose cost per call is not measured): each
    /// `load` query, each `store` of a new description, each `do` resolve and payload key, and
    /// (D51) each key of the entry payload, charged when the invocation starts. Host time is
    /// excluded from the
    /// guest-time budget, so this bounds the host CPU a guest can make the embedder spend. Over
    /// it, the guest gets `host-error::limit`.
    pub max_embed_calls: usize,
    /// Most JSON bytes handed to the parser per invocation, summed over `store` calls whether
    /// the value is accepted or not (D29 addition, default 32 MiB = half of
    /// [`HostConfig::max_import_arg_bytes`]: every byte a guest hands the parser is also an
    /// argument byte, so the argument cap must be larger for this one to bind). Bounds parse
    /// CPU, e.g. a guest overwriting one description in a loop. Over it, the guest gets
    /// `host-error::limit`.
    pub max_parsed_json_bytes: usize,
    /// Most distinct descriptions a guest may store per invocation (D29 addition, default
    /// 1024). Over it, the guest gets `host-error::limit`.
    pub max_stored_entries: usize,
    /// Most bytes a guest may keep stored per invocation: JSON text plus description of every
    /// entry it wrote, counted once per description, so an overwrite replaces the old size
    /// (D29 addition, default 4 MiB; a parsed `Value` takes roughly 16x its JSON text in host
    /// memory). The JSON text of each live `do` callee's payload counts too, from before the
    /// callee is instantiated until its frame exits. Over it, the guest gets `host-error::limit`.
    pub max_stored_bytes: usize,
    /// Most JSON bytes the host may return to the guest per invocation, summed over the whole
    /// `do` tree: values from `load`, `outputs.load`, `outputs.get` and `outputs.to-json` (D29
    /// addition, default 64 MiB). Copying them out is host time, excluded from
    /// the guest-time budget, so this bounds the host CPU a guest can spend that way. Over it, the
    /// guest gets `host-error::limit`, and the refusal uses up the budget: later values stop at
    /// their first write, so retrying refused reads costs the host no more serialisation.
    pub max_returned_bytes: usize,
    /// Most calls into [`crate::Primitives`] per invocation, summed over the whole `do` tree:
    /// every `lm`, `extract` and `invoke-tool`, and every `smart-convert` that reaches the model
    /// (§2.1; D29 addition, default 64, **uncalibrated**: the e2e workload makes no primitive
    /// call; the binding concern is model spend and latency). The deterministic `convert` does not
    /// count. Checked before each call; once reached, the guest gets `host-error::limit`
    /// without the implementation being called.
    pub max_primitive_calls: usize,
    /// Most wall-clock time spent inside [`crate::Primitives`] methods per invocation, summed
    /// over the whole `do` tree (D29 addition, default 120 s, **uncalibrated**: needs real model
    /// latency). Primitive time
    /// is host time, excluded from [`HostConfig::guest_time_budget`], so it has its own cap.
    /// Checked before each call: a call in flight is not pre-empted, so the worst case is this
    /// plus one call, which the implementation must bound itself.
    pub max_primitive_time: Duration,
    /// Most linked components the [`crate::Executor`] keeps cached, by digest (D29 addition,
    /// default 256). Past it, the least recently used entry is evicted; an
    /// evicted module is linked again on its next use.
    pub max_cached_components: usize,
    /// Most bytes of guest-import arguments per invocation, summed over the whole `do` tree
    /// (D29 addition, default 64 MiB = twice [`HostConfig::max_parsed_json_bytes`]): every
    /// string or JSON argument of every
    /// import, charged before any other host work, so a call that is then refused (a size
    /// check, invalid JSON, `unsupported`) still counts. Only the canonical-ABI copy of the
    /// arguments into the host comes first; it is bounded by the guest-time budget and
    /// `max_total_memory_bytes`. Over it, the guest gets `host-error::limit`. Calls with empty
    /// arguments are bounded by fuel only.
    pub max_import_arg_bytes: usize,
    /// Most bytes of text handed to the embedder per invocation, summed over the whole `do`
    /// tree (D29 addition, default 16 MiB, **uncalibrated** for the real embedder):
    /// `load` and `outputs.load`
    /// queries, newly stored descriptions, `do` descriptions and payload keys, and the entry
    /// payload's keys (D51), charged before
    /// embedding. Over it, the guest gets `host-error::limit`.
    pub max_embed_bytes: usize,
    /// Whether `convert` reads a percentage as a fraction, `"50%"` → 0.5 (default `true`), or
    /// as its number, `"50%"` → 50 (D26; the paper does not say).
    pub convert_percent_as_fraction: bool,
    /// Most bytes of dense embeddings a guest can make the host keep per invocation, as the
    /// context embedder's dimension × [`HostConfig::max_embed_calls`] × 4 (D51, default 64 MiB:
    /// EmbeddingGemma's 768 dimensions at 4096 calls take 12 MiB). Each row a guest adds costs
    /// one charged embed call; the root context and the registry are the trusted caller's. An
    /// invocation over it is refused before anything runs (`ExecError::EmbeddingMemory`).
    pub max_embedding_memory_bytes: usize,
    /// Longest wall time one native compile of a component may take inside
    /// [`crate::CacheModule::compile`] (D60 c, default 600 s: the slowest component measured
    /// within the caps takes 77 s at 4 MiB and 300 s at 16 MiB). Past it the compile watchdog
    /// ends the process (SIGKILL): its timer wakes 1 ms past the earliest deadline, and the
    /// stderr line may then take one [`HostConfig::compile_poll_interval`]; a compile that
    /// returns past its deadline ends the process too.
    pub max_compile_time: Duration,
    /// Most growth of this process's resident memory over its value when the first of the
    /// currently running compiles started (D60 c, default 4 GiB: the largest growth measured
    /// within the caps is about 3.3 GiB, D55 e). Overlapping compiles share this one cap.
    /// Swapped or compressed memory is not resident and does not count. Past it the compile
    /// watchdog ends the process (SIGKILL), at most one poll interval after the measurement
    /// that shows it.
    pub max_compile_rss_growth: u64,
    /// How often the compile watchdog measures resident memory (D60 c, default 100 ms, at
    /// least 10 ms and at most 1 s, so its cost (one `ps` of ~12 ms on macOS) and the overshoot
    /// it allows stay bounded); also the longest the timer sleeps and the most it waits for
    /// its stderr line.
    pub compile_poll_interval: Duration,
    /// Longest text a guest may hand the embedder, per text (D60 e, default 2000 bytes: a text
    /// at the cap fits EmbeddingGemma v1's 2048-token context whatever it contains, since a
    /// token covers at least one byte; the context size is the model's, as M5/05's
    /// measurement on the real model confirmed): a `load` or `outputs.load` query, a newly
    /// stored description, a `do` description and each `do` payload key, and each key of the
    /// entry payload. Counted in UTF-8 bytes and checked before the embedder runs, alongside
    /// [`HostConfig::max_text_bytes`]; over it, the guest gets `host-error::limit` naming this
    /// field (the entry payload: `ExecError::EntryPayload`). The host never truncates a text
    /// itself.
    pub max_embed_text_bytes: usize,
    /// Most wall time spent in embedder calls per invocation: those the guest's imports cause,
    /// summed over the whole `do` tree, plus the entry payload's keys (D60 e, default 30 s).
    /// Calibration (M5/05, real EmbeddingGemma, release build, Apple M-series): one
    /// 2048-token text took 1.38-1.66 s, and 1.84-2.14 s on a loaded machine; 8 such texts
    /// took 12.85 s unloaded. 30 s is thus about 14 texts at the
    /// [`HostConfig::max_embed_text_bytes`] cap on a loaded machine. Embedding is host time,
    /// excluded from [`HostConfig::guest_time_budget`], so it has its own cap, like
    /// [`HostConfig::max_primitive_time`]. Checked before each embedder call (a payload's
    /// keys go in calls of at most 8 texts) and after it: once it is spent, no further call
    /// starts, and the invocation fails with [`crate::ExecError::ResourceLimit`] even if the
    /// call that spent it was the last. A call in progress is not interrupted, so the worst
    /// case is this plus one call of 8 texts at the cap: about 17 s, derived as 8 x 2.14 s.
    /// Only the embedder's time counts, plus, for `load`, the vector search that runs in the
    /// same `arc_core` call.
    pub max_embed_time: Duration,
}

/// Default [`HostConfig::max_embed_text_bytes`] (D60 e): 2000 bytes fit v1's 2048-token context
/// whatever the text, because a token covers at least one byte (byte fallback) and the default
/// similarity prefix and the two specials take at most 38 tokens.
pub(crate) const DEFAULT_MAX_EMBED_TEXT_BYTES: usize = 2000;

/// Default [`HostConfig::max_embed_time`] (D60 e), from M5/05's measurement: one 2048-token
/// text takes 1.38-1.66 s, 1.84-2.14 s on a loaded machine.
pub(crate) const DEFAULT_MAX_EMBED_TIME: Duration = Duration::from_secs(30);

/// Largest accepted [`HostConfig::max_json_depth`]. `serde_json` refuses input nested 128 deep
/// on its own, which would reach the guest as `invalid-json` instead of `limit`.
pub const MAX_JSON_DEPTH_LIMIT: usize = 127;

/// Instances (core and component, as the store limiter counts them) that one guest built by
/// [`crate::build_guest`] takes, measured on the pinned toolchain (D29; a test asserts it, so
/// a toolchain change shows up). [`HostConfig::validate`] sizes [`HostConfig::max_instances`]
/// by it; a component built otherwise may take more, and then fits fewer callees.
pub const GUEST_INSTANCES: u32 = 3;

/// Linear memories that one such guest takes, measured likewise (D29); sizes
/// [`HostConfig::max_memories`].
pub const GUEST_MEMORIES: u32 = 1;

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            max_component_bytes: 16 * 1024 * 1024,
            max_function_body_bytes: 1024 * 1024,
            fuel_per_invocation: 100_000_000,
            epoch_tick: Duration::from_millis(10),
            guest_time_budget: Duration::from_secs(5),
            max_memory_bytes: 64 * 1024 * 1024,
            max_instances: 384,
            max_tables: 256,
            max_table_elements: 10_000,
            max_json_bytes: 1024 * 1024,
            max_json_depth: 64,
            max_text_bytes: 64 * 1024,
            max_narration_entries: 4096,
            max_narration_bytes: 1024 * 1024,
            max_memories: 128,
            max_total_memory_bytes: 256 * 1024 * 1024,
            max_call_depth: 16,
            max_outputs_handles: 1024,
            do_min_score: 0.5,
            max_embed_calls: 4096,
            max_parsed_json_bytes: 32 * 1024 * 1024,
            max_stored_entries: 1024,
            max_stored_bytes: 4 * 1024 * 1024,
            max_returned_bytes: 64 * 1024 * 1024,
            max_primitive_calls: 64,
            max_primitive_time: Duration::from_secs(120),
            convert_percent_as_fraction: true,
            max_cached_components: 256,
            max_import_arg_bytes: 64 * 1024 * 1024,
            max_embed_bytes: 16 * 1024 * 1024,
            max_embedding_memory_bytes: 64 * 1024 * 1024,
            max_compile_time: Duration::from_secs(600),
            max_compile_rss_growth: 4 * 1024 * 1024 * 1024,
            compile_poll_interval: Duration::from_millis(100),
            max_embed_text_bytes: DEFAULT_MAX_EMBED_TEXT_BYTES,
            max_embed_time: DEFAULT_MAX_EMBED_TIME,
        }
    }
}

impl HostConfig {
    /// Checks the limits: none may be zero, [`HostConfig::max_json_depth`] may not exceed
    /// [`MAX_JSON_DEPTH_LIMIT`], [`HostConfig::max_instances`] and [`HostConfig::max_memories`]
    /// must fit a full-depth `do` chain ([`GUEST_INSTANCES`] and [`GUEST_MEMORIES`] times
    /// [`HostConfig::max_call_depth`] + 1), [`HostConfig::do_min_score`] must lie in `[-1, 1]`,
    /// [`HostConfig::epoch_tick`] may not exceed [`HostConfig::guest_time_budget`], and
    /// [`HostConfig::compile_poll_interval`] must lie between 10 ms and 1 s.
    ///
    /// # Errors
    /// [`HostError::InvalidConfig`] naming the first offending field.
    pub fn validate(&self) -> Result<(), HostError> {
        let zero = [
            ("max_component_bytes", self.max_component_bytes == 0),
            ("max_function_body_bytes", self.max_function_body_bytes == 0),
            ("fuel_per_invocation", self.fuel_per_invocation == 0),
            ("epoch_tick", self.epoch_tick.is_zero()),
            ("guest_time_budget", self.guest_time_budget.is_zero()),
            ("max_memory_bytes", self.max_memory_bytes == 0),
            ("max_instances", self.max_instances == 0),
            ("max_tables", self.max_tables == 0),
            ("max_table_elements", self.max_table_elements == 0),
            ("max_json_bytes", self.max_json_bytes == 0),
            ("max_json_depth", self.max_json_depth == 0),
            ("max_text_bytes", self.max_text_bytes == 0),
            ("max_narration_entries", self.max_narration_entries == 0),
            ("max_narration_bytes", self.max_narration_bytes == 0),
            ("max_memories", self.max_memories == 0),
            ("max_embed_calls", self.max_embed_calls == 0),
            ("max_parsed_json_bytes", self.max_parsed_json_bytes == 0),
            ("max_stored_entries", self.max_stored_entries == 0),
            ("max_stored_bytes", self.max_stored_bytes == 0),
            ("max_returned_bytes", self.max_returned_bytes == 0),
            ("max_total_memory_bytes", self.max_total_memory_bytes == 0),
            ("max_call_depth", self.max_call_depth == 0),
            ("max_outputs_handles", self.max_outputs_handles == 0),
            ("max_primitive_calls", self.max_primitive_calls == 0),
            ("max_primitive_time", self.max_primitive_time.is_zero()),
            ("max_cached_components", self.max_cached_components == 0),
            ("max_import_arg_bytes", self.max_import_arg_bytes == 0),
            ("max_embed_bytes", self.max_embed_bytes == 0),
            (
                "max_embedding_memory_bytes",
                self.max_embedding_memory_bytes == 0,
            ),
            ("max_compile_time", self.max_compile_time.is_zero()),
            ("max_compile_rss_growth", self.max_compile_rss_growth == 0),
            (
                "compile_poll_interval",
                self.compile_poll_interval.is_zero(),
            ),
            ("max_embed_text_bytes", self.max_embed_text_bytes == 0),
            ("max_embed_time", self.max_embed_time.is_zero()),
        ];
        if let Some((field, _)) = zero.iter().find(|(_, is_zero)| *is_zero) {
            return Err(HostError::InvalidConfig {
                field,
                problem: "must not be zero",
            });
        }
        if self.max_json_depth > MAX_JSON_DEPTH_LIMIT {
            return Err(HostError::InvalidConfig {
                field: "max_json_depth",
                problem: "must be at most 127 (serde_json's own nesting limit is 128)",
            });
        }
        // A `do` chain shares one store, and the store counts every instantiation for its
        // lifetime, so a full-depth chain must fit.
        let chain = |per_guest: u32| {
            usize::try_from(per_guest)
                .unwrap_or(usize::MAX)
                .saturating_mul(self.max_call_depth.saturating_add(1))
        };
        let count = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
        if count(self.max_instances) < chain(GUEST_INSTANCES) {
            return Err(HostError::InvalidConfig {
                field: "max_instances",
                problem: "must be at least GUEST_INSTANCES * (max_call_depth + 1) (a do chain \
                          shares one store)",
            });
        }
        if count(self.max_memories) < chain(GUEST_MEMORIES) {
            return Err(HostError::InvalidConfig {
                field: "max_memories",
                problem: "must be at least GUEST_MEMORIES * (max_call_depth + 1) (a do chain \
                          shares one store)",
            });
        }
        if !(-1.0..=1.0).contains(&self.do_min_score) {
            return Err(HostError::InvalidConfig {
                field: "do_min_score",
                problem: "must be a cosine score in [-1, 1]",
            });
        }
        let poll = self.compile_poll_interval;
        if !(crate::watchdog::MIN_POLL..=crate::watchdog::MAX_POLL).contains(&poll) {
            return Err(HostError::InvalidConfig {
                field: "compile_poll_interval",
                problem: "must lie between 10 ms and 1 s",
            });
        }
        if self.epoch_tick > self.guest_time_budget {
            return Err(HostError::InvalidConfig {
                field: "epoch_tick",
                problem: "must not exceed guest_time_budget (the budget is checked once per tick)",
            });
        }
        Ok(())
    }
}

/// Wasm proposals that are off in every [`HostEngine`].
///
/// Names are `wasmtime` 50.0.3 [`WasmFeatures`] flags. With this crate's `wasmtime` features
/// (`runtime, cranelift, component-model, std`) the on-by-default set is WASM2 plus
/// `TAIL_CALL`, `EXTENDED_CONST`, `FUNCTION_REFERENCES`, `MULTI_MEMORY`, `RELAXED_SIMD`,
/// `MEMORY64`, `WIDE_ARITHMETIC` and `COMPONENT_MODEL` (`GC`, `EXCEPTIONS` and `THREADS` are
/// compiled out). Everything a std `wasm32-wasip2` guest does not need is switched off here,
/// including the ones compiled out, so a later feature change cannot turn them on silently:
///
/// - core: `THREADS`, `SHARED_EVERYTHING_THREADS`, `GC`, `GC_TYPES`, `FUNCTION_REFERENCES`,
///   `EXCEPTIONS`, `LEGACY_EXCEPTIONS`, `STACK_SWITCHING`, `MEMORY64`, `MULTI_MEMORY`,
///   `MEMORY_CONTROL`, `TAIL_CALL`, `EXTENDED_CONST`, `RELAXED_SIMD`, `WIDE_ARITHMETIC`,
///   `CUSTOM_PAGE_SIZES`, `CUSTOM_DESCRIPTORS`, `COMPACT_IMPORTS`;
/// - component model: `CM_ASYNC`, `CM_ASYNC_STACKFUL`, `CM_MORE_ASYNC_BUILTINS`,
///   `CM_THREADING`, `CM_ERROR_CONTEXT`, `CM_GC`, `CM64`, `CM_MAP`, `CM_FIXED_LENGTH_LISTS`,
///   `CM_IMPLEMENTS`, `CM_CANON_NAMES`, `CM_ACCESSORS`, `CM_VALUES`, `CM_NESTED_NAMES`,
///   `CM_FORWARD`.
///
/// `Config::wasm_branch_hinting` is a code-generation hint, not a proposal; it stays at its
/// default (off).
///
/// What stays on: WASM2 (`MUTABLE_GLOBAL`, `BULK_MEMORY`, `REFERENCE_TYPES`, `SIGN_EXTENSION`,
/// `SATURATING_FLOAT_TO_INT`, `MULTI_VALUE`, `SIMD`) and `COMPONENT_MODEL`.
pub(crate) const DISABLED_PROPOSALS: WasmFeatures = WasmFeatures::THREADS
    .union(WasmFeatures::SHARED_EVERYTHING_THREADS)
    .union(WasmFeatures::GC)
    .union(WasmFeatures::GC_TYPES)
    .union(WasmFeatures::FUNCTION_REFERENCES)
    .union(WasmFeatures::EXCEPTIONS)
    .union(WasmFeatures::LEGACY_EXCEPTIONS)
    .union(WasmFeatures::STACK_SWITCHING)
    .union(WasmFeatures::MEMORY64)
    .union(WasmFeatures::MULTI_MEMORY)
    .union(WasmFeatures::MEMORY_CONTROL)
    .union(WasmFeatures::TAIL_CALL)
    .union(WasmFeatures::EXTENDED_CONST)
    .union(WasmFeatures::RELAXED_SIMD)
    .union(WasmFeatures::WIDE_ARITHMETIC)
    .union(WasmFeatures::CUSTOM_PAGE_SIZES)
    .union(WasmFeatures::CUSTOM_DESCRIPTORS)
    .union(WasmFeatures::COMPACT_IMPORTS)
    .union(WasmFeatures::CM_ASYNC)
    .union(WasmFeatures::CM_ASYNC_STACKFUL)
    .union(WasmFeatures::CM_MORE_ASYNC_BUILTINS)
    .union(WasmFeatures::CM_THREADING)
    .union(WasmFeatures::CM_ERROR_CONTEXT)
    .union(WasmFeatures::CM_GC)
    .union(WasmFeatures::CM64)
    .union(WasmFeatures::CM_MAP)
    .union(WasmFeatures::CM_FIXED_LENGTH_LISTS)
    .union(WasmFeatures::CM_IMPLEMENTS)
    .union(WasmFeatures::CM_CANON_NAMES)
    .union(WasmFeatures::CM_ACCESSORS)
    .union(WasmFeatures::CM_VALUES)
    .union(WasmFeatures::CM_NESTED_NAMES)
    .union(WasmFeatures::CM_FORWARD);

/// The wasm features every [`HostEngine`] validates with: wasmtime 50.0.3's Cranelift default
/// (`WASM3` plus `COMPONENT_MODEL`, with this crate's `wasmtime` features) minus
/// [`DISABLED_PROPOSALS`]. `CacheModule::compile`'s contract precheck validates with it
/// before native compilation (D55); a test checks it against the engine's effective set
/// through wasmtime's compatibility hash.
pub(crate) fn engine_features() -> WasmFeatures {
    WasmFeatures::WASM3
        .union(WasmFeatures::COMPONENT_MODEL)
        .difference(DISABLED_PROPOSALS)
}

/// A `wasmtime` engine configured for cache functions (D25).
///
/// Fuel metering and epoch interruption are always on, so every guest runs under a fuel and a
/// time budget (D29). The proposals in [`DISABLED_PROPOSALS`] are off.
#[derive(Debug, Clone)]
pub struct HostEngine {
    engine: Engine,
    config: HostConfig,
    /// How many times [`crate::CacheModule::compile`] reached wasmtime's compilation with this
    /// engine (tests only: the D55 precheck must refuse before it).
    #[cfg(test)]
    pub(crate) compiles: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

/// Guard region after (and before) each linear memory's reservation (M3/06, D29): small,
/// because a reservation sized to [`HostConfig::max_memory_bytes`] needs explicit bounds checks
/// anyway, so a large guard would buy nothing but address space.
pub const MEMORY_GUARD_BYTES: u64 = 64 * 1024;

/// The `wasmtime` configuration of every [`HostEngine`] for `host`.
///
/// Each linear memory reserves [`HostConfig::max_memory_bytes`] of address space plus
/// [`MEMORY_GUARD_BYTES`] on each side, with nothing extra for growth (D29, M3/06): the store
/// limiter never lets a memory grow past `max_memory_bytes`, so it never has to move. Without
/// this, wasmtime reserves 4 GiB + 32 MiB per memory, about 520 GiB for a `do` tree at
/// `max_memories` 128.
pub(crate) fn engine_config(host: &HostConfig) -> Config {
    let mut config = Config::new();
    config
        .wasm_component_model(true)
        .consume_fuel(true)
        .epoch_interruption(true)
        .wasm_features(DISABLED_PROPOSALS, false)
        .memory_reservation(u64::try_from(host.max_memory_bytes).unwrap_or(u64::MAX))
        .memory_reservation_for_growth(0)
        .memory_guard_size(MEMORY_GUARD_BYTES);
    config
}

impl HostEngine {
    /// Creates the engine.
    ///
    /// # Errors
    /// [`HostError::InvalidConfig`] if [`HostConfig::validate`] fails; [`HostError::Engine`]
    /// if `wasmtime` rejects the engine configuration.
    pub fn new(config: &HostConfig) -> Result<Self, HostError> {
        config.validate()?;
        let engine = Engine::new(&engine_config(config))
            .map_err(|e| HostError::Engine(e.into_boxed_dyn_error()))?;
        Ok(Self {
            engine,
            config: config.clone(),
            #[cfg(test)]
            compiles: std::sync::Arc::default(),
        })
    }

    /// The limits this engine was created with.
    pub fn config(&self) -> &HostConfig {
        &self.config
    }

    /// The underlying `wasmtime` engine.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }
}

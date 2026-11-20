//! The shared `wasmtime` engine (D25, D28).

use wasmtime::{Config, Engine, WasmFeatures};

use crate::HostError;

/// Host limits (D29). Every field is public and its [`Default`] is the D29 value; slices 02 and
/// 03 add the remaining D29 limits.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct HostConfig {
    /// Largest component accepted by [`crate::CacheModule::compile`], checked before parsing
    /// (D29 addition, default 16 MiB; a guest built from `guests/` is ~60–130 KiB).
    pub max_component_bytes: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            max_component_bytes: 16 * 1024 * 1024,
        }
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

/// A `wasmtime` engine configured for cache functions (D25).
///
/// Fuel metering and epoch interruption are always on, so every guest runs under a fuel and a
/// time budget (D29). The proposals in [`DISABLED_PROPOSALS`] are off.
#[derive(Debug, Clone)]
pub struct HostEngine {
    engine: Engine,
    config: HostConfig,
}

/// The `wasmtime` configuration of every [`HostEngine`].
pub(crate) fn engine_config() -> Config {
    let mut config = Config::new();
    config
        .wasm_component_model(true)
        .consume_fuel(true)
        .epoch_interruption(true)
        .wasm_features(DISABLED_PROPOSALS, false);
    config
}

impl HostEngine {
    /// Creates the engine.
    pub fn new(config: &HostConfig) -> Result<Self, HostError> {
        let engine = Engine::new(&engine_config())
            .map_err(|e| HostError::Engine(e.into_boxed_dyn_error()))?;
        Ok(Self {
            engine,
            config: config.clone(),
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

//! Execution host for ARC cache functions (D25).
//!
//! A cache function is a semantic function `f: Context → dict[str, Any]` (paper §2.1) compiled
//! to a `wasm32-wasip2` component (D5, D30). Its only capabilities are the §2.1 primitives
//! (`load`, `do`, `narrate`, `lm`, `extract`, `convert`/`smart_convert`, `invoke_tool`), which
//! it imports from the host through the WIT world in `wit/arc-cache.wit` (D26). The host links
//! no WASI implementation: [`CacheModule::compile`] rejects every import outside a fixed
//! allowlist, so the guest has no filesystem, network, env, wall clock or random (D28).
//!
//! LLM-written cache functions are compiled only through [`build_function`]: the
//! [`SourceGate`] (D30) checks the one source file, which is built in a host-owned crate
//! template with an isolated cargo (D35).
//!
//! [`Executor::invoke`] runs one compiled function against a `Context` (§2.1): it pushes a
//! payload layer, wires `load`, `store`, `narrate` and `do`, enforces the D29 limits, returns
//! the function's written set (D27) and its narration, and on any failure leaves the `Context`
//! as it was (D31). `do` resolves its callee by meaning in a [`FunctionRegistry`] (§2, §2.1;
//! D13) and runs it in a fresh layer of the same `Context` and the same `Store` (D25, D27).
//!
//! The model- and tool-backed primitives go through the [`Primitives`] trait (§2.1; D26), the
//! only path from a guest to a model; [`Executor::with_primitives`] supplies it, and the
//! default [`NoPrimitives`] makes them `unsupported`. `convert` is deterministic and done by
//! the host itself.
//!
//! This crate keeps `wasmtime` out of `arc-core` (D25).
//!
//! Cargo feature `test-support` (off by default) exports the scripted `FakePrimitives` and
//! `PrimitiveCall` for other crates' tests (D26); a build without it does not have them.
#![cfg_attr(
    not(feature = "test-support"),
    doc = "```compile_fail,E0432
use arc_host::FakePrimitives;
```"
)]

pub mod container;
mod convert;
mod dispatch;
mod engine;
mod error;
mod exec;
pub mod function_build;
pub mod guest_build;
mod imports;
#[cfg(feature = "llm")]
mod llm;
mod module;
pub mod parse_limits;
mod primitives;
mod registry;
mod rss;
pub mod source_gate;
#[cfg(test)]
#[allow(
    clippy::disallowed_methods,
    reason = "test fixtures compile hand-written components and read engine state directly (tooling/04 A6)"
)]
mod tests;
pub mod toolchain;
mod watchdog;

pub use container::{ContainerBuild, ContainerError, ContainerJobs};
pub use engine::{
    GUEST_INSTANCES, GUEST_MEMORIES, HostConfig, HostEngine, MAX_JSON_DEPTH_LIMIT,
    MEMORY_GUARD_BYTES,
};
pub use error::{ExecError, HostError, MAX_DISPLAYED_SOURCE_ERRORS, RegistryProblem};
pub use exec::{Executor, Invocation, InvocationStats};
pub use function_build::{
    BuiltComponent, FunctionBuildConfig, build_component, build_function,
    build_function_with_config,
};
pub use guest_build::{BuildOptions, build_guest};
pub use imports::{ENTRY_FUNCTION, NarrationEntry};
#[cfg(feature = "llm")]
pub use llm::{
    CALL_GRACE, CallMeter, EXTRACT_PROMPT, LlmPrimitives, LlmPrimitivesConfig, LlmPrimitivesError,
    MeterTicket, PrimitiveSettings, SMART_CONVERT_PROMPT,
};
pub use module::{CacheModule, ComponentDigest};
#[cfg(any(test, feature = "test-support"))]
pub use primitives::{FakePrimitives, PrimitiveCall};
pub use primitives::{NoPrimitives, PrimitiveError, Primitives};
pub use registry::FunctionRegistry;
pub use source_gate::{SourceError, SourceGate, UnsafeExtension};
pub use toolchain::{Toolchain, ToolchainError};

/// Host bindings generated from `wit/arc-cache.wit` (world `semantic-function`, D26). Every
/// import is `trappable`, so a host-side fault can abort the invocation (D31).
#[allow(dead_code, unreachable_pub, missing_debug_implementations)]
pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "semantic-function",
        imports: { default: trappable },
        // `outputs` gets its own host resource type, never the `()` of the WASI stubs, so a
        // stub handle can never pass as an `outputs` handle (D27).
        with: { "arc:cache/host.outputs": crate::imports::OutputsRep },
    });
}

//! Execution host for ARC cache functions (D25).
//!
//! A cache function is a semantic function `f: Context → dict[str, Any]` (paper §2.1) compiled
//! to a `wasm32-wasip2` component (D5, D30). Its only capabilities are the §2.1 primitives
//! (`load`, `do`, `narrate`, `lm`, `extract`, `convert`/`smart_convert`, `invoke_tool`), which
//! it imports from the host through the WIT world in `wit/arc-cache.wit` (D26). The host links
//! no WASI implementation: [`CacheModule::compile`] rejects every import outside a fixed
//! allowlist, so the guest has no filesystem, network, env, wall clock or random (D28).
//!
//! This crate keeps `wasmtime` out of `arc-core` (D25). Running guests comes in later slices.

mod engine;
mod error;
pub mod guest_build;
mod module;
#[cfg(test)]
mod tests;

pub use engine::{HostConfig, HostEngine};
pub use error::HostError;
pub use guest_build::{BuildOptions, build_guest};
pub use module::{CacheModule, ComponentDigest};

/// Host bindings generated from `wit/arc-cache.wit` (world `semantic-function`, D26). Slice 02
/// links them; until then nothing reads them.
#[allow(dead_code, unreachable_pub)]
pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "semantic-function",
    });
}

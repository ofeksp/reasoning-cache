//! Compiling a cache function and checking its imports and exports (D26, D28, D30).

use sha2::{Digest, Sha256};
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, Type};

use crate::error::cap_name;
use crate::{HostEngine, HostError};

/// The host interface every cache function may import (D26).
pub(crate) const HOST_INTERFACE: &str = "arc:cache/host@0.1.0";

/// WASI 0.2 interfaces that Rust std links into every `wasm32-wasip2` component even when they
/// are unused (probe in `docs/slices/M3/README.md`). They are allowed at any `0.2.x` version and
/// are bound to traps, never implemented (D28).
pub(crate) const ALLOWED_WASI_INTERFACES: &[&str] = &[
    "wasi:io/poll",
    "wasi:io/error",
    "wasi:io/streams",
    "wasi:clocks/monotonic-clock",
    "wasi:cli/stdout",
    "wasi:cli/stderr",
    "wasi:cli/stdin",
    "wasi:cli/environment",
    "wasi:cli/exit",
    "wasi:cli/terminal-input",
    "wasi:cli/terminal-output",
    "wasi:cli/terminal-stdin",
    "wasi:cli/terminal-stdout",
    "wasi:cli/terminal-stderr",
];

/// Whether an import name is on the allowlist: [`HOST_INTERFACE`] exactly, or one of
/// [`ALLOWED_WASI_INTERFACES`] followed by `@0.2.<digits>`.
pub(crate) fn import_allowed(name: &str) -> bool {
    if name == HOST_INTERFACE {
        return true;
    }
    let Some((iface, version)) = name.split_once('@') else {
        return false;
    };
    let patch_ok = version
        .strip_prefix("0.2.")
        .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    patch_ok && ALLOWED_WASI_INTERFACES.contains(&iface)
}

/// SHA-256 of a component's bytes. `Display` is lower-case hex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComponentDigest(pub [u8; 32]);

impl std::fmt::Display for ComponentDigest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

/// A compiled cache function whose imports and exports passed the checks (D28).
#[derive(Debug, Clone)]
pub struct CacheModule {
    component: Component,
    digest: ComponentDigest,
}

impl CacheModule {
    /// Compiles `wasm` (a `wasm32-wasip2` component, D30) and checks it.
    ///
    /// Bytes over `HostConfig::max_component_bytes` are [`HostError::ComponentTooLarge`]
    /// (checked before parsing); bytes that do not validate are
    /// [`HostError::InvalidComponent`]. Every import must be an instance named
    /// `arc:cache/host@0.1.0` or one of the 14 std-baseline WASI interfaces at a `0.2.x`
    /// version; otherwise this returns [`HostError::ForbiddenImport`] with the first offending
    /// name in sorted order. The only export must be `run: func() -> result<_, string>` (D26);
    /// otherwise [`HostError::BadExports`].
    pub fn compile(engine: &HostEngine, wasm: &[u8]) -> Result<Self, HostError> {
        let max = engine.config().max_component_bytes;
        if wasm.len() > max {
            return Err(HostError::ComponentTooLarge {
                size: wasm.len(),
                max,
            });
        }
        // The wasmtime error is dropped: its messages can quote names from the input.
        let component = Component::from_binary(engine.engine(), wasm)
            .map_err(|_| HostError::InvalidComponent)?;
        let ty = component.component_type();

        if let Some(name) = forbidden_imports(engine, &component).first() {
            return Err(HostError::ForbiddenImport {
                name: cap_name(name),
            });
        }

        let exports: Vec<(&str, ComponentItem)> = ty
            .exports(engine.engine())
            .map(|(name, e)| (name, e.ty))
            .collect();
        match exports.as_slice() {
            [("run", ComponentItem::ComponentFunc(f))] if is_run_signature(f) => {}
            [("run", _)] => {
                return Err(HostError::BadExports(
                    "`run` must be `func() -> result<_, string>`".into(),
                ));
            }
            _ => {
                return Err(HostError::BadExports(format!(
                    "expected exactly one export `run`, found {}",
                    exports.len()
                )));
            }
        }

        let digest = ComponentDigest(Sha256::digest(wasm).into());
        Ok(Self { component, digest })
    }

    /// SHA-256 of the component bytes.
    pub fn digest(&self) -> ComponentDigest {
        self.digest
    }

    /// The compiled component.
    pub fn component(&self) -> &Component {
        &self.component
    }
}

/// Every import of `component` outside the allowlist (or not an instance), sorted.
pub(crate) fn forbidden_imports(engine: &HostEngine, component: &Component) -> Vec<String> {
    let mut forbidden: Vec<String> = component
        .component_type()
        .imports(engine.engine())
        .filter(|(name, item)| {
            !(matches!(item.ty, ComponentItem::ComponentInstance(_)) && import_allowed(name))
        })
        .map(|(name, _)| name.to_owned())
        .collect();
    forbidden.sort_unstable();
    forbidden
}

fn is_run_signature(f: &wasmtime::component::types::ComponentFunc) -> bool {
    // Defensive: a second result and `async` are unreachable with this engine (component
    // functions have at most one result, and `CM_ASYNC` is off), but stay checked so a
    // feature change cannot widen what `run` may be.
    let mut results = f.results();
    let ok = match (results.next(), results.next()) {
        (Some(Type::Result(r)), None) => r.ok().is_none() && matches!(r.err(), Some(Type::String)),
        _ => false,
    };
    ok && f.params().len() == 0 && !f.async_()
}

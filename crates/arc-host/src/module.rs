//! Compiling a cache function and checking its imports and exports (D26, D28, D30).

use sha2::{Digest, Sha256};
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, Type};

use crate::engine::engine_features;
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
    footprint: Footprint,
}

/// What one instantiation of a component adds to its store's lifetime counts (D29): core
/// instances, defined linear memories and defined tables, exactly as `wasmtime` counts them
/// (`Store::bump_resource_counts`, once per core module instantiation).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Footprint {
    pub(crate) instances: u32,
    pub(crate) memories: u32,
    pub(crate) tables: u32,
}

impl Footprint {
    pub(crate) fn plus(self, other: Self) -> Self {
        Self {
            instances: self.instances.saturating_add(other.instances),
            memories: self.memories.saturating_add(other.memories),
            tables: self.tables.saturating_add(other.tables),
        }
    }
}

/// The [`Footprint`] of `component` (compiled from `wasm`): memories and tables from
/// `wasmtime`, core instantiations counted in the binary ([`counted_instances`]).
/// [`CacheModule::compile`] rejects a component without one, so every compiled module has an
/// exact footprint.
fn footprint(component: &Component, wasm: &[u8]) -> Option<Footprint> {
    let required = component.resources_required()?;
    Some(Footprint {
        instances: counted_instances(wasm)?,
        memories: required.num_memories,
        tables: required.num_tables,
    })
}

/// The core instantiations in `wasm`, counted in the binary (`wasmtime` does not expose them).
///
/// `None` when they cannot be counted exactly: a nested component (it may be instantiated any
/// number of times), an imported core module, or a `canon lower` of a function the component
/// lifts itself (`wasmtime` then adds a hidden adapter instance, and wasmtime 50.0.3 panics on
/// such an adapter between two memories, security round 2 L1). Pure wasmparser, so
/// [`precheck`] runs it before compiling.
fn counted_instances(wasm: &[u8]) -> Option<u32> {
    use wasmparser::{
        CanonicalFunction, ComponentAlias, ComponentExternalKind as Kind, ComponentInstance,
        ComponentTypeRef, Instance, Parser, Payload,
    };
    let mut instances = 0u32;
    // Per component function and component instance: whether it is (or holds) a function
    // this component lifted, as opposed to an import.
    let (mut funcs, mut component_instances) = (Vec::<bool>::new(), Vec::<bool>::new());
    let lifted = |space: &[bool], i: u32| space.get(usize::try_from(i).ok()?).copied();
    let mut parser = Parser::new(0);
    parser.set_features(engine_features());
    for payload in parser.parse_all(wasm) {
        match payload.ok()? {
            Payload::ComponentSection { .. } => return None,
            Payload::InstanceSection(section) => {
                for instance in section {
                    if matches!(instance.ok()?, Instance::Instantiate { .. }) {
                        instances = instances.checked_add(1)?;
                    }
                }
            }
            Payload::ComponentImportSection(section) => {
                for import in section {
                    match import.ok()?.ty {
                        ComponentTypeRef::Func(_) => funcs.push(false),
                        ComponentTypeRef::Instance(_) => component_instances.push(false),
                        _ => {}
                    }
                }
            }
            Payload::ComponentInstanceSection(section) => {
                for instance in section {
                    let ComponentInstance::FromExports(exports) = instance.ok()? else {
                        return None;
                    };
                    let mut holds_lifted = false;
                    for export in &*exports {
                        holds_lifted |= match export.kind {
                            Kind::Func => lifted(&funcs, export.index)?,
                            Kind::Instance => lifted(&component_instances, export.index)?,
                            _ => false,
                        };
                    }
                    component_instances.push(holds_lifted);
                }
            }
            Payload::ComponentAliasSection(section) => {
                for alias in section {
                    if let ComponentAlias::InstanceExport {
                        kind,
                        instance_index,
                        ..
                    } = alias.ok()?
                    {
                        let from = lifted(&component_instances, instance_index)?;
                        match kind {
                            Kind::Func => funcs.push(from),
                            Kind::Instance => component_instances.push(from),
                            _ => {}
                        }
                    }
                }
            }
            Payload::ComponentCanonicalSection(section) => {
                for function in section {
                    match function.ok()? {
                        CanonicalFunction::Lift { .. } => funcs.push(true),
                        CanonicalFunction::Lower { func_index, .. }
                            if lifted(&funcs, func_index)? =>
                        {
                            return None;
                        }
                        _ => {}
                    }
                }
            }
            Payload::ComponentExportSection(section) => {
                for export in section {
                    let export = export.ok()?;
                    match export.kind {
                        Kind::Func => funcs.push(lifted(&funcs, export.index)?),
                        Kind::Instance => {
                            component_instances.push(lifted(&component_instances, export.index)?);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Some(instances)
}

impl CacheModule {
    /// Compiles `wasm` (a `wasm32-wasip2` component, D30) and checks it.
    ///
    /// Bytes over `HostConfig::max_component_bytes` are [`HostError::ComponentTooLarge`]
    /// (checked before parsing); bytes that do not validate are
    /// [`HostError::InvalidComponent`]; a core function body over
    /// `HostConfig::max_function_body_bytes` is [`HostError::FunctionTooLarge`] (both before
    /// native compilation, D55 e). Every import must be an instance named
    /// `arc:cache/host@0.1.0` or one of the 14 std-baseline WASI interfaces at a `0.2.x`
    /// version; otherwise this returns [`HostError::ForbiddenImport`] with the first offending
    /// name in sorted order. The only export must be `run: func() -> result<_, string>` (D26);
    /// otherwise [`HostError::BadExports`]. A component whose instantiation footprint the host
    /// cannot count exactly (D29) is [`HostError::UncountableComponent`] (its binary part also
    /// before native compilation).
    ///
    /// The native compilation runs under the compile watchdog (D60 c): past
    /// `HostConfig::max_compile_time`, or when this process's resident memory grows by more
    /// than `HostConfig::max_compile_rss_growth`, the **process ends** with SIGKILL after one
    /// line on stderr. A watchdog that cannot start is [`HostError::CompileWatchdog`].
    pub fn compile(engine: &HostEngine, wasm: &[u8]) -> Result<Self, HostError> {
        let max = engine.config().max_component_bytes;
        if wasm.len() > max {
            return Err(HostError::ComponentTooLarge {
                size: wasm.len(),
                max,
            });
        }
        precheck(wasm, engine.config().max_function_body_bytes)?;
        let component = compile_native(engine, wasm)?;
        let ty = component.component_type();

        if let Some(name) = forbidden_imports(engine, &component).first() {
            return Err(HostError::ForbiddenImport {
                name: cap_name(name),
            });
        }

        #[expect(
            clippy::disallowed_methods,
            reason = "reads the compiled component's export types; compiles nothing"
        )]
        let exports: Vec<(&str, ComponentItem)> = ty
            .exports(engine.engine())
            .map(|(name, e)| (name, e.ty))
            .collect();
        match exports.as_slice() {
            [("run", ComponentItem::ComponentFunc(f))] if is_run_signature(f) => {}
            [("run", _)] => return Err(bad_run()),
            _ => return Err(bad_export_count(exports.len())),
        }

        let digest = ComponentDigest(Sha256::digest(wasm).into());
        let footprint = footprint(&component, wasm).ok_or(HostError::UncountableComponent)?;
        Ok(Self {
            component,
            digest,
            footprint,
        })
    }

    /// SHA-256 of the component bytes.
    pub fn digest(&self) -> ComponentDigest {
        self.digest
    }

    /// The compiled component.
    pub fn component(&self) -> &Component {
        &self.component
    }

    /// What one instantiation adds to the store's counts (D29).
    pub(crate) fn footprint(&self) -> Footprint {
        self.footprint
    }
}

/// wasmtime's validation and native (Cranelift) compilation of `wasm`: the only call into it,
/// so the test-only, engine-scoped counter it bumps sees every compilation (D55 e).
fn compile_native(engine: &HostEngine, wasm: &[u8]) -> Result<Component, HostError> {
    /// wasmtime's compile itself, called only inside `watchdog::watched` below.
    #[expect(
        clippy::disallowed_methods,
        reason = "the one watched compile: called only inside watchdog::watched (D60 c)"
    )]
    fn native(engine: &HostEngine, wasm: &[u8]) -> wasmtime::Result<Component> {
        Component::from_binary(engine.engine(), wasm)
    }
    #[cfg(test)]
    engine
        .compiles
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    // Under the compile watchdog (D60 c): past its deadline or memory cap the process ends.
    let limits = crate::watchdog::Limits::of(engine.config());
    crate::watchdog::watched(limits, || native(engine, wasm))?
        // The wasmtime error is dropped: its messages can quote names from the input.
        .map_err(|_| HostError::InvalidComponent)
}

/// `run` is exported but is not `func() -> result<_, string>` (D26).
fn bad_run() -> HostError {
    HostError::BadExports("`run` must be `func() -> result<_, string>`".into())
}

/// The export set is not exactly one `run` (D26).
fn bad_export_count(found: usize) -> HostError {
    HostError::BadExports(format!("expected exactly one export `run`, found {found}"))
}

/// The import/export contract (D26, D28) and the function-size cap (D29) checked on the binary
/// alone, **before** wasmtime's native compilation (D55 e, M3-triage M11). The bytes are parsed
/// and validated with wasmparser, the parser wasmtime uses, and the engine's exact feature set
/// ([`engine_features`]), function bodies included, so bytes wasmtime would reject are still
/// `InvalidComponent`; so is a top-level component import, which the pinned wasmtime refuses
/// when it translates the component. Then a core function body over `max_body` bytes is
/// `FunctionTooLarge`, and the component's own (top-level) imports and exports give the same
/// errors as the checks after compiling: the first forbidden import in sorted order, then an
/// export set other than one `run` function, then a component [`counted_instances`] cannot
/// count (`UncountableComponent`; wasmtime can panic compiling one, security round 2 L1).
/// `run`'s full signature, and everything else, is
/// still checked after compiling.
fn precheck(wasm: &[u8], max_body: usize) -> Result<(), HostError> {
    use wasmparser::{
        ComponentExternalKind, ComponentTypeRef, Encoding, FuncValidatorAllocations, Parser,
        Payload, ValidPayload, Validator,
    };
    let invalid = |_| HostError::InvalidComponent;
    let mut validator = Validator::new_with_features(engine_features());
    let mut parser = Parser::new(0);
    parser.set_features(engine_features());
    let mut allocations = FuncValidatorAllocations::default();
    let (mut imports, mut exports) = (Vec::new(), Vec::new());
    let (mut largest_body, mut untranslatable) = (0, false);
    // 1 inside the component itself, more inside a nested module or component.
    let mut depth = 0u32;
    for payload in parser.parse_all(wasm) {
        let payload = payload.map_err(invalid)?;
        if let ValidPayload::Func(func, body) = validator.payload(&payload).map_err(invalid)? {
            largest_body = largest_body.max(body.as_bytes().len());
            let mut func = func.into_validator(std::mem::take(&mut allocations));
            func.validate(&body).map_err(invalid)?;
            allocations = func.into_allocations();
        }
        match payload {
            // A core module is not a component (`Component::from_binary` refuses it too).
            Payload::Version { encoding, .. } if depth == 0 && encoding != Encoding::Component => {
                return Err(HostError::InvalidComponent);
            }
            Payload::Version { .. } => depth = depth.saturating_add(1),
            Payload::End(_) => depth = depth.saturating_sub(1),
            Payload::ComponentImportSection(section) if depth == 1 => {
                for import in section {
                    let import = import.map_err(invalid)?;
                    // wasmtime 50.0.3 `ComponentItemDef::from_import`: "root-level component
                    // imports are not supported".
                    untranslatable |= matches!(import.ty, ComponentTypeRef::Component(_));
                    let instance = matches!(import.ty, ComponentTypeRef::Instance(_));
                    imports.push((import.name.name, instance));
                }
            }
            Payload::ComponentExportSection(section) if depth == 1 => {
                for export in section {
                    let export = export.map_err(invalid)?;
                    exports.push((export.name.name, export.kind));
                }
            }
            _ => {}
        }
    }
    if untranslatable {
        return Err(HostError::InvalidComponent);
    }
    if largest_body > max_body {
        return Err(HostError::FunctionTooLarge {
            size: largest_body,
            max: max_body,
        });
    }
    let mut forbidden: Vec<&str> = imports
        .into_iter()
        .filter(|&(name, instance)| !(instance && import_allowed(name)))
        .map(|(name, _)| name)
        .collect();
    forbidden.sort_unstable();
    if let Some(name) = forbidden.first() {
        return Err(HostError::ForbiddenImport {
            name: cap_name(name),
        });
    }
    match exports.as_slice() {
        [("run", ComponentExternalKind::Func)] => {}
        [("run", _)] => return Err(bad_run()),
        _ => return Err(bad_export_count(exports.len())),
    }
    counted_instances(wasm)
        .map(drop)
        .ok_or(HostError::UncountableComponent)
}

/// Every import of `component` outside the allowlist (or not an instance), sorted.
pub(crate) fn forbidden_imports(engine: &HostEngine, component: &Component) -> Vec<String> {
    #[expect(
        clippy::disallowed_methods,
        reason = "reads the compiled component's import types; compiles nothing"
    )]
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

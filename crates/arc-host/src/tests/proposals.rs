//! Every disabled proposal is off (T4): table-driven, one WAT per expressible flag, and the
//! effective feature set of the engine configuration for all flags.

use wasmtime::{Engine, WasmFeatures};

use super::compile_err;
use crate::HostError;
use crate::engine::{DISABLED_PROPOSALS, engine_config};

/// Flags no engine of this `wasmtime` build can turn on, so the control in
/// `each_expressible_disabled_proposal_is_rejected` is skipped for them: compiled out (`gc`,
/// `threads` cargo features off), "not supported on this compiler configuration" (legacy
/// exceptions, stack switching, `cm_values`), or needing concurrency support (`CM_ASYNC`,
/// `CM_ERROR_CONTEXT`; `component-model-async` is off).
const UNSUPPORTED: WasmFeatures = WasmFeatures::GC
    .union(WasmFeatures::GC_TYPES)
    .union(WasmFeatures::EXCEPTIONS)
    .union(WasmFeatures::THREADS)
    .union(WasmFeatures::LEGACY_EXCEPTIONS)
    .union(WasmFeatures::STACK_SWITCHING)
    .union(WasmFeatures::CM_VALUES)
    .union(WasmFeatures::CM_ASYNC)
    .union(WasmFeatures::CM_ERROR_CONTEXT);

/// The effective feature set: WASM2 (minus `GC_TYPES`, which is in the MVP set but disabled
/// here) plus the component model and wasmparser's always-on pseudo-flags.
const ALLOWED: WasmFeatures = WasmFeatures::WASM2
    .union(WasmFeatures::COMPONENT_MODEL)
    .union(WasmFeatures::FLOATS)
    .union(WasmFeatures::CALL_INDIRECT_OVERLONG)
    .union(WasmFeatures::BULK_MEMORY_OPT)
    .difference(WasmFeatures::GC_TYPES);

fn core(body: &str) -> String {
    format!("(component (core module {body}))")
}

/// `(flag, component WAT using it)`. `None`: no WAT encoding the `wat` crate accepts, so the
/// flag is covered by `effective_features_are_exactly_wasm2_plus_component_model` only.
fn cases() -> Vec<(&'static str, WasmFeatures, Option<String>)> {
    use WasmFeatures as F;
    vec![
        ("THREADS", F::THREADS, Some(core("(memory 1 1 shared)"))),
        (
            "SHARED_EVERYTHING_THREADS",
            F::SHARED_EVERYTHING_THREADS,
            Some(core("(global (shared i32) (i32.const 0))")),
        ),
        ("GC", F::GC, Some(core("(type (struct))"))),
        ("GC_TYPES", F::GC_TYPES, Some(core("(func (param anyref))"))),
        (
            "FUNCTION_REFERENCES",
            F::FUNCTION_REFERENCES,
            Some(core("(type $t (func)) (func (param (ref $t)))")),
        ),
        ("EXCEPTIONS", F::EXCEPTIONS, Some(core("(tag)"))),
        (
            "LEGACY_EXCEPTIONS",
            F::LEGACY_EXCEPTIONS,
            Some(core("(func try catch_all end)")),
        ),
        (
            "STACK_SWITCHING",
            F::STACK_SWITCHING,
            Some(core("(type $f (func)) (type (cont $f))")),
        ),
        ("MEMORY64", F::MEMORY64, Some(core("(memory i64 1)"))),
        (
            "MULTI_MEMORY",
            F::MULTI_MEMORY,
            Some(core("(memory 1) (memory 1)")),
        ),
        ("MEMORY_CONTROL", F::MEMORY_CONTROL, None),
        (
            "TAIL_CALL",
            F::TAIL_CALL,
            Some(core("(func return_call 0)")),
        ),
        (
            "EXTENDED_CONST",
            F::EXTENDED_CONST,
            Some(core("(global i32 (i32.add (i32.const 1) (i32.const 2)))")),
        ),
        (
            "RELAXED_SIMD",
            F::RELAXED_SIMD,
            Some(core(
                "(func (param v128) (result v128) local.get 0 i32x4.relaxed_trunc_f32x4_s)",
            )),
        ),
        (
            "WIDE_ARITHMETIC",
            F::WIDE_ARITHMETIC,
            Some(core(
                "(func (param i64 i64 i64 i64) (result i64 i64) local.get 0 local.get 1 local.get 2 local.get 3 i64.add128)",
            )),
        ),
        (
            "CUSTOM_PAGE_SIZES",
            F::CUSTOM_PAGE_SIZES,
            Some(core("(memory 1 (pagesize 1))")),
        ),
        ("CUSTOM_DESCRIPTORS", F::CUSTOM_DESCRIPTORS, None),
        ("COMPACT_IMPORTS", F::COMPACT_IMPORTS, None),
        (
            "CM_ASYNC",
            F::CM_ASYNC,
            Some("(component (type (future)))".into()),
        ),
        ("CM_ASYNC_STACKFUL", F::CM_ASYNC_STACKFUL, None),
        ("CM_MORE_ASYNC_BUILTINS", F::CM_MORE_ASYNC_BUILTINS, None),
        ("CM_THREADING", F::CM_THREADING, None),
        (
            "CM_ERROR_CONTEXT",
            F::CM_ERROR_CONTEXT,
            Some("(component (type (func (result error-context))))".into()),
        ),
        ("CM_GC", F::CM_GC, None),
        ("CM64", F::CM64, None),
        (
            "CM_MAP",
            F::CM_MAP,
            Some("(component (type (map string u32)))".into()),
        ),
        (
            "CM_FIXED_LENGTH_LISTS",
            F::CM_FIXED_LENGTH_LISTS,
            Some("(component (type (list u32 4)))".into()),
        ),
        ("CM_IMPLEMENTS", F::CM_IMPLEMENTS, None),
        ("CM_CANON_NAMES", F::CM_CANON_NAMES, None),
        ("CM_ACCESSORS", F::CM_ACCESSORS, None),
        (
            "CM_VALUES",
            F::CM_VALUES,
            Some(r#"(component (import "v" (value u32)))"#.into()),
        ),
        ("CM_NESTED_NAMES", F::CM_NESTED_NAMES, None),
        ("CM_FORWARD", F::CM_FORWARD, None),
    ]
}

#[test]
fn table_covers_every_disabled_proposal() {
    let mut all = WasmFeatures::empty();
    for (name, flag, _) in cases() {
        assert_eq!(WasmFeatures::from_name(name), Some(flag), "{name}");
        all |= flag;
    }
    assert_eq!(all, DISABLED_PROPOSALS);
}

#[test]
fn each_expressible_disabled_proposal_is_rejected() {
    let mut failures = Vec::new();
    for (name, flag, wat) in cases() {
        let Some(wat) = wat else { continue };
        let wasm = wat::parse_str(&wat).unwrap_or_else(|e| panic!("{name}: {e}"));
        let err = compile_err(&wasm);
        if !matches!(err, HostError::InvalidComponent) {
            failures.push(format!("{name}: {err:?}"));
        }
        // Control: the WAT is rejected *because of* this flag. Where this wasmtime build
        // supports the flag, enabling it makes the same bytes compile.
        if UNSUPPORTED.contains(flag) {
            continue;
        }
        let mut config = engine_config(&crate::HostConfig::default());
        config.wasm_features(flag, true);
        let control = Engine::new(&config)
            .map_err(|e| format!("{e}"))
            .and_then(|e| {
                wasmtime::component::Component::from_binary(&e, &wasm)
                    .map(drop)
                    .map_err(|e| format!("{e:#}"))
            });
        if let Err(e) = control {
            failures.push(format!("{name} control: {e}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn effective_features_are_exactly_wasm2_plus_component_model() {
    // `Config`'s Debug lists the effective `wasm_<flag>: bool` of every wasmparser flag.
    let debug = format!("{:?}", engine_config(&crate::HostConfig::default()));
    let mut mismatches = Vec::new();
    let mut checked = 0;
    for (name, flag) in WasmFeatures::all().iter_names() {
        checked += 1;
        let on = ALLOWED.contains(flag);
        let field = format!("wasm_{}: {on}", name.to_lowercase());
        if !debug.contains(&field) {
            mismatches.push(field);
        }
    }
    assert!(mismatches.is_empty(), "expected {mismatches:#?}");
    assert!(checked >= 40, "only {checked} flags");
}

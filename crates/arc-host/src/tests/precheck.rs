//! The contract precheck of `CacheModule::compile` (M4/14 E, D55, M3-triage M11): imports and
//! exports are checked on the binary before wasmtime's native compilation, with wasmtime's own
//! validation (same parser, same feature set) deciding first.

use std::hash::{Hash as _, Hasher as _};
use std::sync::atomic::Ordering;

use wasmtime::{Engine, WasmFeatures};

use super::{compile_err, engine, guest, lifted_run};
use crate::engine::{engine_config, engine_features};
use crate::{CacheModule, HostConfig, HostError};

fn compiles(engine: &crate::HostEngine) -> usize {
    engine.compiles.load(Ordering::SeqCst)
}

/// E1: a forbidden import and a bad export set are refused from the binary alone: the
/// engine's compile counter stays at zero. Control: a valid component is compiled once.
#[test]
fn contract_breaches_are_refused_without_compiling() {
    let engine = engine();
    let other = r#"(func (export "other") (result (result (error string)))
        (canon lift (core func $i "run") (memory $mem)))"#;
    let cases: [(&str, Vec<u8>); 5] = [
        ("forbidden-fs guest", guest("forbidden-fs")),
        (
            "forbidden instance import",
            wat::parse_str(r#"(component (import "wasi:random/random@0.2.12" (instance)))"#)
                .unwrap(),
        ),
        (
            "two exports",
            lifted_run("(result (result (error string)))", "(result i32)", other),
        ),
        ("no export", wat::parse_str("(component)").unwrap()),
        (
            "run not a function",
            wat::parse_str(r#"(component (core module $m) (export "run" (core module $m)))"#)
                .unwrap(),
        ),
    ];
    for (what, wasm) in cases {
        match CacheModule::compile(&engine, &wasm) {
            Err(HostError::ForbiddenImport { .. } | HostError::BadExports(_)) => {}
            other => panic!("{what}: expected a contract refusal, got {other:?}"),
        }
        assert_eq!(compiles(&engine), 0, "{what} was compiled before refusal");
    }
    CacheModule::compile(&engine, &guest("echo")).unwrap();
    assert_eq!(compiles(&engine), 1, "control: the counter counts compiles");
}

/// E2: the precheck keeps today's error kinds, order and messages: imports before exports, the
/// first forbidden name in sorted order, the two `BadExports` messages.
#[test]
fn precheck_keeps_error_kinds_and_messages() {
    let both = wat::parse_str(
        r#"(component
            (import "zzz:last/x" (instance))
            (import "aaa:first/x" (instance))
            (import "wasi:io/poll@0.2.12" (instance)))"#,
    )
    .unwrap();
    match compile_err(&both) {
        HostError::ForbiddenImport { name } => assert_eq!(name, "aaa:first/x"),
        e => panic!("expected ForbiddenImport, got {e:?}"),
    }
    match compile_err(&wat::parse_str("(component)").unwrap()) {
        HostError::BadExports(m) => assert_eq!(m, "expected exactly one export `run`, found 0"),
        e => panic!("expected BadExports, got {e:?}"),
    }
    let module_run =
        wat::parse_str(r#"(component (core module $m) (export "run" (core module $m)))"#).unwrap();
    match compile_err(&module_run) {
        HostError::BadExports(m) => {
            assert_eq!(m, "`run` must be `func() -> result<_, string>`");
        }
        e => panic!("expected BadExports, got {e:?}"),
    }
    // A wrong `run` signature passes the precheck and is refused after compiling (as today).
    let engine = engine();
    let wrong = lifted_run("(result (result (error u32)))", "(result i32)", "");
    assert!(matches!(
        CacheModule::compile(&engine, &wrong),
        Err(HostError::BadExports(_))
    ));
    assert_eq!(compiles(&engine), 1);
}

/// E0: bytes wasmtime would reject still give `InvalidComponent` even when they also break the
/// import contract: a type error in a function body, and a proposal the engine has switched off
/// (memory64), each next to a forbidden import. A precheck that skipped validation, or
/// validated with more features than the engine, would answer `ForbiddenImport`.
#[test]
fn invalid_bytes_with_a_forbidden_import_are_invalid() {
    for (what, body) in [
        ("type error", "(core module (func (result i32)))"),
        ("memory64", "(core module (memory i64 1))"),
        ("tail call", "(core module (func $f return_call $f))"),
    ] {
        let wasm = wat::parse_str(format!(
            r#"(component (import "wasi:random/random@0.2.12" (instance)) {body})"#
        ))
        .unwrap();
        let err = compile_err(&wasm);
        assert!(
            matches!(err, HostError::InvalidComponent),
            "{what}: {err:?}"
        );
    }
}

fn hash_of(engine: &Engine) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut h);
    h.finish()
}

/// E0: the precheck validates with exactly the engine's feature set. wasmtime's compatibility
/// hash covers its effective features, so an engine configured with every flag set explicitly
/// to `engine_features()` hashes like the real one; flipping one flag (control) does not.
#[test]
fn precheck_features_are_the_engines() {
    let host = HostConfig::default();
    let real = Engine::new(&engine_config(&host)).unwrap();
    let explicit = |features: WasmFeatures| {
        let mut config = engine_config(&host);
        for flag in WasmFeatures::all().iter() {
            config.wasm_features(flag, features.contains(flag));
        }
        Engine::new(&config).unwrap()
    };
    assert_eq!(hash_of(&real), hash_of(&explicit(engine_features())));
    let fewer = engine_features().difference(WasmFeatures::SIMD);
    assert_ne!(hash_of(&real), hash_of(&explicit(fewer)), "control");
}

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

/// L1 (reviewer-tests): a nested component's own import and export are not the component's;
/// it stays `UncountableComponent` (as before the precheck), not `ForbiddenImport` or
/// `BadExports` answered from the inner names.
#[test]
fn nested_component_imports_and_exports_are_not_counted() {
    let inner = r#"(component $inner
        (import "x" (func $f))
        (export "y" (func $f)))"#;
    let wasm = lifted_run("(result (result (error string)))", "(result i32)", inner);
    match compile_err(&wasm) {
        HostError::UncountableComponent => {}
        e => panic!("expected UncountableComponent, got {e:?}"),
    }
}

/// L2 (reviewer-tests): a `run` function with the wrong signature keeps its own message
/// (checked after compiling).
#[test]
fn wrong_run_signature_keeps_its_message() {
    let wasm = lifted_run("(result (result (error u32)))", "(result i32)", "");
    match compile_err(&wasm) {
        HostError::BadExports(m) => assert_eq!(m, "`run` must be `func() -> result<_, string>`"),
        e => panic!("expected BadExports, got {e:?}"),
    }
}

/// Reads one LEB128 `u32` at `*at`, advancing it.
fn read_leb(bytes: &[u8], at: &mut usize) -> u32 {
    let (mut value, mut shift) = (0u32, 0);
    loop {
        let b = bytes[*at];
        *at += 1;
        value |= u32::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

fn write_leb(out: &mut Vec<u8>, value: usize) {
    let mut value = u32::try_from(value).unwrap();
    loop {
        let b = u8::try_from(value & 0x7f).unwrap();
        value >>= 7;
        if value == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// `wasm` with every top-level (instance) import name re-encoded with the `0x02`
/// discriminator (a name carrying options, here none): only valid with `CM_IMPLEMENTS` or
/// `CM_CANON_NAMES`, both off in the engine.
fn with_optioned_import_names(wasm: &[u8]) -> Vec<u8> {
    const IMPORT_SECTION: u8 = 10;
    let mut out = wasm[..8].to_vec();
    let mut at = 8;
    while at < wasm.len() {
        let id = wasm[at];
        at += 1;
        let size = read_leb(wasm, &mut at) as usize;
        let body = &wasm[at..at + size];
        at += size;
        let mut section = body.to_vec();
        if id == IMPORT_SECTION {
            let mut pos = 0;
            let count = read_leb(body, &mut pos) as usize;
            section.clear();
            write_leb(&mut section, count);
            for _ in 0..count {
                assert_eq!(body[pos], 0x00, "a plain name");
                pos += 1;
                let len = read_leb(body, &mut pos) as usize;
                section.push(0x02);
                write_leb(&mut section, len);
                section.extend_from_slice(&body[pos..pos + len]);
                section.push(0x00); // no options
                pos += len;
                assert_eq!(body[pos], 0x05, "an instance import");
                section.push(body[pos]);
                pos += 1;
                let idx = read_leb(body, &mut pos) as usize;
                write_leb(&mut section, idx);
            }
            assert_eq!(pos, body.len());
        }
        out.push(id);
        write_leb(&mut out, section.len());
        out.extend_from_slice(&section);
    }
    out
}

/// E0 (Codex M5): the precheck parses with the engine's features too, not only validates with
/// them. A forbidden import whose name uses the `0x02` discriminator (an encoding only
/// `CM_IMPLEMENTS`/`CM_CANON_NAMES` admit) is `InvalidComponent`, as wasmtime answers, not
/// `ForbiddenImport`. Controls: the plain encoding is `ForbiddenImport`, and the re-encoded
/// bytes validate when parsed with every feature.
#[test]
fn parser_uses_the_engine_features() {
    let plain =
        wat::parse_str(r#"(component (import "wasi:random/random@0.2.12" (instance)))"#).unwrap();
    assert!(matches!(
        compile_err(&plain),
        HostError::ForbiddenImport { .. }
    ));
    let optioned = with_optioned_import_names(&plain);
    let engine = engine();
    assert!(
        wasmtime::component::Component::from_binary(engine.engine(), &optioned).is_err(),
        "wasmtime must refuse the 0x02 name"
    );
    let mut all = wasmparser::Validator::new_with_features(WasmFeatures::all());
    assert!(
        all.validate_all(&optioned).is_ok(),
        "control: a parser with every feature reads it as a plain name"
    );
    match CacheModule::compile(&engine, &optioned) {
        Err(HostError::InvalidComponent) => {}
        other => panic!("expected InvalidComponent, got {other:?}"),
    }
    assert_eq!(compiles(&engine), 0);
}

/// E0 (Codex M6): an import wasmtime refuses when it translates the component (a top-level
/// component import) stays `InvalidComponent`, not `ForbiddenImport`. Differential against
/// the pinned engine for every top-level import kind: where `Component::from_binary` fails,
/// `compile` answers `InvalidComponent`; where it succeeds, the import is `ForbiddenImport`.
#[test]
fn imports_wasmtime_cannot_translate_are_invalid() {
    let engine = engine();
    for (kind, item) in [
        ("component", "(component)"),
        ("core module", "(core module)"),
        ("func", "(func)"),
        ("instance", "(instance)"),
        ("type", "(type (sub resource))"),
    ] {
        let wasm = wat::parse_str(format!(r#"(component (import "x:y/z" {item}))"#)).unwrap();
        let translates =
            wasmtime::component::Component::from_binary(engine.engine(), &wasm).is_ok();
        match (translates, CacheModule::compile(&engine, &wasm)) {
            (false, Err(HostError::InvalidComponent))
            | (true, Err(HostError::ForbiddenImport { .. })) => {}
            (t, other) => panic!("{kind} (wasmtime translates: {t}): got {other:?}"),
        }
        if kind == "component" {
            assert!(
                !translates,
                "the pinned wasmtime translates a component import"
            );
        }
    }
}

/// A component whose (uninstantiated) core module has one function of `nops` `nop`s, besides
/// a valid `run`: that body is `nops + 2` bytes (locals count, the `nop`s, `end`).
fn with_body_of(nops: usize) -> Vec<u8> {
    let extra = format!("(core module (func {}))", "nop ".repeat(nops));
    lifted_run("(result (result (error string)))", "(result i32)", &extra)
}

/// E4 / triage 6 (security M1): one core function body over
/// `HostConfig::max_function_body_bytes` is refused before Cranelift (the engine's compile
/// counter stays at zero) with `FunctionTooLarge`; a body at the cap compiles. Invalid bytes
/// are still `InvalidComponent` first. The default cap is 1 MiB; zero is refused.
#[test]
fn function_body_over_the_cap_is_refused_without_compiling() {
    assert_eq!(HostConfig::default().max_function_body_bytes, 1 << 20);
    let wasm = with_body_of(200);
    let with_cap = |max_function_body_bytes| {
        crate::HostEngine::new(&HostConfig {
            max_function_body_bytes,
            ..HostConfig::default()
        })
        .unwrap()
    };
    let at_cap = with_cap(202);
    CacheModule::compile(&at_cap, &wasm).unwrap();
    assert_eq!(compiles(&at_cap), 1, "control: compiled");
    let over = with_cap(201);
    match CacheModule::compile(&over, &wasm) {
        Err(HostError::FunctionTooLarge { size, max }) => assert_eq!((size, max), (202, 201)),
        other => panic!("expected FunctionTooLarge, got {other:?}"),
    }
    assert_eq!(compiles(&over), 0, "compiled before the refusal");
    let invalid = wat::parse_str(format!(
        "(component (core module (func (result i32) {})))",
        "nop ".repeat(300)
    ))
    .unwrap();
    assert!(matches!(
        CacheModule::compile(&over, &invalid),
        Err(HostError::InvalidComponent)
    ));
    let zero = HostConfig {
        max_function_body_bytes: 0,
        ..HostConfig::default()
    };
    assert!(matches!(
        zero.validate(),
        Err(HostError::InvalidConfig {
            field: "max_function_body_bytes",
            ..
        })
    ));
}

/// E4 / reviewer-tests L-R2-1: the cap is on the largest body, not the last one parsed (a
/// 202-byte body followed by a 3-byte one is still refused).
#[test]
fn function_body_cap_uses_the_largest_not_the_last_body() {
    let extra = format!("(core module (func {}) (func nop))", "nop ".repeat(200));
    let wasm = lifted_run("(result (result (error string)))", "(result i32)", &extra);
    let engine = crate::HostEngine::new(&HostConfig {
        max_function_body_bytes: 201,
        ..HostConfig::default()
    })
    .unwrap();
    match CacheModule::compile(&engine, &wasm) {
        Err(HostError::FunctionTooLarge { size, max }) => assert_eq!((size, max), (202, 201)),
        other => panic!("expected FunctionTooLarge, got {other:?}"),
    }
    assert_eq!(compiles(&engine), 0, "compiled before the refusal");
}

/// Security round 2 L1 (reviewer-security proof of concept): a component that lifts a core function with
/// one memory and lowers it into another instance with a second memory makes wasmtime 50.0.3
/// generate a two-memory adapter and panic validating it (`translate/adapt.rs`). The precheck
/// refuses such a `canon lower` of a function the component lifts itself as
/// `UncountableComponent` before compiling; control: the same component without the lower
/// passes the precheck and compiles.
#[test]
fn lowering_a_lifted_function_is_refused_before_compiling() {
    let poc = |lower: bool| {
        let fields = (0..20).fold(String::new(), |s, j| s + &format!(r#" (field "x{j}" u8)"#));
        let lowered = if lower {
            r#"(core func $l (canon lower (func $g) (memory (core memory $mi "mem"))))
               (core module $B (import "m" "f" (func (param i32))))
               (core instance $b (instantiate $B (with "m" (instance (export "f" (func $l))))))"#
        } else {
            ""
        };
        wat::parse_str(format!(
            r#"(component
                 (core module $A
                   (memory (export "mem") 1)
                   (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 8)
                   (func (export "run"))
                   (func (export "f") (param i32)))
                 (core instance $a (instantiate $A))
                 (core module $M (memory (export "mem") 1))
                 (core instance $mi (instantiate $M))
                 (func $run (canon lift (core func $a "run")))
                 (type $r (record{fields}))
                 (func $g (param "x" $r)
                   (canon lift (core func $a "f") (memory (core memory $a "mem")) (realloc (core func $a "realloc"))))
                 {lowered}
                 (export "run" (func $run)))"#
        ))
        .unwrap()
    };
    let engine = engine();
    assert!(matches!(
        CacheModule::compile(&engine, &poc(true)),
        Err(HostError::UncountableComponent)
    ));
    assert_eq!(compiles(&engine), 0, "compiled before the refusal");
    let r = CacheModule::compile(&engine, &poc(false));
    assert_eq!(compiles(&engine), 1, "control: compiled ({r:?})");
}

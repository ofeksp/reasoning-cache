//! `Executor::invoke`: load/store/narrate, the written set, limits and the failure policy
//! (§2.1; D11, D12, D27, D29, D31). Every invocation runs through [`checked`], which asserts
//! that the caller's `Context` has the same depth and the same entries in every layer
//! afterwards, on success and on failure.

// `HostConfig` is `#[non_exhaustive]`; the tests set fields on a default one.
#![allow(clippy::field_reassign_with_default)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_core::{Context, ContextConfig, Outputs, Value};
use arc_embed::FakeEmbedder;
use serde_json::json;
use wasmtime::Trap;

use super::{guest, lifted_run};
use crate::imports::{WitError, parse_json};
use crate::{
    CacheModule, ENTRY_FUNCTION, ExecError, Executor, HostConfig, HostEngine, HostError,
    Invocation, NarrationEntry,
};

const DIM: usize = 256;

fn executor_with(config: &HostConfig) -> Executor {
    Executor::new(config).unwrap()
}

fn executor() -> Executor {
    executor_with(&HostConfig::default())
}

fn module(exec: &Executor, package: &str) -> CacheModule {
    CacheModule::compile(exec.engine(), &guest(package)).unwrap()
}

fn outputs(pairs: &[(&str, Value)]) -> Outputs {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn entries(ctx: &Context) -> Vec<(String, Value)> {
    ctx.top()
        .iter()
        .map(|(d, v)| (d.to_owned(), v.clone()))
        .collect()
}

/// A context with two root entries and one outer frame above the root, so an invocation runs
/// two layers deep. Returns the context and the root's entries.
fn two_layer_ctx() -> (Context, arc_core::Frame, Vec<(String, Value)>) {
    let mut ctx = Context::new(
        Arc::new(FakeEmbedder::new(DIM).unwrap()),
        ContextConfig::default(),
    )
    .unwrap();
    ctx.store("the secret in the root layer", json!("s3cret"))
        .unwrap();
    ctx.store("an unrelated root fact", json!(1)).unwrap();
    let root = entries(&ctx);
    let frame = ctx.enter(&outputs(&[("an outer fact", json!(7))])).unwrap();
    (ctx, frame, root)
}

/// Invokes `module` under `description` (or as the entry function) in a two-layer context and
/// asserts that the context's depth and every layer's entries are unchanged afterwards.
fn checked_named(
    exec: &Executor,
    module: &CacheModule,
    payload: &Outputs,
    description: Option<&str>,
) -> Result<Invocation, ExecError> {
    let (mut ctx, frame, root) = two_layer_ctx();
    let depth = ctx.depth();
    let outer = entries(&ctx);

    let result = match description {
        Some(d) => exec.invoke_named(&mut ctx, module, payload, d),
        None => exec.invoke(&mut ctx, module, payload),
    };

    assert_eq!(ctx.depth(), depth, "depth changed ({result:?})");
    assert_eq!(entries(&ctx), outer, "outer layer changed ({result:?})");
    ctx.exit(frame)
        .expect("the outer frame is still on the stack");
    assert_eq!(ctx.depth(), 1);
    assert_eq!(entries(&ctx), root, "root layer changed ({result:?})");
    result
}

fn checked(
    exec: &Executor,
    module: &CacheModule,
    payload: &Outputs,
) -> Result<Invocation, ExecError> {
    checked_named(exec, module, payload, None)
}

fn checked_err(exec: &Executor, module: &CacheModule) -> ExecError {
    match checked(exec, module, &Outputs::new()) {
        Ok(inv) => panic!("expected an error, got {inv:?}"),
        Err(e) => e,
    }
}

fn narration(texts: &[&str]) -> Vec<NarrationEntry> {
    texts
        .iter()
        .map(|t| NarrationEntry {
            depth: 0,
            function: ENTRY_FUNCTION.to_owned(),
            text: (*t).to_owned(),
        })
        .collect()
}

fn texts(inv: &Invocation) -> Vec<&str> {
    inv.narration.iter().map(|n| n.text.as_str()).collect()
}

#[test]
fn invoke_echo() {
    let exec = executor();
    let inv = checked(&exec, &module(&exec, "echo"), &Outputs::new()).unwrap();
    assert_eq!(ENTRY_FUNCTION, "<entry>");
    assert_eq!(inv.narration, narration(&["echo"]));
    assert!(inv.outputs.is_empty(), "{:?}", inv.outputs);
}

#[test]
fn invoke_named_records_the_description() {
    let exec = executor();
    let inv = checked_named(
        &exec,
        &module(&exec, "echo"),
        &Outputs::new(),
        Some("repeat the word echo"),
    )
    .unwrap();
    assert_eq!(
        inv.narration,
        [NarrationEntry {
            depth: 0,
            function: "repeat the word echo".to_owned(),
            text: "echo".to_owned(),
        }]
    );
}

#[test]
fn invoke_sum_returns_only_the_written_set() {
    let exec = executor();
    let payload = outputs(&[
        ("the first number", json!(2)),
        ("the second number", json!(3)),
    ]);
    let inv = checked(&exec, &module(&exec, "sum"), &payload).unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[("the sum of the numbers", json!(5))])
    );
    assert_eq!(inv.narration, narration(&["added the two numbers: 5"]));
}

#[test]
fn invoke_overwrite_input_is_an_output() {
    let exec = executor();
    let payload = outputs(&[("the counter", json!(41)), ("an untouched input", json!(0))]);
    let inv = checked(&exec, &module(&exec, "overwrite-input"), &payload).unwrap();
    assert_eq!(inv.outputs, outputs(&[("the counter", json!(42))]));
}

#[test]
fn invoke_load_below_reads_lower_layers_and_its_stores_are_popped() {
    let exec = executor();
    // `checked` asserts the stores are gone from every layer of `ctx` afterwards.
    let inv = checked(&exec, &module(&exec, "load-below"), &Outputs::new()).unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the copied secret", json!("s3cret")),
            ("a scratch note", json!("scratch")),
        ])
    );
}

#[test]
fn invoke_spin_runs_out_of_fuel() {
    let mut config = HostConfig::default();
    config.fuel_per_invocation = 20_000_000;
    let exec = executor_with(&config);
    assert_eq!(
        checked_err(&exec, &module(&exec, "spin")),
        ExecError::OutOfFuel
    );
}

#[test]
fn invoke_spin_with_high_fuel_times_out() {
    let mut config = HostConfig::default();
    config.fuel_per_invocation = u64::MAX / 2;
    config.guest_time_budget = Duration::from_millis(200);
    let exec = executor_with(&config);
    let started = Instant::now();
    assert_eq!(
        checked_err(&exec, &module(&exec, "spin")),
        ExecError::Timeout
    );
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(200), "{took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
}

#[test]
fn invoke_grow_hits_the_memory_limit() {
    let exec = executor();
    assert!(matches!(
        checked_err(&exec, &module(&exec, "grow")),
        ExecError::ResourceLimit(_)
    ));
}

#[test]
fn invoke_memory_limit_ignores_the_declared_maximum() {
    // The module declares a 4 GiB maximum (65536 pages) and compiles: only `StoreLimits`
    // stops it. Growing to 2 pages works under a 2-page limit, a third page traps.
    let wasm = wat::parse_str(
        r#"(component
            (core module $m
                (memory (export "mem") 1 65536)
                (func (export "run") (result i32)
                    (drop (memory.grow (i32.const 1)))
                    (drop (memory.grow (i32.const 1)))
                    unreachable))
            (core instance $i (instantiate $m))
            (alias core export $i "mem" (core memory $mem))
            (func (export "run") (result (result (error string)))
                (canon lift (core func $i "run") (memory $mem))))"#,
    )
    .unwrap();
    let mut config = HostConfig::default();
    config.max_memory_bytes = 2 * 65536;
    let exec = executor_with(&config);
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert!(matches!(
        checked_err(&exec, &module),
        ExecError::ResourceLimit(_)
    ));
    // Control: with room for three pages the same module reaches its `unreachable`.
    config.max_memory_bytes = 3 * 65536;
    let exec = executor_with(&config);
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert_eq!(
        checked_err(&exec, &module),
        ExecError::Trap(Trap::UnreachableCodeReached.to_string())
    );
}

#[test]
fn invoke_panic_traps() {
    let exec = executor();
    assert!(matches!(
        checked_err(&exec, &module(&exec, "panic")),
        ExecError::Trap(_)
    ));
}

#[test]
fn invoke_unreachable_traps() {
    let exec = executor();
    let module = CacheModule::compile(exec.engine(), &super::good_run_wat()).unwrap();
    assert_eq!(
        checked_err(&exec, &module),
        ExecError::Trap(Trap::UnreachableCodeReached.to_string())
    );
}

#[test]
fn invoke_env_read_traps_in_the_wasi_stub() {
    let exec = executor();
    match checked_err(&exec, &module(&exec, "env-read")) {
        ExecError::Trap(msg) => assert!(msg.contains("wasi:cli/environment@0.2."), "{msg}"),
        e => panic!("expected Trap, got {e:?}"),
    }
}

#[test]
fn instant_guest_is_rejected_before_it_can_run() {
    // Deviation from the spec (which expected a trap): with the pinned toolchain, std's
    // `Instant::now()` also links `wasi:clocks/wall-clock`, so `compile` already refuses the
    // component (D28) and the clock is unreachable at an earlier stage.
    let exec = executor();
    match CacheModule::compile(exec.engine(), &guest("instant")) {
        Err(HostError::ForbiddenImport { name }) => {
            assert_eq!(name, "wasi:clocks/wall-clock@0.2.12");
        }
        other => panic!("expected ForbiddenImport, got {other:?}"),
    }
}

#[test]
fn invoke_monotonic_clock_traps_in_the_wasi_stub() {
    // What `Instant::now()` would reach if std linked only the monotonic clock: a component
    // calling the allow-listed `wasi:clocks/monotonic-clock#now` traps in its stub (D28).
    let wasm = wat::parse_str(
        r#"(component
            (import "wasi:clocks/monotonic-clock@0.2.3"
                (instance $clock (export "now" (func (result u64)))))
            (alias export $clock "now" (func $now))
            (core func $now_lowered (canon lower (func $now)))
            (core module $m
                (import "clock" "now" (func $now (result i64)))
                (memory (export "mem") 1)
                (func (export "run") (result i32) (drop (call $now)) (i32.const 0)))
            (core instance $clock_core (export "now" (func $now_lowered)))
            (core instance $i (instantiate $m (with "clock" (instance $clock_core))))
            (alias core export $i "mem" (core memory $mem))
            (func (export "run") (result (result (error string)))
                (canon lift (core func $i "run") (memory $mem))))"#,
    )
    .unwrap();
    let exec = executor();
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert_eq!(
        checked_err(&exec, &module),
        ExecError::Trap(
            "called the trapped WASI stub wasi:clocks/monotonic-clock@0.2.3#now".to_owned()
        )
    );
}

#[test]
fn invoke_guest_err_is_guest_and_truncated() {
    let exec = executor();
    match checked_err(&exec, &module(&exec, "guest-err")) {
        ExecError::Guest(msg) => {
            assert!(msg.starts_with("guest failure: xxx"), "{}", &msg[..40]);
            assert!(msg.len() <= 64 * 1024, "{}", msg.len());
            assert!(msg.len() > 60 * 1024, "{}", msg.len());
        }
        e => panic!("expected Guest, got {e:?}"),
    }
}

#[test]
fn slow_host_import_does_not_time_the_guest_out() {
    let mut config = HostConfig::default();
    config.guest_time_budget = Duration::from_millis(150);
    let mut exec = executor_with(&config);
    exec.narrate_delay = Duration::from_millis(500);
    let started = Instant::now();
    let inv = checked(&exec, &module(&exec, "echo"), &Outputs::new()).unwrap();
    assert!(started.elapsed() >= Duration::from_millis(500));
    assert_eq!(texts(&inv), ["echo"]);
}

#[test]
fn guest_time_after_a_slow_host_import_still_counts() {
    let mut config = HostConfig::default();
    config.fuel_per_invocation = u64::MAX / 2;
    config.guest_time_budget = Duration::from_millis(150);
    let mut exec = executor_with(&config);
    exec.narrate_delay = Duration::from_millis(500);
    let started = Instant::now();
    assert_eq!(
        checked_err(&exec, &module(&exec, "spin")),
        ExecError::Timeout
    );
    // The 500 ms inside `narrate` did not count, the spinning after it did.
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(650), "{took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
}

#[test]
fn invoke_bad_json_returns_invalid_json_to_the_guest() {
    let exec = executor();
    let inv = checked(&exec, &module(&exec, "bad-json"), &Outputs::new()).unwrap();
    let [text] = texts(&inv)[..] else {
        panic!("{inv:?}")
    };
    assert!(text.starts_with("invalid-json: "), "{text}");
    assert!(
        !text.contains("bad_json_marker"),
        "message quotes the payload: {text}"
    );
    assert!(inv.outputs.is_empty());
}

#[test]
fn invoke_deep_and_big_json_return_limit_to_the_guest() {
    let exec = executor();
    let inv = checked(&exec, &module(&exec, "deep-json"), &Outputs::new()).unwrap();
    assert_eq!(texts(&inv), ["deep: limit", "big: limit"]);
    assert_eq!(inv.outputs, outputs(&[("still running", json!(true))]));
}

#[test]
fn json_limits_are_exact() {
    let config = HostConfig::default();
    let nested = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert!(parse_json(&nested(64), &config).is_ok());
    assert!(matches!(
        parse_json(&nested(65), &config),
        Err(WitError::Limit(_))
    ));
    let objects = format!("{}1{}", r#"{"a":"#.repeat(65), "}".repeat(65));
    assert!(matches!(
        parse_json(&objects, &config),
        Err(WitError::Limit(_))
    ));
    // Brackets inside strings (and escaped quotes) do not count as nesting.
    let in_string = format!(r#"["\"{}"]"#, "[".repeat(100));
    assert_eq!(
        parse_json(&in_string, &config).unwrap(),
        json!([format!("\"{}", "[".repeat(100))])
    );

    let mut small = HostConfig::default();
    small.max_json_bytes = 10;
    assert!(parse_json(r#""12345678""#, &small).is_ok());
    assert!(matches!(
        parse_json(r#""123456789""#, &small),
        Err(WitError::Limit(_))
    ));

    // At the largest allowed depth, serde_json's own limit has not kicked in yet.
    let mut deepest = HostConfig::default();
    deepest.max_json_depth = crate::MAX_JSON_DEPTH_LIMIT;
    assert!(parse_json(&nested(127), &deepest).is_ok());
    assert!(matches!(
        parse_json(&nested(128), &deepest),
        Err(WitError::Limit(_))
    ));

    match parse_json(r#"{"json_marker_aa": tru"#, &config) {
        Err(WitError::InvalidJson(msg)) => assert!(!msg.contains("json_marker"), "{msg}"),
        other => panic!("expected InvalidJson, got {other:?}"),
    }
}

#[test]
fn invoke_narrate_flood_is_bounded_by_entries() {
    let exec = executor();
    let inv = checked(&exec, &module(&exec, "narrate-flood"), &Outputs::new()).unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the long line result", json!("limit")),
            ("the number of accepted lines", json!(4096)),
            ("the refusal", json!("limit")),
        ])
    );
    assert_eq!(inv.narration.len(), 4096);
    assert_eq!(inv.narration[4095].text, "line 4095");
}

#[test]
fn invoke_narrate_flood_is_bounded_by_bytes() {
    let mut config = HostConfig::default();
    config.max_narration_bytes = 100;
    config.max_text_bytes = 1000;
    let exec = executor_with(&config);
    let inv = checked(&exec, &module(&exec, "narrate-flood"), &Outputs::new()).unwrap();
    // "line 0" … "line 9" are 6 bytes (60), "line 10" … "line 14" 7 bytes (95); "line 15"
    // would make 102.
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the long line result", json!("limit")),
            ("the number of accepted lines", json!(15)),
            ("the refusal", json!("limit")),
        ])
    );
    let bytes: usize = inv.narration.iter().map(|n| n.text.len()).sum();
    assert_eq!(bytes, 95);
}

#[test]
fn unsupported_primitives_return_unsupported() {
    let exec = executor();
    for (name, result) in crate::imports::unsupported_results(&exec) {
        match result {
            WitError::Unsupported(msg) => {
                assert_eq!(msg, format!("{name} not available in this host"));
            }
            e => panic!("{name}: expected unsupported, got {e:?}"),
        }
    }
}

#[test]
fn wasi_instance_with_a_module_export_is_an_error_not_a_panic() {
    // `compile` checks import names, not instance contents (D28), so an allowed WASI name
    // may declare a core module; linking it must fail cleanly.
    let wasm = lifted_run(
        "(result (result (error string)))",
        "(result i32)",
        r#"(import "wasi:cli/environment@0.2.0" (instance (export "m" (core module))))"#,
    );
    let exec = executor();
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert!(matches!(
        checked_err(&exec, &module),
        ExecError::Instantiate(_)
    ));
}

#[test]
fn host_import_with_the_wrong_type_fails_to_instantiate() {
    let wasm = lifted_run(
        "(result (result (error string)))",
        "(result i32)",
        r#"(import "arc:cache/host@0.1.0" (instance (export "load" (func (param "q" u32)))))"#,
    );
    let exec = executor();
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert!(matches!(
        checked_err(&exec, &module),
        ExecError::Instantiate(_)
    ));
}

#[test]
fn module_from_another_engine_is_rejected() {
    let exec = executor();
    let other = HostEngine::new(&HostConfig::default()).unwrap();
    let module = CacheModule::compile(&other, &guest("echo")).unwrap();
    assert!(matches!(checked_err(&exec, &module), ExecError::Host(_)));
}

#[test]
fn dropping_the_executor_stops_the_ticker() {
    let exec = executor();
    let alive = exec.ticker_alive();
    assert!(alive.upgrade().is_some(), "ticker should be running");
    drop(exec);
    assert!(
        alive.upgrade().is_none(),
        "ticker thread outlived the executor"
    );
}

#[test]
fn config_defaults_are_the_d29_values() {
    let c = HostConfig::default();
    assert_eq!(c.fuel_per_invocation, 100_000_000);
    assert_eq!(c.epoch_tick, Duration::from_millis(10));
    assert_eq!(c.guest_time_budget, Duration::from_secs(5));
    assert_eq!(c.max_memory_bytes, 64 * 1024 * 1024);
    assert_eq!(c.max_instances, 64);
    assert_eq!(c.max_json_bytes, 1024 * 1024);
    assert_eq!(c.max_json_depth, 64);
    assert_eq!(c.max_text_bytes, 64 * 1024);
    assert_eq!(c.max_narration_entries, 4096);
    assert_eq!(c.max_narration_bytes, 1024 * 1024);
    c.validate().unwrap();
}

#[test]
fn config_validate_rejects_zeros() {
    type Zero = fn(&mut HostConfig);
    let cases: [(&str, Zero); 13] = [
        ("max_component_bytes", |c| c.max_component_bytes = 0),
        ("fuel_per_invocation", |c| c.fuel_per_invocation = 0),
        ("epoch_tick", |c| c.epoch_tick = Duration::ZERO),
        ("guest_time_budget", |c| {
            c.guest_time_budget = Duration::ZERO;
        }),
        ("max_memory_bytes", |c| c.max_memory_bytes = 0),
        ("max_instances", |c| c.max_instances = 0),
        ("max_tables", |c| c.max_tables = 0),
        ("max_table_elements", |c| c.max_table_elements = 0),
        ("max_json_bytes", |c| c.max_json_bytes = 0),
        ("max_json_depth", |c| c.max_json_depth = 0),
        ("max_text_bytes", |c| c.max_text_bytes = 0),
        ("max_narration_entries", |c| c.max_narration_entries = 0),
        ("max_narration_bytes", |c| c.max_narration_bytes = 0),
    ];
    for (name, zero) in cases {
        let mut config = HostConfig::default();
        zero(&mut config);
        match config.validate() {
            Err(HostError::InvalidConfig { field, .. }) => assert_eq!(field, name),
            other => panic!("{name}: expected InvalidConfig, got {other:?}"),
        }
        assert!(Executor::new(&config).is_err(), "{name}");
    }
    let mut config = HostConfig::default();
    config.max_json_depth = 128;
    assert!(matches!(
        config.validate(),
        Err(HostError::InvalidConfig {
            field: "max_json_depth",
            ..
        })
    ));
}

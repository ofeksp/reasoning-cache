//! D29 calibration probes (M3/05b) beside the GSM8K e2e (`tests/e2e_gsm8k.rs`): a full-depth
//! `do` chain and a wide fan-out for the depth and instantiation caps, and `use-primitives`
//! over `FakePrimitives` for the host overhead of the primitive caps. Each prints its
//! [`InvocationStats`] (`--no-capture`); the numbers are in the D29 table.

// `HostConfig` is `#[non_exhaustive]`; the tests set fields on a default one.
#![allow(clippy::field_reassign_with_default)]

use std::sync::Arc;

use arc_core::{Context, ContextConfig, Outputs};
use arc_embed::FakeEmbedder;
use serde_json::json;

use super::invoke::{DIM, executor_with, module, outputs};
use crate::{
    Executor, FakePrimitives, FunctionRegistry, GUEST_INSTANCES, GUEST_MEMORIES, HostConfig,
    Invocation, InvocationStats,
};

fn registry(exec: &Executor, functions: &[(&str, &str)]) -> Arc<FunctionRegistry> {
    let embedder = Arc::new(FakeEmbedder::new(DIM).unwrap());
    let mut registry = FunctionRegistry::new(embedder, exec.config()).unwrap();
    for (description, package) in functions {
        registry
            .register(*description, Arc::new(module(exec, package)))
            .unwrap();
    }
    Arc::new(registry)
}

fn run(
    exec: &Executor,
    registry: &Arc<FunctionRegistry>,
    package: &str,
    payload: &Outputs,
) -> Invocation {
    let embedder = Arc::new(FakeEmbedder::new(DIM).unwrap());
    let mut ctx = Context::new(embedder, ContextConfig::default()).unwrap();
    let inv = exec
        .invoke(&mut ctx, registry, &module(exec, package), payload)
        .unwrap();
    assert_eq!(ctx.depth(), 1);
    inv
}

fn report(what: &str, stats: &InvocationStats) {
    eprintln!("calibration {what}: {stats:?}");
}

#[test]
fn calibration_full_depth_chain() {
    let config = HostConfig::default();
    let exec = executor_with(&config);
    let registry = registry(&exec, &[("recurse into myself", "self-recurse")]);
    let inv = run(&exec, &registry, "self-recurse", &Outputs::new());
    report("full-depth chain", &inv.stats);
    let guests = u32::try_from(config.max_call_depth + 1).unwrap();
    assert_eq!(inv.stats.max_call_depth, config.max_call_depth);
    assert_eq!(inv.stats.instances, GUEST_INSTANCES * guests);
    assert_eq!(inv.stats.memories, GUEST_MEMORIES * guests);
    assert!(inv.stats.total_memory_bytes <= config.max_total_memory_bytes);
}

#[test]
fn calibration_fan_out() {
    // Sequential callees until the host's count check refuses one: the instantiation caps,
    // not the total-memory cap (which would abort), end the fan-out at the defaults.
    let config = HostConfig::default();
    let exec = executor_with(&config);
    let registry = registry(&exec, &[("double the given number", "double")]);
    let inv = run(&exec, &registry, "fanout", &Outputs::new());
    report("fan-out", &inv.stats);
    let footprint = module(&exec, "double").footprint().unwrap();
    let stats = &inv.stats;
    assert!(
        stats.instances + footprint.instances > config.max_instances
            || stats.memories + footprint.memories > config.max_memories
            || stats.tables + footprint.tables > config.max_tables,
        "{stats:?}"
    );
    assert!(stats.total_memory_bytes <= config.max_total_memory_bytes);
}

#[test]
fn calibration_returned_bytes_host_work() {
    // Most of the default `max_returned_bytes` copied out as 900 KB `to-json` reads: the host
    // time a guest can cause through that cap.
    let config = HostConfig::default();
    let exec = executor_with(&config);
    let registry = registry(&exec, &[("run a script", "script")]);
    let callee = json!([{"store": ["big", "x".repeat(900_000)]}]);
    let ops = json!([
        {"do": ["run a script", {"the script": callee}]},
        {"repeat": [60, {"to_json": 0}]},
    ]);
    let inv = run(&exec, &registry, "script", &outputs(&[("the script", ops)]));
    report("returned bytes", &inv.stats);
    assert!(inv.stats.returned_bytes > config.max_returned_bytes * 3 / 4);
}

#[test]
fn calibration_primitive_overhead() {
    // 64 `lm` calls through `FakePrimitives` (instant answers): what the host itself spends per
    // primitive call, excluding the model.
    let config = HostConfig::default();
    let fake = Arc::new(FakePrimitives::new());
    for _ in 0..config.max_primitive_calls {
        fake.push_lm(Ok("an answer".into()));
    }
    let exec = Executor::with_primitives(&config, fake.clone()).unwrap();
    let registry = registry(&exec, &[]);
    let ops = json!([{"repeat": [config.max_primitive_calls, {"lm": "a prompt"}]}]);
    let inv = run(
        &exec,
        &registry,
        "use-primitives",
        &outputs(&[("the script", ops)]),
    );
    report("primitive overhead", &inv.stats);
    assert_eq!(inv.stats.primitive_calls, config.max_primitive_calls);
    assert_eq!(fake.calls().len(), config.max_primitive_calls);
}

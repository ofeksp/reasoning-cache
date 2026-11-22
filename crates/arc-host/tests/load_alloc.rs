//! M4/13 A1 (M1-triage M3): a guest `load` whose hit the returned-bytes budget refuses does no
//! work proportional to the hit's value: the value is not deep-copied. Shown by the host's heap
//! allocations, independently of the host's own counters. One test only: the counting
//! allocator is process-wide, so nothing else may run in this binary at the same time.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::alloc::System;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_core::{Context, ContextConfig, Outputs, Value};
use arc_embed::FakeEmbedder;
use arc_host::{
    BuildOptions, CacheModule, ExecError, Executor, FunctionRegistry, HostConfig, build_guest,
};
use serde_json::json;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

#[path = "../src/tests/fixture_lock.rs"]
#[allow(dead_code)] // only `lock_target` is needed here
mod fixture_lock;

/// Builds `package` into the shared `target/guests` under the unit tests' lock and compiles it.
fn module(exec: &Executor, package: &str) -> CacheModule {
    let root: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = root.join("target/guests");
    let lock = fixture_lock::lock_target(&target);
    let wasm = build_guest(
        &root.join("guests/Cargo.toml"),
        package,
        &target,
        &BuildOptions::default(),
    )
    .unwrap_or_else(|e| panic!("building {package}: {e}"));
    let bytes = std::fs::read(wasm).unwrap();
    drop(lock);
    CacheModule::compile(exec.engine(), &bytes).unwrap()
}

#[test]
fn refused_load_does_not_copy_the_value() {
    // A 16 MiB string in the caller's root layer (trusted, so not charged to any guest budget)
    // and a returned-bytes budget of 4 KiB. `script` loads "the script" (a few bytes, within
    // the budget), then loads the big value, which is refused: its run ends with that refusal.
    // Copying the value before the budget check would allocate at least 16 MiB.
    const BIG: usize = 16 * 1024 * 1024;
    let mut config = HostConfig::default();
    config.max_returned_bytes = 4096;
    let exec = Executor::new(&config).unwrap();
    let embedder = Arc::new(FakeEmbedder::new(256).unwrap());
    let script = module(&exec, "script");
    let registry = Arc::new(FunctionRegistry::new(embedder.clone(), &config).unwrap());
    let mut ctx = Context::new(embedder, ContextConfig::default()).unwrap();
    ctx.store("enormous blob payload", Value::String("x".repeat(BIG)))
        .unwrap();
    let payload: Outputs = [(
        "the script".to_owned(),
        json!([{"load": "enormous blob payload"}]),
    )]
    .into_iter()
    .collect();

    let run = |ctx: &mut Context| {
        let region = Region::new(GLOBAL);
        let result = exec.invoke(ctx, &registry, &script, &payload);
        (region.change().bytes_allocated, result)
    };
    // Warm-up: links the component and fills lazy statics.
    let _ = run(&mut ctx);
    let (allocated, result) = run(&mut ctx);
    match result {
        Err(ExecError::Guest(msg)) => assert_eq!(msg, "op 0: limit"),
        other => panic!("expected the load refused, got {other:?}"),
    }
    eprintln!("allocated during the refused load's invocation: {allocated}");
    assert!(
        allocated < BIG / 4,
        "the invocation allocated {allocated} bytes for a refused {BIG}-byte value"
    );
}

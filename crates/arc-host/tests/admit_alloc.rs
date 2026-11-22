//! M4/13 D1 (review round 1, from reviewer-tests on PR #96): the entry-payload size check does
//! not serialise an oversized payload whole, and a wide payload is refused before its elements
//! are queued. Shown by heap allocations. One test only: the counting allocator is
//! process-wide.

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

fn one(key: &str, value: Value) -> Outputs {
    [(key.to_owned(), value)].into_iter().collect()
}

#[test]
fn refused_entry_payload_is_not_serialised_whole() {
    const BIG: usize = 64 * 1024 * 1024;
    let mut config = HostConfig::default();
    config.max_json_bytes = 4096;
    let exec = Executor::new(&config).unwrap();
    let embedder = Arc::new(FakeEmbedder::new(64).unwrap());
    let echo = module(&exec, "echo");
    let registry = Arc::new(FunctionRegistry::new(embedder.clone(), &config).unwrap());
    let mut ctx = Context::new(embedder, ContextConfig::default()).unwrap();
    // Warm-up: links the component.
    exec.invoke(&mut ctx, &registry, &echo, &Outputs::new())
        .unwrap();

    let cases = [
        ("a 64 MiB string", one("k", Value::String("x".repeat(BIG)))),
        // Over the room by its minimum length only once escaped: the counting check.
        ("escapes", one("k", Value::String("\"".repeat(3000)))),
        (
            "1M values",
            one("k", Value::Array(vec![Value::Null; 1 << 20])),
        ),
    ];
    for (what, payload) in cases {
        let region = Region::new(GLOBAL);
        let result = exec.invoke(&mut ctx, &registry, &echo, &payload);
        let allocated = region.change().bytes_allocated;
        assert!(
            matches!(
                result,
                Err(ExecError::EntryPayload {
                    limit: "max_json_bytes",
                    ..
                })
            ),
            "{what}: {result:?}"
        );
        eprintln!("{what}: allocated {allocated} during the refused invoke");
        assert!(allocated < 64 * 1024, "{what}: allocated {allocated}");
    }
}

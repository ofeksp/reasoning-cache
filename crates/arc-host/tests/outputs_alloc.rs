//! M3/05b (handoff M3-05a Next §1.2): a `do` callee's written set is not serialised when its
//! `outputs` handle is created, shown by the host's heap allocations, independently of the
//! host's own counters. One test only: the counting allocator is process-wide, so nothing
//! else may run in this binary at the same time.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::alloc::System;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_core::{Context, ContextConfig, Outputs, Value};
use arc_embed::FakeEmbedder;
use arc_host::{
    BuildOptions, CacheModule, Executor, FunctionRegistry, HostConfig, Invocation, build_guest,
};
use serde_json::json;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// Builds `package` into the shared `target/guests` and compiles it. Holds the lock that the
/// unit tests' fixture helper (`src/tests/fixture.rs`) uses for that directory while cargo runs
/// and the `.wasm` is read, so this build never races a unit test reading a fixture.
fn module(exec: &Executor, package: &str) -> CacheModule {
    let root: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = root.join("target/guests");
    std::fs::create_dir_all(target.join(".arc-fixture")).unwrap();
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(target.join(".arc-fixture/lock"))
        .unwrap();
    lock.lock().unwrap();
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

fn payload(pairs: &[(&str, Value)]) -> Outputs {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

#[test]
fn callee_written_set_is_not_serialised_when_the_handle_is_created() {
    // `host-flood` in "bytes" mode writes about 3 MiB (three 1 MiB values). Run once as the
    // entry function and once as a `do` callee of `script`, whose only op is that `do`: the
    // difference in host allocations is the `do` itself plus `script`'s tiny own work.
    // Serialising the written set when the handle is created would add at least 6 MiB (each
    // value as text, plus the whole set as one object).
    let config = HostConfig::default();
    let exec = Executor::new(&config).unwrap();
    let embedder = Arc::new(FakeEmbedder::new(256).unwrap());
    let flood = Arc::new(module(&exec, "host-flood"));
    let script = module(&exec, "script");
    let mut registry = FunctionRegistry::new(embedder.clone(), &config).unwrap();
    registry
        .register("flood the host", Arc::clone(&flood))
        .unwrap();
    let registry = Arc::new(registry);
    let mode = payload(&[("the flood mode", json!("bytes"))]);
    let ops = json!([{"do": ["flood the host", {"the flood mode": "bytes"}]}]);
    let via_do = payload(&[("the script", ops)]);

    let run = |module: &CacheModule, payload: &Outputs| -> (usize, Invocation) {
        let mut ctx = Context::new(embedder.clone(), ContextConfig::default()).unwrap();
        let region = Region::new(GLOBAL);
        let inv = exec.invoke(&mut ctx, &registry, module, payload).unwrap();
        (region.change().bytes_allocated, inv)
    };
    // Warm-up: links both components and fills lazy statics.
    run(&flood, &mode);
    run(&script, &via_do);

    let (alone, inv) = run(&flood, &mode);
    assert_eq!(
        inv.outputs.len(),
        3,
        "the written set is three 1 MiB values"
    );
    let (nested, inv) = run(&script, &via_do);
    assert_eq!(inv.stats.peak_outputs_handles, 1);
    let extra = nested.saturating_sub(alone);
    eprintln!("allocated: alone {alone}, via do {nested}, extra {extra}");
    assert!(
        extra < 2 * 1024 * 1024,
        "the do added {extra} bytes of host allocations (alone {alone}, via do {nested})"
    );
}

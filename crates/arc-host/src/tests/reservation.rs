//! Address-space reservation of linear memories (M3/06, handoff M3-05b Next §1.1; D29).

// `HostConfig` is `#[non_exhaustive]`; the tests set fields on a default one.
#![allow(clippy::field_reassign_with_default)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use arc_core::{Context, ContextConfig, Outputs};
use arc_embed::FakeEmbedder;

use super::invoke::{DIM, executor_with, module};
use crate::engine::engine_config;
use crate::{ExecError, FunctionRegistry, HostConfig, MEMORY_GUARD_BYTES};

/// Virtual size of this process in KiB: on Linux `VmSize` from `/proc/self/status` (no `ps`
/// needed, M3-triage m6), elsewhere `/bin/ps -o vsz=`. Panics if it cannot measure, so the test
/// using it fails instead of passing unmeasured.
fn vsz_kib() -> u64 {
    if cfg!(target_os = "linux") {
        return proc_vm_size_kib(&std::fs::read_to_string("/proc/self/status").unwrap())
            .expect("no VmSize in /proc/self/status");
    }
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "vsz=", "-p", &std::process::id().to_string()])
        .output()
        .expect("cannot run /bin/ps to measure the virtual size");
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .expect("unexpected /bin/ps output")
}

/// The `VmSize:` value (KiB) of a `/proc/<pid>/status` text.
fn proc_vm_size_kib(status: &str) -> Option<u64> {
    let line = status.lines().find_map(|l| l.strip_prefix("VmSize:"))?;
    line.trim().strip_suffix("kB")?.trim().parse().ok()
}

/// The Linux measuring path parses `VmSize` (in KiB) and nothing else, so it is exercised on
/// every platform; on Linux it also reads this process's real status.
#[test]
fn proc_status_vm_size_is_parsed() {
    let status = "Name:\tarc\nVmPeak:\t 9999 kB\nVmSize:\t  123456 kB\nVmRSS:\t 42 kB\n";
    assert_eq!(proc_vm_size_kib(status), Some(123_456));
    assert_eq!(proc_vm_size_kib("VmRSS:\t42 kB\n"), None);
    if cfg!(target_os = "linux") {
        assert!(vsz_kib() > 0);
    }
}

/// Runs the default-config fan-out (the entry function plus `max_memories - 1` callees, all
/// alive until the invocation ends) and returns (baseline, peak) virtual size in KiB.
fn fan_out_vsz() -> (u64, u64) {
    let config = HostConfig::default();
    let exec = executor_with(&config);
    let embedder = Arc::new(FakeEmbedder::new(DIM).unwrap());
    let mut registry = FunctionRegistry::new(embedder.clone(), exec.config()).unwrap();
    registry
        .register("double the given number", Arc::new(module(&exec, "double")))
        .unwrap();
    let fanout = module(&exec, "fanout");
    let mut ctx = Context::new(embedder, ContextConfig::default()).unwrap();
    let baseline = vsz_kib();
    let peak = Arc::new(AtomicU64::new(baseline));
    let done = Arc::new(AtomicBool::new(false));
    let sampler = {
        let (peak, done) = (peak.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                peak.fetch_max(vsz_kib(), Ordering::SeqCst);
            }
        })
    };
    let inv = exec
        .invoke(&mut ctx, &Arc::new(registry), &fanout, &Outputs::new())
        .unwrap();
    done.store(true, Ordering::SeqCst);
    sampler.join().unwrap();
    assert!(inv.stats.memories >= 100, "{:?}", inv.stats);
    (baseline, peak.load(Ordering::SeqCst))
}

#[test]
fn reservation_engine_config_follows_max_memory_bytes() {
    // `Config`'s Debug lists the tunables that were set.
    for max in [64 * 1024 * 1024, 3 * 1024 * 1024] {
        let mut config = HostConfig::default();
        config.max_memory_bytes = max;
        let debug = format!("{:?}", engine_config(&config));
        for field in [
            format!("memory_reservation: {max},"),
            format!("memory_guard_size: {MEMORY_GUARD_BYTES},"),
            "memory_reservation_for_growth: 0,".to_owned(),
        ] {
            assert!(debug.contains(&field), "{field} not in {debug}");
        }
    }
}

#[test]
fn reservation_fan_out_address_space_is_bounded() {
    // Measured (D29, macOS arm64): about 500 GiB of growth before M3/06, 8 GiB after. The
    // bound allows other tests in the same process (plain `cargo test`) and still fails at
    // wasmtime's default 4 GiB + 32 MiB per memory. It never skips (M3-triage m6): a platform
    // where `vsz_kib` cannot measure fails here.
    let (baseline, peak) = fan_out_vsz();
    let growth_mib = peak.saturating_sub(baseline) / 1024;
    eprintln!("fan-out vsz: baseline {baseline} KiB, peak {peak} KiB, growth {growth_mib} MiB");
    // The fan-out keeps ~128 memories of 64 MiB reserved until it ends: measuring less than
    // 1 GiB means the sampler saw nothing, which must fail, not pass.
    assert!(growth_mib >= 1024, "measured only {growth_mib} MiB");
    assert!(growth_mib < 64 * 1024, "{growth_mib} MiB");
}

#[test]
fn reservation_memory_cap_still_enforced() {
    // A smaller reservation does not loosen the per-memory cap: the `grow` guest still stops
    // at `max_memory_bytes` (the memory-limit tests in `invoke` cover the default).
    let mut config = HostConfig::default();
    config.max_memory_bytes = 4 * 1024 * 1024;
    let exec = executor_with(&config);
    let embedder = Arc::new(FakeEmbedder::new(DIM).unwrap());
    let registry = Arc::new(FunctionRegistry::new(embedder.clone(), exec.config()).unwrap());
    let mut ctx = Context::new(embedder, ContextConfig::default()).unwrap();
    let err = exec
        .invoke(&mut ctx, &registry, &module(&exec, "grow"), &Outputs::new())
        .unwrap_err();
    assert!(matches!(err, ExecError::ResourceLimit(_)), "{err:?}");
}

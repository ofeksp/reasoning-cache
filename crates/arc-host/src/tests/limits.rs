//! Build limits added by D40: the RSS watchdog over the build's process group and
//! `RLIMIT_FSIZE`, on Linux and macOS. The processes here are this test binary re-run as a
//! memory hog (`rss_hog_child`) and `/bin/dd`.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use super::function::config;
use crate::function_build::build_function_with;
use crate::guest_build::run_group;
use crate::{BuildOptions, FunctionBuildConfig, HostError, SourceGate};

const MIB: u64 = 1 << 20;

/// Runs only as a child of the watchdog tests: allocates `ARC_HOST_RSS_HOG_MIB` MiB in steps of
/// `ARC_HOST_RSS_HOG_STEP_MIB` (default 4) every `ARC_HOST_RSS_HOG_STEP_MS` ms (default 10),
/// touching every page, after starting a grandchild hog of `ARC_HOST_RSS_HOG_SPAWN_MIB` MiB if
/// set (with this process's arguments, so a test's tag reaches it too); then holds it
/// `ARC_HOST_RSS_HOG_HOLD_MS` ms and exits 0.
#[test]
fn rss_hog_child() {
    let Some(mib) = std::env::var("ARC_HOST_RSS_HOG_MIB").ok() else {
        return;
    };
    let num = |k: &str, d: u64| std::env::var(k).map_or(d, |v| v.parse().unwrap());
    let grandchild = std::env::var("ARC_HOST_RSS_HOG_SPAWN_MIB").ok().map(|m| {
        Command::new(std::env::current_exe().unwrap())
            .args(std::env::args_os().skip(1))
            .env("ARC_HOST_RSS_HOG_MIB", m)
            .env_remove("ARC_HOST_RSS_HOG_SPAWN_MIB")
            .spawn()
            .unwrap()
    });
    let (step, pause) = (
        num("ARC_HOST_RSS_HOG_STEP_MIB", 4),
        num("ARC_HOST_RSS_HOG_STEP_MS", 10),
    );
    let mut held: Vec<Vec<u8>> = Vec::new();
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    for _ in 0..mib.parse::<u64>().unwrap() / step {
        // Pseudo-random bytes, so the memory compressor (macOS) or zswap/KSM (Linux) cannot
        // shrink the pages out of the RSS.
        let mut chunk = vec![0u8; usize::try_from(step * MIB).unwrap()];
        for word in chunk.chunks_mut(8) {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            word.copy_from_slice(&seed.to_le_bytes()[..word.len()]);
        }
        held.push(chunk);
        std::thread::sleep(Duration::from_millis(pause));
    }
    std::thread::sleep(Duration::from_millis(num(
        "ARC_HOST_RSS_HOG_HOLD_MS",
        30_000,
    )));
    std::hint::black_box(&held);
    if let Some(mut g) = grandchild {
        g.wait().unwrap();
    }
}

/// A hog command; `tag` makes its command line unique for `pgrep`.
fn hog(tag: &str, vars: &[(&str, String)]) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "tests::limits::rss_hog_child",
        "--exact",
        "--nocapture",
        tag,
    ]);
    for (k, v) in vars {
        cmd.env(k, v);
    }
    cmd
}

fn tag(name: &str) -> String {
    format!("arc-hog-{name}-{}", std::process::id())
}

/// Kills every process tagged with its tag when dropped, so a failing test leaves no hog
/// behind for the next tests.
struct Reap(String);

impl Drop for Reap {
    fn drop(&mut self) {
        let _ = Command::new("pkill").args(["-9", "-f", &self.0]).status();
    }
}

fn options(max_rss: Option<u64>, interval_ms: u64) -> BuildOptions {
    BuildOptions {
        timeout: Duration::from_secs(20),
        max_rss_bytes: max_rss,
        rss_poll_interval: Duration::from_millis(interval_ms),
        ..BuildOptions::default()
    }
}

/// Whether a process with `tag` in its command line is still alive (after a short grace).
fn alive(tag: &str) -> bool {
    std::thread::sleep(Duration::from_millis(300));
    let out = Command::new("pgrep").args(["-f", tag]).output().unwrap();
    let alive = !out.stdout.is_empty();
    let _ = Command::new("pkill").args(["-9", "-f", tag]).status();
    alive
}

fn expect_killed(result: Result<crate::guest_build::GroupRun, HostError>, max: u64) {
    match result {
        Err(HostError::BuildMemoryExceeded {
            rss,
            max: m,
            group_killed,
        }) => {
            assert_eq!(m, max);
            assert!(rss > max, "{rss} <= {max}");
            assert!(group_killed);
        }
        Err(e) => panic!("expected BuildMemoryExceeded, got {e:?}"),
        Ok(run) => panic!("expected BuildMemoryExceeded, got {}", run.status),
    }
}

/// A child growing past the cap is killed and the typed error names the cap, well before the
/// timeout.
#[test]
fn watchdog_kills_a_growing_child() {
    let _heavy = super::heavy_lock();
    let t = tag("child");
    let _reap = Reap(t.clone());
    let start = Instant::now();
    let result = run_group(
        hog(&t, &[("ARC_HOST_RSS_HOG_MIB", "512".into())]),
        &options(Some(64 * MIB), 50),
    );
    let elapsed = start.elapsed();
    let alive = alive(&t);
    expect_killed(result, 64 * MIB);
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    assert!(!alive, "the hog survived");
}

/// A slow-growing child (1 MiB every 20 ms) is caught too; the interval is configurable.
#[test]
fn watchdog_catches_a_slow_grower() {
    let _heavy = super::heavy_lock();
    let t = tag("slow");
    let _reap = Reap(t.clone());
    let start = Instant::now();
    let result = run_group(
        hog(
            &t,
            &[
                ("ARC_HOST_RSS_HOG_MIB", "400".into()),
                ("ARC_HOST_RSS_HOG_STEP_MIB", "1".into()),
                ("ARC_HOST_RSS_HOG_STEP_MS", "20".into()),
            ],
        ),
        &options(Some(48 * MIB), 300),
    );
    let elapsed = start.elapsed();
    let alive = alive(&t);
    expect_killed(result, 48 * MIB);
    assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    assert!(!alive, "the hog survived");
}

/// The group's memory is summed: a child and a grandchild, each under the cap on its own, are
/// killed together once their sum passes it, and the kill takes the grandchild too (it carries
/// the tag, so `alive` sees it).
#[test]
fn watchdog_sums_the_group_including_grandchildren() {
    let _heavy = super::heavy_lock();
    let t = tag("grand");
    let _reap = Reap(t.clone());
    let result = run_group(
        hog(
            &t,
            &[
                ("ARC_HOST_RSS_HOG_MIB", "64".into()),
                ("ARC_HOST_RSS_HOG_SPAWN_MIB", "64".into()),
            ],
        ),
        &options(Some(112 * MIB), 50),
    );
    let alive = alive(&t);
    expect_killed(result, 112 * MIB);
    assert!(!alive, "a hog survived");
    // Control: one hog of the same size alone stays under the cap.
    let t = tag("grand-control");
    let _reap = Reap(t.clone());
    let run = run_group(
        hog(
            &t,
            &[
                ("ARC_HOST_RSS_HOG_MIB", "64".into()),
                ("ARC_HOST_RSS_HOG_HOLD_MS", "1000".into()),
            ],
        ),
        &options(Some(112 * MIB), 50),
    )
    .unwrap();
    assert!(run.status.success());
}

/// The poll interval is honoured: with a 60 s interval the watchdog measures once, at the
/// start, so a hog that passes the cap right after runs to its end.
#[test]
fn watchdog_interval_is_honoured() {
    let _heavy = super::heavy_lock();
    let t = tag("interval");
    let _reap = Reap(t.clone());
    let mut options = options(Some(64 * MIB), 60_000);
    options.timeout = Duration::from_secs(60);
    let run = run_group(
        hog(
            &t,
            &[
                ("ARC_HOST_RSS_HOG_MIB", "128".into()),
                ("ARC_HOST_RSS_HOG_STEP_MS", "5".into()),
                ("ARC_HOST_RSS_HOG_HOLD_MS", "1500".into()),
            ],
        ),
        &options,
    )
    .unwrap_or_else(|e| panic!("measured more than once: {e}"));
    assert!(run.status.success());
}

/// A zero poll interval or a timeout that overflows the clock is a typed error before anything
/// starts (no busy `ps` loop, no panic); an interval longer than the timeout is clamped to it.
#[test]
fn watchdog_rejects_bad_intervals() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("RAN");
    let touch = || {
        let mut cmd = Command::new("/usr/bin/touch");
        cmd.arg(&marker);
        cmd
    };
    let mut o = options(Some(MIB), 0);
    o.timeout = Duration::from_secs(1);
    match run_group(touch(), &o) {
        Err(HostError::InvalidConfig { field, .. }) => {
            assert_eq!(field, "BuildOptions::rss_poll_interval");
        }
        other => panic!("expected InvalidConfig, got {other:?}"),
    }
    let mut o = options(None, 0);
    o.timeout = Duration::MAX;
    match run_group(touch(), &o) {
        Err(HostError::InvalidConfig { field, .. }) => assert_eq!(field, "BuildOptions::timeout"),
        other => panic!("expected InvalidConfig, got {other:?}"),
    }
    assert!(!marker.exists());
    // Control: without the watchdog the interval is not used.
    run_group(touch(), &options(None, 0)).unwrap();
    assert!(marker.exists());
    // Longer than the timeout (even `Duration::MAX`): clamped, the run goes ahead.
    for interval in [Duration::from_secs(30), Duration::MAX] {
        let mut o = options(Some(512 * MIB), 0);
        o.rss_poll_interval = interval;
        let run = run_group(touch(), &o).unwrap_or_else(|e| panic!("{interval:?}: {e}"));
        assert!(run.status.success());
    }
}

/// A 1 ms timeout with the default poll interval (200 ms) is a timeout, not a config error
/// (`arc-build` relies on this to report a build timeout as feedback).
#[test]
fn tiny_timeout_with_default_interval_times_out() {
    let mut o = options(Some(512 * MIB), 0);
    o.rss_poll_interval = BuildOptions::default().rss_poll_interval;
    o.timeout = Duration::from_millis(1);
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("5");
    match run_group(cmd, &o) {
        Err(HostError::BuildTimeout { after, .. }) => assert_eq!(after, o.timeout),
        other => panic!("expected BuildTimeout, got {other:?}"),
    }
}

/// A group member that outlives the leader (and holds its pipes) is killed when the leader
/// exits, so collecting the output does not wait for it.
#[test]
fn lingering_group_member_is_killed_after_exit() {
    let t = tag("linger");
    let _reap = Reap(t.clone());
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "sleep 30 & exit 0", &t]);
    let start = Instant::now();
    let run = run_group(cmd, &options(None, 200)).unwrap();
    assert!(run.status.success());
    let took = start.elapsed();
    assert!(
        took < Duration::from_secs(10),
        "waited for the lingering member: {took:?}"
    );
}

/// Under the cap, or with the watchdog off, the process runs to its end.
#[test]
fn watchdog_leaves_small_or_unwatched_builds_alone() {
    let _heavy = super::heavy_lock();
    for (max, mib) in [(Some(512 * MIB), "64"), (None, "256")] {
        let run = run_group(
            hog(
                &tag("small"),
                &[
                    ("ARC_HOST_RSS_HOG_MIB", mib.into()),
                    ("ARC_HOST_RSS_HOG_HOLD_MS", "1000".into()),
                ],
            ),
            &options(max, 50),
        )
        .unwrap_or_else(|e| panic!("{max:?}: {e}"));
        assert!(run.status.success(), "{max:?}");
    }
}

/// `dd` writing `bytes` bytes to `file` under `RLIMIT_FSIZE` `cap`; whether it succeeded.
fn write_under_cap(file: &Path, bytes: u64, cap: u64) -> bool {
    let mut cmd = Command::new("/bin/dd");
    cmd.arg("if=/dev/zero")
        .arg(format!("of={}", file.display()))
        .args(["bs=1", &format!("count={bytes}")]);
    let options = BuildOptions {
        file_size_bytes: Some(cap),
        ..BuildOptions::default()
    };
    run_group(cmd, &options).unwrap().status.success()
}

/// `RLIMIT_FSIZE` at the boundary: exactly the cap is written, one byte more stops the writer
/// with the file at the cap. A cap that is not a whole number of shell blocks rounds down,
/// never up. (`ulimit -f` counts 1024-byte blocks in macOS `/bin/sh` and 512-byte blocks in
/// dash.)
#[test]
fn file_size_limit_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("out");
    assert!(
        write_under_cap(&f, 8192, 8192),
        "writing exactly the cap failed"
    );
    assert_eq!(std::fs::metadata(&f).unwrap().len(), 8192);
    assert!(
        !write_under_cap(&f, 8193, 8192),
        "writing past the cap succeeded"
    );
    assert_eq!(std::fs::metadata(&f).unwrap().len(), 8192);
    assert!(!write_under_cap(&f, 5001, 5000));
    assert!(std::fs::metadata(&f).unwrap().len() <= 5000);
    // Without the limit the same write succeeds.
    let mut cmd = Command::new("/bin/dd");
    cmd.arg("if=/dev/zero")
        .arg(format!("of={}", f.display()))
        .args(["bs=1", "count=9000"]);
    assert!(
        run_group(cmd, &BuildOptions::default())
            .unwrap()
            .status
            .success()
    );
}

/// A real build whose compiler writes a file past `RLIMIT_FSIZE` (a dependency's rlib, or the
/// 64 MiB static if they are built) fails: a process that keeps `SIGXFSZ`'s default action
/// dies by it (cargo reports signal 25 on Linux and macOS); one that ignores it (rustc's LLVM)
/// gets `EFBIG` and reports "File too large".
#[test]
fn file_size_limit_stops_a_real_build() {
    let _heavy = super::heavy_lock();
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let mut config = config(&cache);
    config.build.file_size_bytes = Some(8 * MIB);
    let source = "static BIG: [u8; 1 << 26] = [7u8; 1 << 26];\n\n\
        pub fn run() -> Result<(), String> {\n    \
        arc_guest::narrate(&format!(\"{}\", BIG[1])).map_err(|e| e.to_string())\n}\n";
    match build_function_with(
        source,
        &SourceGate::default(),
        &cache,
        &config,
        &crate::function_build::CargoBuilder,
    ) {
        Err(HostError::GuestBuild(log)) => assert!(
            log.contains("(signal: 25") || log.contains("File too large"),
            "{log}"
        ),
        other => panic!("expected GuestBuild (SIGXFSZ), got {other:?}"),
    }
}

/// The defaults of `FunctionBuildConfig::new` turn the watchdog and `RLIMIT_FSIZE` on.
#[test]
fn function_build_defaults_enable_the_new_limits() {
    let config = FunctionBuildConfig::new(Path::new("/c"));
    assert_eq!(config.build.max_rss_bytes, Some(4 << 30));
    assert_eq!(config.build.file_size_bytes, Some(512 * MIB));
    assert_eq!(config.build.rss_poll_interval, Duration::from_millis(200));
    assert!(config.target_per_source);
    // `build_guest`'s defaults stay as they were.
    let plain = BuildOptions::default();
    assert_eq!((plain.max_rss_bytes, plain.file_size_bytes), (None, None));
}

/// The two RSS sources are parsed on every platform (the reading itself is per platform).
#[test]
fn rss_sources_parse() {
    use crate::rss::{parse_stat, sum_ps};
    // `comm` may contain spaces and parentheses; pgrp is field 5, rss field 24.
    // ppid 1, pgrp 777, session 888, tty 0, tpgid 999.
    let stat = "4242 (a (b) c) S 1 777 888 0 999 4194560 100 0 0 0 1 2 0 0 20 0 1 0 5 123456 \
                2500 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0";
    assert_eq!(parse_stat(stat), Some((777, 2500)));
    assert_eq!(parse_stat("1 (x) S"), None);
    let ps = "  777  1000\n  778  5000\n777 24\n garbage\n";
    assert_eq!(sum_ps(ps, 777), 1024 * 1024);
    assert_eq!(sum_ps(ps, 1), 0);
}

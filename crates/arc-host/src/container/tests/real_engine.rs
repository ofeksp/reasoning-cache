//! Real-engine tests (M5/02, spec "Tests to add first", last item): run locally only, with
//! docker or podman and the image from `scripts/container-image`:
//! `cargo test -p arc-host --all-features --lib container::tests::real_engine -- --ignored
//! --nocapture`. Every runtime command they run themselves must succeed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_core::{Context, ContextConfig, Outputs};
use arc_embed::{Embedder, FakeEmbedder};
use serde_json::json;

use super::*;
use crate::{CacheModule, Executor, HostConfig};

const IGNORE: &str = "container: needs docker or podman and the image from scripts/container-image";

fn real_env(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

fn real_build(cfg: FunctionBuildConfig) -> FunctionBuildConfig {
    let build = ContainerBuild::check(&real_env, &cfg, &ContainerJobs::default())
        .unwrap_or_else(|e| panic!("{e}"));
    cfg.with_container(build)
}

/// Runs the runtime with `args` (the build's own environment) and requires success.
fn runtime(build: &ContainerBuild, args: &[&str]) -> String {
    let out = Command::new(&build.inner.runtime.path)
        .args(args)
        .env_clear()
        .envs(build.inner.env.iter().map(|(k, v)| (k, v)))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Whether a container named `job` exists (exited or running).
fn exists(build: &ContainerBuild, job: &str) -> bool {
    let all = runtime(build, &["ps", "--all", "--format", "{{.Names}}"]);
    all.lines().any(|n| n.trim_start_matches('/') == job)
}

/// Starts a build container for `source` by hand (the build's own argv and environment) and
/// returns the CLI process (stdin open) and its job identity.
fn start(
    build: &ContainerBuild,
    cfg: &FunctionBuildConfig,
    source: &str,
) -> (std::process::Child, String) {
    let limits = Limits::of(cfg).unwrap();
    let job = format!("arc-build-test{}", std::process::id());
    let call = build.run_call(
        &job,
        &limits,
        &["build", "1048576", &limits.as_kib().to_string()],
    );
    let mut child = Command::new(&call.program)
        .args(&call.args)
        .env_clear()
        .envs(call.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let frame = format!("ARC-SOURCE {}\n{source}", source.len());
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), frame.as_bytes()).unwrap();
    (child, job)
}

fn running(build: &ContainerBuild, job: &str) -> bool {
    exists(build, job)
        && runtime(
            build,
            &[
                "container",
                "inspect",
                "--format",
                "{{.State.Running}}",
                job,
            ],
        ) == "true"
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < limit, "not within {limit:?}");
        std::thread::sleep(Duration::from_millis(500));
    }
    start.elapsed()
}

#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_builds_the_gsm8k_fixture_dispatches_it_and_gets_the_answer() {
    let _ = IGNORE;
    let (_dir, path) = private_dir();
    let cfg = real_build(config(&path.join("cache")));
    let config = HostConfig::default();
    let exec = Executor::new(&config).unwrap();
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(256).unwrap());
    let mut registry = config.function_registry(Arc::clone(&embedder)).unwrap();
    let start = Instant::now();
    for (description, file) in [
        (
            "compute the total picked when the afternoon amount is a fraction of the morning amount",
            "gsm8k/entry.rs",
        ),
        ("multiply a quantity by a fraction", "gsm8k/multiply.rs"),
        ("add two quantities", "gsm8k/add.rs"),
    ] {
        let source = crate::source_gate::tests::ACCEPTED_FIXTURES
            .iter()
            .find(|(f, _)| *f == file)
            .unwrap()
            .1;
        let built = build_component(source, &SourceGate::default(), &path.join("cache"), &cfg)
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let module = CacheModule::compile(exec.engine(), &built.bytes).unwrap();
        registry.register(description, Arc::new(module)).unwrap();
    }
    eprintln!(
        "cold container builds of the three GSM8K functions: {:?}",
        start.elapsed()
    );
    let mut ctx = Context::new(Arc::clone(&embedder), ContextConfig::default()).unwrap();
    let mut payload = Outputs::new();
    payload.insert(
        "how many apples Maya picked in the morning".to_owned(),
        json!(48),
    );
    payload.insert(
        "afternoon fraction relative to the morning amount".to_owned(),
        json!(0.5),
    );
    let query = "the total amount picked when the afternoon amount is a fraction of the amount \
                 picked in the morning";
    let inv = exec
        .call(&mut ctx, &Arc::new(registry), query, &payload)
        .unwrap();
    assert_eq!(inv.outputs["total apples picked"], json!(72));
}

#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_probe_shows_the_isolation_including_the_cpu_quota() {
    let (_dir, path) = private_dir();
    let cfg = real_build(config(&path.join("cache")));
    let build = cfg.container().unwrap();
    let limits = Limits::of(&cfg).unwrap();
    let job = format!("arc-build-probe{}", std::process::id());
    let call = build.run_call(&job, &limits, &["probe", &limits.as_kib().to_string()]);
    let end = RealRunner.run(&call, Some(&[]), PROBE, &AtomicBool::new(false));
    let End::Exited {
        code: Some(0),
        stdout,
        ..
    } = end
    else {
        panic!("{end:?}")
    };
    let report = String::from_utf8(stdout).unwrap();
    eprintln!("{report}");
    check_probe(&report, &limits, build.inner.cpus).unwrap();
    let quota = report
        .lines()
        .find_map(|l| l.strip_prefix("cpu.max "))
        .unwrap();
    assert!(!quota.starts_with("max"), "{quota}");
    assert!(build.remove(&job));
}

#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_a_short_timeout_leaves_no_container_of_the_job() {
    let (_dir, path) = private_dir();
    let mut cfg = config(&path.join("cache"));
    cfg.build.timeout = Duration::from_secs(1);
    let cfg = real_build(cfg);
    let build = cfg.container().unwrap();
    let before = runtime(build, &["ps", "--all", "--format", "{{.Names}}"]);
    let e = build_component(SOURCE, &SourceGate::default(), &path.join("cache"), &cfg).unwrap_err();
    assert!(matches!(e, HostError::BuildTimeout { .. }), "{e}");
    let after = runtime(build, &["ps", "--all", "--format", "{{.Names}}"]);
    assert_eq!(before, after, "no container left");
}

#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_killing_the_client_mid_compile_ends_the_container_long_before_its_deadline() {
    let (_dir, path) = private_dir();
    let cfg = real_build(config(&path.join("cache")));
    let build = cfg.container().unwrap();
    let (mut child, job) = start(build, &cfg, SOURCE);
    wait_until(Duration::from_secs(60), || running(build, &job));
    std::thread::sleep(Duration::from_secs(3)); // cargo is compiling the template's crates
    child.kill().unwrap(); // as SIGKILL of `arc`: the client's stdin closes
    let _ = child.wait();
    let took = wait_until(Duration::from_secs(30), || !running(build, &job));
    eprintln!("container ended {took:?} after the client was killed (deadline 310 s)");
    assert_killed(build, &job);
    assert!(build.remove(&job));
}

#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_the_in_container_deadline_ends_a_run_whose_client_is_stopped() {
    let (_dir, path) = private_dir();
    let mut cfg = config(&path.join("cache"));
    cfg.build.timeout = Duration::from_secs(5); // in-container deadline 15 s
    let cfg = real_build(cfg);
    let build = cfg.container().unwrap();
    let (mut child, job) = start(build, &cfg, SOURCE);
    wait_until(Duration::from_secs(60), || running(build, &job));
    let pid = rustix::process::Pid::from_child(&child);
    rustix::process::kill_process(pid, rustix::process::Signal::STOP).unwrap();
    let took = wait_until(Duration::from_secs(60), || !running(build, &job));
    eprintln!("container ended {took:?} after the client was stopped (stdin still open)");
    rustix::process::kill_process(pid, rustix::process::Signal::CONT).unwrap();
    child.kill().unwrap();
    let _ = child.wait();
    assert_killed(build, &job);
    assert!(build.remove(&job));
}

#[test]
#[ignore = "container: needs docker and the image; edits nothing but a temp DOCKER_CONFIG"]
fn real_engine_ignores_a_proxy_in_the_operators_docker_config() {
    let (_dir, path) = private_dir();
    let conf = path.join("docker-config");
    std::fs::create_dir(&conf).unwrap();
    std::fs::write(
        conf.join("config.json"),
        r#"{"proxies":{"default":{"httpProxy":"http://SENTINEL:1"}}}"#,
    )
    .unwrap();
    let lookup = |k: &str| {
        if k == "DOCKER_CONFIG" {
            Some(conf.display().to_string())
        } else {
            real_env(k)
        }
    };
    let cfg = config(&path.join("cache"));
    ContainerBuild::check(&lookup, &cfg, &ContainerJobs::default())
        .unwrap_or_else(|e| panic!("the probe saw an extra variable: {e}"));
}

#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_a_stderr_flood_leaves_no_engine_log() {
    let (_dir, path) = private_dir();
    let cfg = real_build(config(&path.join("cache")));
    let build = cfg.container().unwrap();
    // Thousands of unused functions: a flood of dead-code warnings on stderr.
    let mut source = String::from(SOURCE);
    for i in 0..20_000 {
        std::fmt::Write::write_fmt(&mut source, format_args!("fn unused_{i}() {{}}\n")).unwrap();
    }
    let (mut child, job) = start(build, &cfg, &source);
    wait_until(Duration::from_secs(60), || exists(build, &job));
    let driver = runtime(
        build,
        &[
            "container",
            "inspect",
            "--format",
            "{{.HostConfig.LogConfig.Type}}",
            &job,
        ],
    );
    assert_eq!(driver, "none");
    let _ = child.wait();
    let logs = Command::new(&build.inner.runtime.path)
        .args(["logs", &job])
        .env_clear()
        .envs(build.inner.env.iter().map(|(k, v)| (k, v)))
        .output()
        .unwrap();
    assert!(
        logs.stdout.is_empty() && logs.stderr.len() < 4096,
        "the engine kept a log"
    );
    assert!(build.remove(&job));
}

/// The container of `job` ended by a kill (exit 137: `timeout -s KILL` or the entry killed by
/// its stdin watcher), not by a normal finish.
fn assert_killed(build: &ContainerBuild, job: &str) {
    let code = runtime(
        build,
        &[
            "container",
            "inspect",
            "--format",
            "{{.State.ExitCode}}",
            job,
        ],
    );
    assert_eq!(
        code, "137",
        "the container finished on its own, not by a kill"
    );
}

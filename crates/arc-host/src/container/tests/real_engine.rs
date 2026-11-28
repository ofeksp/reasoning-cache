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

/// The counter in the hand-started jobs' names.
static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

const IGNORE: &str = "container: needs docker or podman and the image from scripts/container-image";

/// A source rustc compiles until it is killed: a const-eval loop with its lint stop allowed
/// (D58 a; the source gate refuses this `allow`, which the hand-started runs bypass).
const SPIN: &str = "#[allow(long_running_const_eval)]\nconst SPIN: u64 = {\n    let mut i: u64 = 0;\n    \
                    while i < u64::MAX {\n        i += 1;\n    }\n    i\n};\n\npub fn run() -> \
                    Result<(), String> {\n    if SPIN == 0 { Err(String::new()) } else { Ok(()) }\n}\n";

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
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let job = format!("arc-build-test{}-{n}", std::process::id());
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
    let (mut child, job) = start(build, &cfg, SPIN);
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
    cfg.build.timeout = Duration::from_secs(1); // in-container deadline 11 s
    let cfg = real_build(cfg);
    let build = cfg.container().unwrap();
    // Compiles until killed (the gate would refuse the `allow`; `start` bypasses it).
    let (mut child, job) = start(build, &cfg, SPIN);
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
    // The operator's endpoint, named explicitly (the temporary config has no contexts).
    let docker = find_runtime(
        None,
        &[
            Path::new("/opt/homebrew/bin"),
            Path::new("/usr/local/bin"),
            Path::new("/usr/bin"),
        ],
        &[],
        Path::new("/"),
    )
    .unwrap();
    let out = Command::new(&docker.path)
        .args([
            "context",
            "inspect",
            "--format",
            "{{.Endpoints.docker.Host}}",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let host = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    // Control: with that config a plain `docker run` does get the sentinel proxy.
    let plain = Command::new(&docker.path)
        .args([
            "run",
            "--rm",
            "--pull=never",
            "--entrypoint=/usr/bin/env",
            IMAGE,
        ])
        .env("DOCKER_CONFIG", &conf)
        .env("DOCKER_HOST", &host)
        .output()
        .unwrap();
    assert!(
        plain.status.success(),
        "{}",
        String::from_utf8_lossy(&plain.stderr)
    );
    assert!(
        String::from_utf8_lossy(&plain.stdout).contains("SENTINEL"),
        "control: no proxy injected"
    );
    let lookup = |k: &str| match k {
        "DOCKER_CONFIG" => Some(conf.display().to_string()),
        "DOCKER_HOST" => Some(host.clone()),
        _ => real_env(k),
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

#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_measures_a_cold_gsm8k_build() {
    let (_dir, path) = private_dir();
    let cfg = real_build(config(&path.join("cache")));
    let build = cfg.container().unwrap();
    let source = crate::source_gate::tests::ACCEPTED_FIXTURES
        .iter()
        .find(|(f, _)| *f == "gsm8k/entry.rs")
        .unwrap()
        .1;
    let began = Instant::now();
    let (mut child, job) = start(build, &cfg, source);
    let mut peak = 0u64;
    loop {
        // The container's own cgroup: its peak memory so far (cgroup v2 `memory.peak`).
        let out = Command::new(&build.inner.runtime.path)
            .args(["exec", &job, "cat", "/sys/fs/cgroup/memory.peak"])
            .env_clear()
            .envs(build.inner.env.iter().map(|(k, v)| (k, v)))
            .output()
            .unwrap();
        if let Ok(v) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
            peak = peak.max(v);
        }
        if child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let wall = began.elapsed();
    let code = runtime(
        build,
        &[
            "container",
            "inspect",
            "--format",
            "{{.State.ExitCode}}",
            &job,
        ],
    );
    eprintln!(
        "cold GSM8K entry build in the container: wall {wall:?}, peak memory {peak} bytes ({} MiB), exit {code}",
        peak >> 20
    );
    assert_eq!(code, "0");
    assert!(peak > 0, "memory.peak was never read");
    let _ = child.wait();
    assert!(build.remove(&job));
}

/// M5/02b D2: what a killed `arc` leaves (an exited build container labelled with a creator
/// that is gone: a child process, labelled with its pid and real start time, then killed) is
/// removed by the next run's sweep; an exited container of a live creator (this process), an
/// exited unlabelled one and a running one of the dead creator stay. Cleans up after itself.
#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_the_sweep_removes_a_killed_arcs_stopped_container() {
    let (_dir, path) = private_dir();
    let cfg = real_build(config(&path.join("cache")));
    let build = cfg.container().unwrap();
    let mut killed = Command::new("sleep").arg("300").spawn().unwrap();
    let pid = killed.id();
    let start = creator::start_time(pid).unwrap();
    let dead = format!("{pid}@{start}@{}", creator::domain().unwrap());
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = |what: &str| format!("arc-build-sweep{}-{n}-{what}", std::process::id());
    let image = build.image_id().to_owned();
    let run = |what: &str, labels: &[String], command: &[&str], detach: bool| {
        let mut args = vec!["run".to_owned(), format!("--name={}", name(what))];
        if detach {
            args.push("--detach".to_owned());
        }
        args.extend(labels.iter().map(|l| format!("--label={l}")));
        args.push(format!("--entrypoint={}", command[0]));
        args.push(image.clone());
        args.extend(command[1..].iter().map(|c| (*c).to_owned()));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        runtime(build, &args);
    };
    let kind = format!("{KIND_LABEL}=build");
    let label = |creator: &str| vec![kind.clone(), format!("{CREATOR_LABEL}={creator}")];
    run("dead", &label(&dead), &["/bin/true"], false);
    run(
        "live",
        &label(creator::this_process()),
        &["/bin/true"],
        false,
    );
    run("unlabelled", &[], &["/bin/true"], false);
    let foreign = format!("{pid}@{start}@ffffffffffffffff");
    run("foreign", &label(&foreign), &["/bin/true"], false);
    run("running", &label(&dead), &["/bin/sleep", "120"], true);
    killed.kill().unwrap();
    killed.wait().unwrap();
    assert!(!creator::alive(&dead), "the creator is gone");
    let removed = build.sweep_leftovers().unwrap();
    println!("sweep removed {removed:?}");
    assert!(
        !exists(build, &name("dead")),
        "the killed arc's container stayed"
    );
    for what in ["live", "unlabelled", "running", "foreign"] {
        assert!(exists(build, &name(what)), "{what} was removed");
    }
    assert!(running(build, &name("running")));
    for what in ["live", "unlabelled", "running", "foreign"] {
        runtime(build, &["rm", "--force", &name(what)]);
    }
}

/// D74 b (M5/15a B2): a candidate built in the container traps on an integer overflow and
/// returns a small product. Needs the image rebuilt from this tree (its inputs label hashes the
/// template, whose release profile now sets `overflow-checks`): run after the image rebuild.
#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_a_candidates_integer_overflow_traps() {
    use crate::tests::overflow::{OVERFLOW_RS, assert_traps, run_op};
    let (_dir, path) = private_dir();
    let cfg = real_build(config(&path.join("cache")));
    let built = build_component(
        OVERFLOW_RS,
        &SourceGate::default(),
        &path.join("cache"),
        &cfg,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let exec = Executor::new(&HostConfig::default()).unwrap();
    let module = CacheModule::compile(exec.engine(), &built.bytes).unwrap();
    assert_eq!(run_op(&exec, &module, "mul", 6, 7).unwrap(), json!(42));
    let r = run_op(&exec, &module, "mul", 4_294_967_296, 2_147_483_648);
    assert_traps(r, "2^32 * 2^31");
    assert_traps(run_op(&exec, &module, "sum", i64::MAX, 1), "sum");
    assert_traps(run_op(&exec, &module, "pow", 2, 63), "2.pow(63)");
}

//! Container build environment (M5/02, D60): every container interaction goes through the
//! fake runner ([`FakeRunner`]) or, for the real runner's bounds, a shell script standing in
//! for the runtime; no test needs docker or podman. Real-engine tests are `#[ignore]` below.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use super::runner::{Bounds, Call, End, RealRunner, Runner};
use super::*;
use crate::{FunctionBuildConfig, HostError, SourceGate, build_component};
use testing::{FAKE_IMAGE_ID, FakeEngine, exited, fake_docker, flag, good_probe};

const SOURCE: &str = "pub fn run() -> Result<(), String> {\n    Ok(())\n}\n";

/// A `0700` temp dir under the test binary's directory, whose ancestors (unlike `/tmp` on
/// Linux) are not world writable, so a runtime placed in it passes A5's ancestor check.
fn safe_tempdir() -> tempfile::TempDir {
    let base = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    tempfile::Builder::new()
        .prefix("container-test-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(base)
        .unwrap()
}

fn config(cache: &Path) -> FunctionBuildConfig {
    FunctionBuildConfig::for_container(cache)
}

fn engine_with(responder: Box<testing::Responder>) -> FakeEngine {
    let engine = FakeEngine::working();
    engine.runner().push(responder);
    engine
}

/// Responds to calls whose first argument is `first` (and, for `run`, whose last is `last`).
fn on(
    first: &'static str,
    last: Option<&'static str>,
    end: impl Fn() -> End + Send + Sync + 'static,
) -> Box<testing::Responder> {
    Box::new(move |call: &Call, _, _| {
        let args: Vec<&str> = call.args.iter().filter_map(|a| a.to_str()).collect();
        (args.first() == Some(&first) && last.is_none_or(|l| args.last() == Some(&l))).then(&end)
    })
}

/// Responds to build runs (`run … build <max>`).
fn on_build(end: impl Fn() -> End + Send + Sync + 'static) -> Box<testing::Responder> {
    Box::new(move |call: &Call, _, _| {
        let build =
            call.args.first().is_some_and(|a| a == "run") && call.args.iter().any(|a| a == "build");
        build.then(&end)
    })
}

fn check_err(engine: &FakeEngine) -> ContainerError {
    let dir = safe_tempdir();
    engine.check(&config(dir.path())).unwrap_err()
}

fn args_of(call: &Call) -> Vec<String> {
    call.args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

fn limits() -> Limits {
    Limits::of(&config(Path::new("/c"))).unwrap()
}

// ---- A5: the runtime -------------------------------------------------------------------------

fn executable(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a5_docker_then_podman_in_the_fixed_directory_order() {
    let dir = safe_tempdir();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    executable(&b.join("podman"));
    executable(&b.join("docker"));
    executable(&a.join("podman"));
    let dirs = [a.as_path(), b.as_path()];
    let found = find_runtime(None, &dirs).unwrap();
    assert_eq!(found.path, b.join("docker").canonicalize().unwrap());
    assert_eq!(found.kind, Kind::Docker);
    std::fs::remove_file(b.join("docker")).unwrap();
    let found = find_runtime(None, &dirs).unwrap();
    assert_eq!(
        (found.path, found.kind),
        (a.join("podman").canonicalize().unwrap(), Kind::Podman)
    );
    let e = find_runtime(None, &[dir.path()]).unwrap_err();
    let text = e.to_string();
    for needle in ["docker", "podman", "colima", RUNTIME_VAR] {
        assert!(text.contains(needle), "{needle}: {text}");
    }
}

#[test]
fn a5_override_is_absolute_and_symlinks_are_followed() {
    let dir = safe_tempdir();
    let real = dir.path().join("cellar/docker-27/bin/docker");
    executable(&real);
    let link = dir.path().join("bin/docker");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../cellar/docker-27/bin/docker", &link).unwrap();
    let found = find_runtime(Some(link.to_str().unwrap()), &[]).unwrap();
    assert_eq!(found.path, real.canonicalize().unwrap());
    assert!(found.path.is_absolute() && found.path.symlink_metadata().unwrap().is_file());
    for bad in ["", "docker", "./docker", "bin/docker"] {
        let e = find_runtime(Some(bad), &[dir.path()]).unwrap_err();
        assert!(
            matches!(e, ContainerError::BadRuntimeVar(_)),
            "{bad:?}: {e}"
        );
        assert!(e.to_string().contains(RUNTIME_VAR), "{e}");
    }
    let other = dir.path().join("bin/runc");
    executable(&other);
    let e = find_runtime(Some(other.to_str().unwrap()), &[]).unwrap_err();
    assert!(matches!(e, ContainerError::UnknownRuntime(_)), "{e}");
    let e = find_runtime(Some("/nonexistent/docker"), &[]).unwrap_err();
    assert!(matches!(e, ContainerError::UnsafeRuntime { .. }), "{e}");
}

#[test]
fn a5_world_writable_file_or_ancestor_is_refused_group_writable_is_not() {
    let dir = safe_tempdir();
    for (mode, sticky_ok) in [(0o777, false), (0o1777, false), (0o775, true)] {
        let open = dir.path().join(format!("open-{mode:o}"));
        executable(&open.join("deep/docker"));
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(mode)).unwrap();
        let result = find_runtime(Some(open.join("deep/docker").to_str().unwrap()), &[]);
        if sticky_ok {
            result.unwrap();
        } else {
            let e = result.unwrap_err();
            assert!(e.to_string().contains("world writable"), "{e}");
            assert!(
                e.to_string()
                    .contains(&open.canonicalize().unwrap().display().to_string()),
                "{e}"
            );
        }
    }
    let file = dir.path().join("f/docker");
    executable(&file);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o757)).unwrap();
    let e = find_runtime(Some(file.to_str().unwrap()), &[]).unwrap_err();
    assert!(e.to_string().contains("world writable"), "{e}");
}

#[test]
fn a5_owner_must_be_this_user_or_root() {
    assert_eq!(owner_problem(501, 0o755, 501), None);
    assert_eq!(owner_problem(0, 0o40775, 501), None, "root, group writable");
    assert_eq!(
        owner_problem(502, 0o755, 501),
        Some("is owned by another user")
    );
    assert_eq!(owner_problem(0, 0o41777, 501), Some("is world writable"));
    assert_eq!(owner_problem(501, 0o002, 501), Some("is world writable"));
}

// ---- A6, A7, A8: engine, image, probe ------------------------------------------------------

#[test]
fn a6_a7_a8_a_working_engine_passes_and_records_its_image_id() {
    let engine = FakeEngine::working();
    let dir = safe_tempdir();
    let build = engine.check(&config(dir.path())).unwrap();
    assert_eq!(build.image_id(), FAKE_IMAGE_ID);
    assert_eq!(build.runtime(), Path::new("/fake/bin/docker"));
    let calls = engine.calls();
    let firsts: Vec<&str> = calls.iter().map(|c| c[0].as_str()).collect();
    assert_eq!(firsts, ["context", "info", "image", "run"]);
    assert!(calls[2].contains(&IMAGE.to_owned()), "{:?}", calls[2]);
    assert_eq!(calls[3].last().unwrap(), "probe");
}

#[test]
fn a6_a_remote_engine_is_refused() {
    for host in [
        "tcp://10.0.0.1:2375",
        "ssh://user@host",
        "npipe:////./pipe/docker",
        "unix://relative",
        "",
    ] {
        let engine = engine_with(on("context", None, move || exited(0, host.as_bytes())));
        let e = check_err(&engine);
        assert!(matches!(e, ContainerError::RemoteEngine(_)), "{host}: {e}");
        assert_eq!(engine.calls().len(), 1, "nothing after the refusal");
    }
    let engine = engine_with(on("info", None, || exited(0, b"17179869184 8 true")));
    assert!(matches!(
        check_err(&engine),
        ContainerError::RemoteEngine(_)
    ));
}

#[test]
fn a6_an_engine_that_does_not_answer_or_fails_is_refused() {
    for end in [
        || End::TimedOut,
        || End::Overflow,
        || exited(1, b""),
        || exited(0, b"lots of memory"),
    ] {
        let engine = engine_with(on("info", None, end));
        let e = check_err(&engine);
        assert!(matches!(e, ContainerError::Engine(_)), "{e}");
        assert!(e.to_string().contains("colima start"), "{e}");
    }
    // Every call has its own bound.
    let engine = FakeEngine::working();
    let dir = safe_tempdir();
    engine.check(&config(dir.path())).unwrap();
    for r in engine.runner().recorded() {
        assert!(
            r.bounds.timeout <= Duration::from_secs(60) && r.bounds.stdout_cap <= 64 << 10,
            "{r:?}"
        );
    }
}

#[test]
fn a7_a_missing_or_stale_image_is_refused_with_the_setup_command() {
    let engine = engine_with(on("image", None, || exited(1, b"")));
    let e = check_err(&engine);
    assert!(matches!(e, ContainerError::ImageMissing), "{e}");
    assert!(e.to_string().contains(SETUP_COMMAND), "{e}");
    for label in ["sha256:0000", "<no value>", ""] {
        let engine = engine_with(on("image", None, move || {
            exited(0, format!("{FAKE_IMAGE_ID} {label}").as_bytes())
        }));
        let e = check_err(&engine);
        assert!(
            matches!(e, ContainerError::ImageStale { .. }),
            "{label}: {e}"
        );
        assert!(e.to_string().contains(SETUP_COMMAND), "{e}");
        assert!(
            !engine.calls().iter().any(|c| c[0] == "run"),
            "no probe for a stale image"
        );
    }
    let engine = engine_with(on("image", None, || {
        exited(0, format!("arc-guest-build {}", inputs_label()).as_bytes())
    }));
    assert!(
        matches!(check_err(&engine), ContainerError::Engine(_)),
        "a tag is not an ID"
    );
}

#[test]
fn a7_builds_run_the_inspected_id_and_never_pull() {
    let engine = FakeEngine::working();
    let dir = safe_tempdir();
    let cfg = config(dir.path());
    let build = engine.check(&cfg).unwrap();
    build.build(SOURCE, 1 << 20, &cfg).unwrap();
    for call in engine.calls().iter().filter(|c| c[0] == "run") {
        assert!(call.contains(&"--pull=never".to_owned()), "{call:?}");
        assert!(call.contains(&FAKE_IMAGE_ID.to_owned()), "{call:?}");
        assert!(
            !call.iter().any(|a| a.contains("arc-guest-build")),
            "{call:?}"
        );
    }
    assert!(!engine.calls().iter().any(|c| c[0] == "pull"));
}

/// Replaces line `key …` of a good probe report (or drops it with `None`).
fn probe_with(key: &str, value: Option<&str>) -> String {
    let l = limits();
    let args: Vec<OsString> = [
        format!("--memory={}", l.memory),
        "--pids-limit=512".into(),
        "--cpus=4".into(),
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    good_probe(&args)
        .lines()
        .filter_map(
            |line| match (line.split_once(' ').map_or(line, |(k, _)| k) == key, value) {
                (true, Some(v)) => Some(format!("{key} {v}")),
                (true, None) => None,
                (false, _) => Some(line.to_owned()),
            },
        )
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a8_each_missing_isolation_property_is_a_refusal() {
    let l = limits();
    check_probe(&probe_with("none", None), &l, 4).unwrap();
    let over = (l.memory + 1).to_string();
    for (key, value) in [
        ("uid", Some("0")),
        ("net", Some("lo eth0")),
        ("net", Some("eth0")),
        ("rootfs", Some("rw")),
        ("memory.max", Some("max")),
        ("memory.max", Some(over.as_str())),
        ("pids.max", Some("max")),
        ("pids.max", Some("4096")),
        ("cpu.max", Some("max 100000")),
        ("cpu.max", Some("800000 100000")),
        ("env", Some("HTTP_PROXY")),
        ("env", Some("ANTHROPIC_API_KEY")),
        ("uid", None),
        ("cpu.max", None),
        ("end", None),
        ("memory.max", Some("missing")),
    ] {
        let mut out = probe_with(key, value);
        if key == "env" {
            out = out.replacen("env PATH", &format!("env {}", value.unwrap()), 1);
        }
        assert!(
            check_probe(&out, &l, 4).is_err(),
            "{key} {value:?} passed:\n{out}"
        );
    }
    // Swap is acceptable only when the limit is 0 or there is no swap at all.
    let no_swap_device = probe_with("memory.swap.max", Some("max"));
    check_probe(&no_swap_device, &l, 4).unwrap();
    let swap = probe_with("memory.swap.max", Some("max")).replace("swaptotal 0", "swaptotal 1024");
    assert!(check_probe(&swap, &l, 4).is_err());
}

#[test]
fn a8_garbage_probe_output_is_a_refusal() {
    let l = limits();
    let good = probe_with("none", None);
    for out in [
        String::new(),
        "garbage".to_owned(),
        format!("{good}\nextra"),
        good.replace("uid 65534", "uid 65534\nuid 65534"),
        good.replace("uid 65534", "uid\u{1b}[31m 1"),
        good.replace("end", "end now"),
    ] {
        assert!(check_probe(&out, &l, 4).is_err(), "{out:?}");
    }
    let engine = engine_with(on("run", Some("probe"), || exited(0, b"\xff\xfe garbage")));
    assert!(matches!(check_err(&engine), ContainerError::Isolation(_)));
    let engine = engine_with(on("run", Some("probe"), || End::TimedOut));
    assert!(matches!(check_err(&engine), ContainerError::Engine(_)));
}

#[test]
fn a8_a_probe_through_check_reports_an_ignored_limit_with_a_hint() {
    let engine = engine_with(on("run", Some("probe"), || {
        exited(0, probe_with("pids.max", Some("max")).as_bytes())
    }));
    let e = check_err(&engine);
    assert!(matches!(e, ContainerError::Isolation(_)), "{e}");
    assert!(
        e.to_string().contains("cgroup controllers delegated"),
        "{e}"
    );
}

#[test]
fn a8_engine_memory_below_the_container_limit_is_refused() {
    let engine = engine_with(on("info", None, || exited(0, b"2147483648 2 false")));
    let e = check_err(&engine);
    let ContainerError::EngineMemory { have, need } = e else {
        panic!("{e}")
    };
    assert_eq!((have, need), (2 << 30, limits().memory));
    assert!(
        check_err(&engine)
            .to_string()
            .contains("colima start --memory 8"),
        "{}",
        check_err(&engine)
    );
    assert!(!engine.calls().iter().any(|c| c[0] == "run"), "no probe");
}

// ---- B: the containerised compile ----------------------------------------------------------

fn build_with(engine: &FakeEngine) -> (tempfile::TempDir, FunctionBuildConfig) {
    let dir = safe_tempdir();
    let cfg = config(&dir.path().join("cache"));
    let build = engine.check(&cfg).unwrap();
    (dir, cfg.with_container(build))
}

fn build_calls(engine: &FakeEngine) -> Vec<testing::Recorded> {
    let recorded = engine.runner().recorded();
    recorded
        .into_iter()
        .filter(|r| {
            r.call.args.first().is_some_and(|a| a == "run")
                && r.call.args.iter().any(|a| a == "build")
        })
        .collect()
}

#[test]
fn b1_b6_the_gated_source_goes_in_and_exactly_the_reply_bytes_are_published() {
    let engine = FakeEngine::working();
    let (dir, cfg) = build_with(&engine);
    let cache = dir.path().join("cache");
    let built = build_component(SOURCE, &SourceGate::default(), &cache, &cfg).unwrap();
    let expected = testing::fake_wasm(SOURCE.as_bytes());
    assert_eq!(built.bytes, expected);
    assert_eq!(
        built.path,
        cache.join(crate::function_build::component_file_name(SOURCE))
    );
    assert_eq!(std::fs::read(&built.path).unwrap(), expected);
    assert_eq!(built.digest.0, <[u8; 32]>::from(Sha256::digest(&expected)));
    let mode = std::fs::metadata(&built.path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let runs = build_calls(&engine);
    assert_eq!(runs.len(), 1);
    let stdin = runs[0].stdin.clone().unwrap();
    assert_eq!(
        stdin,
        format!("ARC-SOURCE {}\n{SOURCE}", SOURCE.len()).into_bytes()
    );
    // No host build happened: nothing but the component in the cache directory.
    let names: BTreeSet<String> = std::fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
}

#[test]
fn b1_a_rejected_source_starts_no_container() {
    let engine = FakeEngine::working();
    let (dir, cfg) = build_with(&engine);
    let rejected =
        "pub fn run() -> Result<(), String> { let _k = include_str!(\"/etc/passwd\"); Ok(()) }\n";
    let e = build_component(
        rejected,
        &SourceGate::default(),
        &dir.path().join("cache"),
        &cfg,
    )
    .unwrap_err();
    assert!(matches!(e, HostError::SourceRejected(_)), "{e}");
    assert_eq!(engine.builds_started(), 0);
}

#[test]
fn b2_b3_b4_the_run_argv_and_environment_are_fixed() {
    // A planted variable in arc's environment reaches neither the runtime's argv nor its env.
    let engine = FakeEngine::working();
    let dir = safe_tempdir();
    let cfg = config(&dir.path().join("cache"));
    let planted = |k: &str| match k {
        "PATH" => Some("/usr/bin:/bin".to_owned()),
        "ANTHROPIC_API_KEY" | "CARGO_HOME" | "RUSTFLAGS" | "ARC_LIVE" | "HTTP_PROXY" => {
            Some("SENTINEL-planted".to_owned())
        }
        "HOME" => Some("/home/op".to_owned()),
        _ => None,
    };
    let build = ContainerBuild::check_with(
        Box::new(Arc::clone(engine.runner())),
        fake_docker(),
        &planted,
        &cfg,
    )
    .unwrap();
    let cfg = cfg.with_container(build);
    build_component(
        SOURCE,
        &SourceGate::default(),
        &dir.path().join("cache"),
        &cfg,
    )
    .unwrap();
    let recorded = engine.runner().recorded();
    for r in &recorded {
        let all: Vec<String> = args_of(&r.call)
            .into_iter()
            .chain(
                r.call
                    .env
                    .iter()
                    .map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy())),
            )
            .collect();
        assert!(!all.iter().any(|a| a.contains("SENTINEL")), "{all:?}");
        assert!(
            !all.iter()
                .any(|a| a.contains(&dir.path().display().to_string())),
            "host path: {all:?}"
        );
    }
    // After the context lookup, the CLI runs with PATH, DOCKER_HOST and a private DOCKER_CONFIG.
    let later: BTreeSet<String> = recorded[1..]
        .iter()
        .flat_map(|r| {
            r.call
                .env
                .iter()
                .map(|(k, _)| k.to_string_lossy().into_owned())
        })
        .collect();
    assert_eq!(
        later,
        ["DOCKER_CONFIG", "DOCKER_HOST", "PATH"]
            .map(String::from)
            .into_iter()
            .collect()
    );
    let docker_config = recorded[1]
        .call
        .env
        .iter()
        .find(|(k, _)| k == "DOCKER_CONFIG")
        .unwrap()
        .1
        .clone();
    assert!(
        Path::new(&docker_config).is_dir()
            && std::fs::read_dir(&docker_config).unwrap().next().is_none(),
        "empty"
    );
    let host = recorded[1]
        .call
        .env
        .iter()
        .find(|(k, _)| k == "DOCKER_HOST")
        .unwrap()
        .1
        .clone();
    assert_eq!(host, "unix:///var/run/docker.sock");
    // The context lookup alone sees the operator's client variables.
    let first: BTreeSet<String> = recorded[0]
        .call
        .env
        .iter()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        first,
        ["HOME", "PATH"].map(String::from).into_iter().collect()
    );
}

#[test]
fn b4_b5_golden_argv_of_a_build_run() {
    let engine = FakeEngine::working();
    let (_dir, cfg) = build_with(&engine);
    let build = cfg.container().unwrap();
    let l = Limits::of(&cfg).unwrap();
    let argv = args_of(&build.run_call("arc-build-0123", &l, &["build", "65536"]));
    let memory = (4u64 << 30) + (2 << 30) + (256 << 20) + (64 << 20);
    let required: BTreeSet<String> = [
        "run",
        "--rm",
        "--interactive",
        "--pull=never",
        "--name=arc-build-0123",
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--user=65534:65534",
        "--pids-limit=512",
        &format!("--memory={memory}"),
        &format!("--memory-swap={memory}"),
        "--cpus=4",
        "--ulimit=cpu=240:245",
        &format!("--ulimit=as={0}:{0}", 8u64 << 30),
        &format!("--ulimit=fsize={0}:{0}", 512u64 << 20),
        "--ulimit=core=0:0",
        &format!("--tmpfs=/scratch:rw,nosuid,nodev,exec,size={}", 2u64 << 30),
        &format!("--tmpfs=/tmp:rw,nosuid,nodev,size={}", 256u64 << 20),
        &format!("--shm-size={}", 64u64 << 20),
        "--log-driver=none",
        "--no-healthcheck",
        "--sig-proxy=false",
        "--entrypoint=/usr/bin/timeout",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let options: BTreeSet<String> = argv
        .iter()
        .take_while(|a| *a != FAKE_IMAGE_ID)
        .cloned()
        .collect();
    assert_eq!(options, required, "every required option and nothing else");
    let image_at = argv.iter().position(|a| a == FAKE_IMAGE_ID).unwrap();
    assert_eq!(
        argv[image_at + 1..],
        ["-s", "KILL", "310s", "/opt/arc/entry.sh", "build", "65536"]
    );
    for forbidden in [
        "--privileged",
        "unconfined",
        "--volume",
        "-v",
        "--mount",
        "--env",
        "-e",
        "--pid=host",
        "--network=host",
        "--init",
    ] {
        assert!(
            !argv
                .iter()
                .any(|a| a == forbidden || a.contains("unconfined")),
            "{forbidden}"
        );
    }
    // podman also turns off its proxy-variable pass-through.
    let p = Arc::new(Inner {
        runner: Box::new(RealRunner),
        runtime: Runtime {
            path: "/p/podman".into(),
            kind: Kind::Podman,
        },
        env: vec![],
        image_id: FAKE_IMAGE_ID.into(),
        cpus: 2,
        jobs: Mutex::default(),
        _client_config: safe_tempdir(),
    });
    let argv = args_of(&ContainerBuild { inner: p }.run_call("j", &l, &["probe"]));
    assert!(
        argv.contains(&"--http-proxy=false".to_owned()) && argv.contains(&"--cpus=2".to_owned()),
        "{argv:?}"
    );
}

#[test]
fn b5_custom_limits_are_honoured_and_engine_cpus_cap_the_quota() {
    let engine = engine_with(on("info", None, || exited(0, b"68719476736 2 false")));
    let dir = safe_tempdir();
    let mut cfg = config(dir.path());
    cfg.build.file_size_bytes = Some(1 << 20);
    cfg.max_target_bytes = 3 << 30;
    cfg.build.cpu_seconds = Some(60);
    let build = engine.check(&cfg).unwrap();
    let argv = args_of(&build.run_call("j", &Limits::of(&cfg).unwrap(), &["probe"]));
    for want in [
        "--ulimit=fsize=1048576:1048576",
        "--ulimit=cpu=60:65",
        "--cpus=2",
    ] {
        assert!(argv.contains(&want.to_owned()), "{want}: {argv:?}");
    }
    assert!(argv.iter().any(
        |a| a.starts_with("--tmpfs=/scratch:") && a.ends_with(&format!("size={}", 3u64 << 30))
    ));
}

#[test]
fn b5_a_disabled_or_zero_limit_is_refused() {
    type Edit = fn(&mut FunctionBuildConfig);
    let edits: [(&str, Edit); 9] = [
        ("cpu_seconds", |c| c.build.cpu_seconds = None),
        ("cpu_seconds", |c| c.build.cpu_seconds = Some(0)),
        ("memory_bytes", |c| c.build.memory_bytes = None),
        ("file_size_bytes", |c| c.build.file_size_bytes = Some(0)),
        ("max_rss_bytes", |c| c.build.max_rss_bytes = None),
        ("max_target_bytes", |c| c.max_target_bytes = 0),
        ("max_wasm_bytes", |c| c.max_wasm_bytes = 0),
        ("max_log_bytes", |c| c.build.max_log_bytes = 0),
        ("timeout", |c| c.build.timeout = Duration::ZERO),
    ];
    for (field, edit) in edits {
        let engine = FakeEngine::working();
        let dir = safe_tempdir();
        let mut cfg = config(dir.path());
        edit(&mut cfg);
        let e = engine.check(&cfg).unwrap_err();
        assert!(
            matches!(&e, ContainerError::Config(HostError::InvalidConfig { field: f, .. }) if f.contains(field)),
            "{field}: {e}"
        );
        assert!(
            engine.calls().is_empty(),
            "{field}: refused before any call"
        );
        // And at build time, for a config changed after the check.
        let (dir, good) = build_with(&FakeEngine::working());
        let mut changed = good.clone();
        edit(&mut changed);
        let e = build_component(
            SOURCE,
            &SourceGate::default(),
            &dir.path().join("cache"),
            &changed,
        )
        .unwrap_err();
        assert!(matches!(e, HostError::InvalidConfig { .. }), "{field}: {e}");
    }
}

fn reply(head: &str, body: &[u8]) -> Vec<u8> {
    let mut out = head.as_bytes().to_vec();
    out.extend_from_slice(body);
    out
}

fn read(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Result<Vec<u8>, HostError> {
    read_reply(code, stdout, stderr, &limits())
}

#[test]
fn b6_output_size_empty_and_magic() {
    let l = limits();
    let max = l.max_wasm;
    let big = format!("ARC-REPLY ok 0 {}\n", max + 1);
    let e = read(Some(0), big.as_bytes(), b"").unwrap_err();
    assert!(
        matches!(e, HostError::BuildOutputTooLarge { size, .. } if size == max + 1),
        "{e}"
    );
    assert!(matches!(
        read(Some(0), b"ARC-REPLY ok 0 0\n", b"").unwrap_err(),
        HostError::MissingArtifact(_)
    ));
    assert!(matches!(
        read(Some(0), &reply("ARC-REPLY ok 0 4\n", b"ELF\x7f"), b"").unwrap_err(),
        HostError::MissingArtifact(_)
    ));
    assert_eq!(
        read(Some(0), &reply("ARC-REPLY ok 0 5\n", b"\0asmX"), b"").unwrap(),
        b"\0asmX"
    );
    // The run's stdout cap is max_wasm + 1 past the header; past it the container is removed.
    let engine = engine_with(on_build(|| End::Overflow));
    let (dir, cfg) = build_with(&engine);
    let e = build_component(
        SOURCE,
        &SourceGate::default(),
        &dir.path().join("cache"),
        &cfg,
    )
    .unwrap_err();
    assert!(matches!(e, HostError::BuildOutputTooLarge { .. }), "{e}");
    let run = build_calls(&engine).pop().unwrap();
    assert_eq!(run.bounds.stdout_cap as u64, 64 + max + 1);
    let job = flag(&run.call.args, "--name").unwrap();
    assert!(
        engine
            .calls()
            .iter()
            .any(|c| c == &["rm", "--force", job.as_str()]),
        "removed"
    );
    assert!(
        std::fs::read_dir(dir.path().join("cache"))
            .unwrap()
            .next()
            .is_none(),
        "nothing published"
    );
}

#[test]
fn b7_compiler_failure_is_guest_build_and_engine_failures_are_not() {
    let log = b"error[E0308]: mismatched types\n\x1b[31mred\x1b[0m\n";
    let e = read(Some(0), b"ARC-REPLY failed 0 0\n", log).unwrap_err();
    let HostError::GuestBuild(text) = &e else {
        panic!("{e}")
    };
    assert!(
        text.contains("E0308") && text.contains("\\u{1b}[31m") && !text.contains('\x1b'),
        "{text}"
    );
    for (code, stdout) in [
        (Some(125), &b""[..]),
        (Some(0), b""),
        (Some(137), b""),
        (Some(126), b"ARC-REPLY failed 0 0\n"),
        (Some(127), b"ARC-REPLY ok 0 5\n\0asmX"),
        (None, b"ARC-REPLY ok 0 5\n\0asmX"),
        (Some(0), b"ARC-REPLY ok 0 9\n\0asmX"),
        (Some(0), b"ARC-REPLY ok 0 5\n\0asmXtrailing"),
        (Some(0), b"ARC-REPLY failed 0 0\ntrailing"),
        (Some(0), b"ARC-REPLY failed 0 0"),
        (Some(0), b"ARC-REPLY maybe 0 0\n"),
        (Some(0), b"ARC-REPLY ok x 0\n"),
        (Some(0), b"ARC-REPLY ok 0 -1\n"),
        (Some(0), b"ARC-REPLY ok 0 +5\n\0asmX"),
        (Some(0), b"ARC-REPLY  ok 0 5\n\0asmX"),
        (Some(0), b"error: could not compile\n"),
        (Some(0), b"\xff\xfe\n"),
    ] {
        let e = read(code, stdout, b"Error response from daemon: \x1b[1mgone").unwrap_err();
        assert!(
            matches!(e, HostError::ContainerEngine(_)),
            "{code:?} {stdout:?}: {e}"
        );
        assert!(!e.to_string().contains('\x1b'), "{e}");
    }
}

#[test]
fn b8_an_oom_kill_wins_over_the_compiler_failure() {
    for stdout in [&b"ARC-REPLY failed 1 0\n"[..], b"ARC-REPLY ok 3 5\n\0asmX"] {
        let e = read(
            Some(0),
            stdout,
            b"error: could not compile (signal: 9, SIGKILL)",
        )
        .unwrap_err();
        assert!(matches!(e, HostError::BuildMemoryExceeded { .. }), "{e}");
    }
    assert!(matches!(
        read(Some(0), b"ARC-REPLY failed unknown 0\n", b"").unwrap_err(),
        HostError::ContainerEngine(_)
    ));
}

#[test]
fn b9_the_log_is_drained_capped_and_escaped() {
    let l = limits();
    let mut flood = vec![b'x'; 4 * l.max_log];
    flood.extend_from_slice(b"\x07tail-marker");
    let e = read(Some(0), b"ARC-REPLY failed 0 0\n", &flood).unwrap_err();
    let text = e.to_string();
    assert!(text.contains("\\u{7}tail-marker"), "the tail is kept");
    assert!(text.len() < l.max_log + 200, "{}", text.len());
    // The real runner drains a flooding stderr while the CLI runs: it does not block.
    let dir = safe_tempdir();
    let script = runtime_script(&dir, "head -c 20000000 /dev/zero >&2; printf ok");
    let start = Instant::now();
    let end = RealRunner.run(
        &script_call(&script),
        None,
        Bounds {
            timeout: Duration::from_secs(20),
            stdout_cap: 16,
            stderr_cap: 1024,
        },
        &AtomicBool::new(false),
    );
    let End::Exited {
        code: Some(0),
        stdout,
        stderr,
    } = end
    else {
        panic!("{end:?}")
    };
    assert_eq!((stdout.as_slice(), stderr.len()), (&b"ok"[..], 1024));
    assert!(start.elapsed() < Duration::from_secs(15));
}

// ---- C: lifetime and cleanup -------------------------------------------------------------

#[test]
fn c1_every_run_has_a_fresh_identity_and_cleanup_targets_only_it() {
    let engine = engine_with(on_build(|| End::TimedOut));
    let (dir, cfg) = build_with(&engine);
    let gate = SourceGate::default();
    for _ in 0..2 {
        let e = build_component(SOURCE, &gate, &dir.path().join("cache"), &cfg).unwrap_err();
        assert!(matches!(e, HostError::BuildTimeout { .. }), "{e}");
    }
    let names: Vec<String> = engine
        .calls()
        .iter()
        .filter(|c| c[0] == "run")
        .map(|c| {
            c.iter()
                .find_map(|a| a.strip_prefix("--name="))
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(names.len(), 3, "probe and two builds");
    assert_eq!(
        names.iter().collect::<BTreeSet<_>>().len(),
        3,
        "fresh identities: {names:?}"
    );
    for name in &names {
        assert!(
            name.len() == "arc-build-".len() + 32 && name.starts_with("arc-build-"),
            "{name}"
        );
    }
    let removed: Vec<String> = engine
        .calls()
        .iter()
        .filter(|c| c[0] == "rm")
        .map(|c| c.join(" "))
        .collect();
    assert_eq!(
        removed,
        [
            format!("rm --force {}", names[1]),
            format!("rm --force {}", names[2])
        ]
    );
}

#[test]
fn c2_an_unconfirmed_removal_names_the_job() {
    let engine = engine_with(on_build(|| End::TimedOut));
    engine.runner().push(on("rm", None, || End::TimedOut));
    let (dir, cfg) = build_with(&engine);
    let gate = SourceGate::default();
    let e = build_component(SOURCE, &gate, &dir.path().join("cache"), &cfg).unwrap_err();
    let HostError::ContainerRemovalUnconfirmed { job, cause } = &e else {
        panic!("{e}")
    };
    assert_eq!(*cause, "timed out");
    assert!(
        e.to_string().contains(job.as_str()) && e.to_string().contains("not confirmed"),
        "{e}"
    );
    // `rm` reports the container already gone: confirmed.
    let engine = engine_with(on_build(|| End::TimedOut));
    engine.runner().push(on("rm", None, || End::Exited {
        code: Some(1),
        stdout: vec![],
        stderr: b"Error: No such container: x".to_vec(),
    }));
    let (dir, cfg) = build_with(&engine);
    let e = build_component(SOURCE, &gate, &dir.path().join("cache"), &cfg).unwrap_err();
    assert!(
        matches!(
            e,
            HostError::BuildTimeout {
                group_killed: true,
                ..
            }
        ),
        "{e}"
    );
    // Removal is bounded by the grace.
    let rm = engine
        .runner()
        .recorded()
        .into_iter()
        .find(|r| r.call.args[0] == "rm")
        .unwrap();
    assert_eq!(rm.bounds.timeout, GRACE);
}

/// A shell script standing in for the runtime binary (the real runner's own bounds).
fn runtime_script(dir: &tempfile::TempDir, body: &str) -> PathBuf {
    let path = dir.path().join("docker");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn script_call(path: &Path) -> Call {
    Call {
        program: path.to_owned(),
        args: vec![],
        env: vec![("PATH".into(), "/usr/bin:/bin".into())],
    }
}

#[test]
fn c2_the_real_runner_kills_a_hanging_cli_at_its_timeout() {
    let dir = safe_tempdir();
    let script = runtime_script(&dir, "sleep 30 & sleep 30");
    let start = Instant::now();
    let end = RealRunner.run(
        &script_call(&script),
        Some(b"x"),
        Bounds {
            timeout: Duration::from_millis(300),
            stdout_cap: 16,
            stderr_cap: 16,
        },
        &AtomicBool::new(false),
    );
    assert!(matches!(end, End::TimedOut), "{end:?}");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn c2_the_real_runner_kills_a_cli_flooding_stdout() {
    let dir = safe_tempdir();
    let script = runtime_script(&dir, "while :; do printf 'xxxxxxxxxxxxxxxx'; done");
    let start = Instant::now();
    let end = RealRunner.run(
        &script_call(&script),
        None,
        Bounds {
            timeout: Duration::from_secs(20),
            stdout_cap: 1000,
            stderr_cap: 16,
        },
        &AtomicBool::new(false),
    );
    assert!(matches!(end, End::Overflow), "{end:?}");
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn c3_the_real_runner_holds_stdin_open_and_closes_it_at_the_end() {
    let dir = safe_tempdir();
    // Reads the frame, then waits for stdin to close: with stdin held open it times out.
    let script = runtime_script(&dir, "head -c 5 >/dev/null; cat >/dev/null; printf closed");
    let end = RealRunner.run(
        &script_call(&script),
        Some(b"12345"),
        Bounds {
            timeout: Duration::from_millis(500),
            stdout_cap: 16,
            stderr_cap: 16,
        },
        &AtomicBool::new(false),
    );
    assert!(matches!(end, End::TimedOut), "stdin stayed open: {end:?}");
    // The env is exactly the call's: nothing inherited.
    let script = runtime_script(&dir, "env | sort | tr '\\n' ' '");
    let End::Exited { stdout, .. } = RealRunner.run(
        &script_call(&script),
        None,
        Bounds {
            timeout: Duration::from_secs(10),
            stdout_cap: 4096,
            stderr_cap: 16,
        },
        &AtomicBool::new(false),
    ) else {
        panic!()
    };
    let env = String::from_utf8(stdout).unwrap();
    assert!(!env.contains("HOME=") && !env.contains("CARGO"), "{env}");
}

#[test]
fn c4_stop_all_kills_the_running_build_and_refuses_new_ones() {
    let engine = FakeEngine::working().with_blocking_builds(Duration::from_secs(60));
    let (dir, cfg) = build_with(&engine);
    let cache = dir.path().join("cache");
    let (cfg2, cache2) = (cfg.clone(), cache.clone());
    let thread =
        std::thread::spawn(move || build_component(SOURCE, &SourceGate::default(), &cache2, &cfg2));
    let start = Instant::now();
    while engine.builds_started() == 0 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    let unconfirmed = cfg.container().unwrap().stop_all();
    assert_eq!(unconfirmed, Vec::<String>::new());
    let e = thread.join().unwrap().unwrap_err();
    assert!(matches!(e, HostError::ContainerEngine(_)), "{e}");
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "returned promptly"
    );
    let job = engine
        .calls()
        .iter()
        .filter(|c| c[0] == "run" && c.contains(&"build".to_owned()))
        .find_map(|c| {
            c.iter()
                .find_map(|a| a.strip_prefix("--name=").map(str::to_owned))
        })
        .unwrap();
    assert!(
        engine
            .calls()
            .iter()
            .any(|c| *c == ["rm", "--force", job.as_str()])
    );
    let e = build_component(SOURCE, &SourceGate::default(), &cache, &cfg).unwrap_err();
    assert!(e.to_string().contains("no new container"), "{e}");
    assert_eq!(engine.builds_started(), 1);
}

#[test]
fn a9_a_container_config_needs_no_host_toolchain() {
    let dir = safe_tempdir();
    let cfg = config(dir.path());
    assert!(matches!(
        cfg.toolchain(),
        Err(crate::ToolchainError::NotUsed)
    ));
    // Without the checked environment it is refused, never built on the host.
    let e = build_component(
        SOURCE,
        &SourceGate::default(),
        &dir.path().join("cache"),
        &cfg,
    )
    .unwrap_err();
    assert!(
        matches!(e, HostError::Toolchain(crate::ToolchainError::NotUsed)),
        "{e}"
    );
    let (dir, cfg) = build_with(&FakeEngine::working());
    build_component(
        SOURCE,
        &SourceGate::default(),
        &dir.path().join("cache"),
        &cfg,
    )
    .unwrap();
}

// ---- D: image and setup --------------------------------------------------------------------

#[test]
fn d1_d2_the_containerfile_pins_the_toolchain_and_its_base_by_digest() {
    let from = CONTAINERFILE
        .lines()
        .find(|l| l.starts_with("FROM "))
        .unwrap();
    let pinned = format!("FROM docker.io/library/rust:{PINNED_TOOLCHAIN}-slim-bookworm@sha256:");
    assert!(from.starts_with(&pinned), "{from}");
    let digest = from.rsplit("@sha256:").next().unwrap();
    assert!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "{digest}"
    );
    assert_eq!(
        CONTAINERFILE
            .lines()
            .filter(|l| l.starts_with("FROM "))
            .count(),
        1
    );
    // Every toolchain version the file names is the pinned one.
    let versions: BTreeSet<&str> = CONTAINERFILE
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|w| w.starts_with("1.") && w.matches('.').count() == 2)
        .collect();
    assert_eq!(versions, BTreeSet::from([PINNED_TOOLCHAIN]), "{versions:?}");
    assert!(
        CONTAINERFILE.contains("wasm32-wasip2") && CONTAINERFILE.contains("cargo vendor --locked")
    );
}

#[test]
fn d2_the_label_covers_every_context_file_and_the_written_context_matches() {
    let dir = safe_tempdir();
    let ctx = dir.path().join("ctx");
    let label = write_context(&ctx).unwrap();
    assert_eq!(label, inputs_label());
    let mut written = BTreeSet::new();
    let mut stack = vec![ctx.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                written.insert(p.strip_prefix(&ctx).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    let listed: BTreeSet<String> = context_files()
        .iter()
        .map(|(p, _)| (*p).to_owned())
        .collect();
    assert_eq!(written, listed, "exactly the listed files");
    for needle in [
        "Containerfile",
        "entry.sh",
        "guests/arc-guest/src/lib.rs",
        "wit/arc-cache.wit",
        "guests/Cargo.toml",
    ] {
        assert!(listed.contains(needle), "{needle}");
    }
    assert!(
        write_context(&ctx).is_err(),
        "an existing directory is refused"
    );
    // Changing any one file's bytes or name changes the label.
    let base = context_files();
    let digest = |files: &[(String, String)]| {
        let mut h = Sha256::new();
        h.update(b"arc-container-inputs-v1\0");
        h.update(PINNED_TOOLCHAIN.as_bytes());
        for (p, b) in files {
            for part in [p.as_bytes(), b.as_bytes()] {
                h.update((part.len() as u64).to_be_bytes());
                h.update(part);
            }
        }
        format!("sha256:{}", hex::encode(h.finalize()))
    };
    let owned: Vec<(String, String)> = base
        .iter()
        .map(|(p, b)| ((*p).to_owned(), (*b).to_owned()))
        .collect();
    assert_eq!(digest(&owned), label, "the label is this digest");
    let mut seen = BTreeSet::from([label]);
    for i in 0..owned.len() {
        let mut changed = owned.clone();
        changed[i].1.push(' ');
        assert!(seen.insert(digest(&changed)), "file {i}");
        let mut renamed = owned.clone();
        renamed[i].0.push('x');
        assert!(seen.insert(digest(&renamed)), "name {i}");
    }
}

// ---- Real engine (run locally only; none is installed in CI) ------------------------------

fn real_env(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

fn real_build() -> (tempfile::TempDir, FunctionBuildConfig) {
    let dir = safe_tempdir();
    let cfg = config(&dir.path().join("cache"));
    let build = ContainerBuild::check(&real_env, &cfg).unwrap_or_else(|e| panic!("{e}"));
    (dir, cfg.with_container(build))
}

#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_builds_the_gsm8k_fixture_and_it_runs() {
    let (dir, cfg) = real_build();
    let source = crate::source_gate::tests::ACCEPTED_FIXTURES[0].1;
    let built = build_component(
        source,
        &SourceGate::default(),
        &dir.path().join("cache"),
        &cfg,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let engine = crate::HostEngine::new(&crate::HostConfig::default()).unwrap();
    crate::CacheModule::compile(&engine, &built.bytes).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
#[ignore = "container: needs docker or podman and the image from scripts/container-image"]
fn real_engine_probe_passes_and_a_short_timeout_leaves_no_container() {
    let (dir, mut cfg) = real_build();
    cfg.build.timeout = Duration::from_secs(1);
    let e = build_component(
        SOURCE,
        &SourceGate::default(),
        &dir.path().join("cache"),
        &cfg,
    )
    .unwrap_err();
    assert!(matches!(e, HostError::BuildTimeout { .. }), "{e}");
    let ps = std::process::Command::new(cfg.container().unwrap().runtime())
        .args([
            "ps",
            "-a",
            "--filter",
            "name=arc-build-",
            "--format",
            "{{.Names}}",
        ])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&ps.stdout).trim().is_empty(),
        "left: {}",
        String::from_utf8_lossy(&ps.stdout)
    );
}

#[test]
#[ignore = "container: needs docker and the image; edits nothing but a temp DOCKER_CONFIG"]
fn real_engine_ignores_a_proxy_in_the_operators_docker_config() {
    let dir = safe_tempdir();
    let conf = dir.path().join("docker-config");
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
    let cfg = config(&dir.path().join("cache"));
    ContainerBuild::check(&lookup, &cfg)
        .unwrap_or_else(|e| panic!("the probe saw an extra variable: {e}"));
}

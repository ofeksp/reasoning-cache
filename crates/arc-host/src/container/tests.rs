//! Container build environment (M5/02, D60): every container interaction goes through the
//! fake runner or, for the real runner's bounds, a shell script standing in for the runtime;
//! no test needs docker or podman. Real-engine tests are `#[ignore]` (`real_engine`, below).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use super::discovery::{CallFailure, find_runtime, parse_image};
use super::report::{self, check_probe, overflow};
use super::runner::{Bounds, Call, End, RealRunner, Runner};
use super::testing::{
    FAKE_IMAGE_ID, FakeEngine, Recorded, Responder, exited, fake_runtime, fake_wasm, good_probe,
    is_run,
};
use super::*;
use crate::toolchain::owner_mode_problem;
use crate::{FunctionBuildConfig, HostError, SourceGate, build_component};

mod real_engine;
mod staging;

const SOURCE: &str = "pub fn run() -> Result<(), String> {\n    Ok(())\n}\n";

/// The fixed directories of the runtime CLI's PATH in tests: none outside the test's root.
const FIXED: [&Path; 0] = [];

/// A `0700` temp dir and its canonical path, the trust root of the A5 tests: the ancestor
/// check stops there, so where the test binary or `TMPDIR` lives does not matter.
fn private_dir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::Builder::new()
        .prefix("container-test-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let canonical = dir.path().canonicalize().unwrap();
    (dir, canonical)
}

fn config(cache: &Path) -> FunctionBuildConfig {
    FunctionBuildConfig::for_container(cache)
}

fn engine_with(responder: Box<Responder>) -> FakeEngine {
    let engine = FakeEngine::working();
    engine.runner().push(responder);
    engine
}

/// Responds to calls whose first argument is `first`.
fn on(first: &'static str, end: impl Fn() -> End + Send + Sync + 'static) -> Box<Responder> {
    Box::new(move |call: &Call, _, _| call.args.first().is_some_and(|a| a == first).then(&end))
}

/// Responds to runs of `entry.sh <mode>`.
fn on_run(mode: &'static str, end: impl Fn() -> End + Send + Sync + 'static) -> Box<Responder> {
    Box::new(move |call: &Call, _, _| is_run(call, mode).then(&end))
}

fn failed(code: i32, stderr: &[u8]) -> End {
    End::Exited {
        code: Some(code),
        stdout: Vec::new(),
        stderr: stderr.to_vec(),
    }
}

fn check_err(engine: &FakeEngine) -> ContainerError {
    let (_dir, path) = private_dir();
    engine.check(&config(&path)).unwrap_err()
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

fn env_map(call: &Call) -> BTreeMap<String, String> {
    (call.env.iter())
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

// ---- A5: the runtime -------------------------------------------------------------------------

fn executable(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a5_docker_then_podman_in_the_fixed_directory_order() {
    let (_dir, root) = private_dir();
    let (a, b) = (root.join("a"), root.join("b"));
    executable(&b.join("podman"));
    executable(&b.join("docker"));
    executable(&a.join("podman"));
    let dirs = [a.as_path(), b.as_path()];
    let found = find_runtime(None, &dirs, &FIXED, &root).unwrap();
    assert_eq!(
        (found.path.clone(), found.kind),
        (b.join("docker"), Kind::Docker)
    );
    // The CLI's PATH: the runtime's own directory, then the fixed directories that pass the
    // same check (a world-writable one is left out), never anything else.
    let (good, open) = (root.join("fixed-good"), root.join("fixed-open"));
    for d in [&good, &open] {
        std::fs::create_dir(d).unwrap();
    }
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    let fixed = [open.as_path(), good.as_path(), b.as_path()];
    let found = find_runtime(None, &dirs, &fixed, &root).unwrap();
    let path: Vec<PathBuf> = std::env::split_paths(&found.cli_path).collect();
    assert_eq!(path, [b.clone(), good.clone()]);
    std::fs::remove_file(b.join("docker")).unwrap();
    let found = find_runtime(None, &dirs, &FIXED, &root).unwrap();
    assert_eq!((found.path, found.kind), (a.join("podman"), Kind::Podman));
    let e = find_runtime(None, &[root.as_path()], &FIXED, &root).unwrap_err();
    let text = e.to_string();
    for needle in ["docker", "podman", "colima", RUNTIME_VAR] {
        assert!(text.contains(needle), "{needle}: {text}");
    }
}

#[test]
fn a5_override_is_absolute_symlinks_are_followed_and_the_kind_is_the_given_name() {
    let (_dir, root) = private_dir();
    let real = root.join("app/Contents/Resources/com.docker.cli");
    executable(&real);
    let link = root.join("bin/docker");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../app/Contents/Resources/com.docker.cli", &link).unwrap();
    let found = find_runtime(Some(link.to_str().unwrap()), &[], &FIXED, &root).unwrap();
    assert_eq!((found.path, found.kind), (real.clone(), Kind::Docker));
    // A link with another name to a real file named podman: the real name decides.
    let real_podman = root.join("libexec/podman");
    executable(&real_podman);
    let alias = root.join("bin/containers");
    std::os::unix::fs::symlink(&real_podman, &alias).unwrap();
    assert_eq!(
        find_runtime(Some(alias.to_str().unwrap()), &[], &FIXED, &root)
            .unwrap()
            .kind,
        Kind::Podman
    );
    for bad in ["", "docker", "./docker", "bin/docker"] {
        let e = find_runtime(Some(bad), &[root.as_path()], &FIXED, &root).unwrap_err();
        assert!(
            matches!(e, ContainerError::BadRuntimeVar(_)),
            "{bad:?}: {e}"
        );
        assert!(e.to_string().contains(RUNTIME_VAR), "{e}");
    }
    let other = root.join("bin/runc");
    executable(&other);
    let e = find_runtime(Some(other.to_str().unwrap()), &[], &FIXED, &root).unwrap_err();
    assert!(matches!(e, ContainerError::UnknownRuntime(_)), "{e}");
    let e = find_runtime(Some("/nonexistent/docker"), &[], &FIXED, &root).unwrap_err();
    assert!(matches!(e, ContainerError::UnsafeRuntime { .. }), "{e}");
}

#[test]
fn a5_world_writable_file_or_ancestor_is_refused_group_writable_is_not() {
    let (_dir, root) = private_dir();
    for (mode, accepted) in [(0o777, false), (0o1777, false), (0o775, true)] {
        let open = root.join(format!("open-{mode:o}"));
        executable(&open.join("deep/docker"));
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(mode)).unwrap();
        let result = find_runtime(
            Some(open.join("deep/docker").to_str().unwrap()),
            &[],
            &FIXED,
            &root,
        );
        if accepted {
            result.unwrap();
        } else {
            let e = result.unwrap_err();
            assert!(e.to_string().contains("world writable"), "{e}");
            assert!(e.to_string().contains(&open.display().to_string()), "{e}");
        }
    }
    let file = root.join("f/docker");
    executable(&file);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o757)).unwrap();
    let e = find_runtime(Some(file.to_str().unwrap()), &[], &FIXED, &root).unwrap_err();
    assert!(e.to_string().contains("world writable"), "{e}");
}

#[test]
fn a5_owner_must_be_this_user_or_root() {
    assert_eq!(owner_mode_problem(501, 0o755, 501, 0o002), None);
    assert_eq!(
        owner_mode_problem(0, 0o40775, 501, 0o002),
        None,
        "root, group writable"
    );
    assert_eq!(owner_mode_problem(502, 0o755, 501, 0o002), Some("owner"));
    assert_eq!(owner_mode_problem(0, 0o41777, 501, 0o002), Some("writable"));
    assert_eq!(owner_mode_problem(501, 0o002, 501, 0o002), Some("writable"));
}

// ---- A6, A7: engine and image --------------------------------------------------------------

#[test]
fn a6_a7_a8_a_working_engine_passes_and_records_its_image_id() {
    let engine = FakeEngine::working();
    let (_dir, path) = private_dir();
    let build = engine.check(&config(&path)).unwrap();
    assert_eq!(build.image_id(), FAKE_IMAGE_ID);
    assert_eq!(build.runtime(), Path::new("/fake/bin/docker"));
    let calls = engine.calls();
    let firsts: Vec<&str> = calls.iter().map(|c| c[0].as_str()).collect();
    assert_eq!(firsts, ["context", "info", "image", "run", "rm"]);
    assert!(calls[2].contains(&IMAGE.to_owned()), "{:?}", calls[2]);
    // The probe container is removed by its identity.
    assert_eq!(engine.removed(), engine.jobs("probe"));
}

#[test]
fn a6_a_remote_engine_is_refused() {
    for host in [
        &b"tcp://10.0.0.1:2375"[..],
        b"ssh://user@host",
        b"npipe:////./pipe/docker",
        b"unix://relative",
        b"",
        b"unix:///s.sock\x1b[31m",
    ] {
        let engine = engine_with(on("context", move || exited(0, host)));
        let e = check_err(&engine);
        assert!(
            matches!(e, ContainerError::RemoteEngine(_)),
            "{host:?}: {e}"
        );
        assert_eq!(engine.calls().len(), 1, "nothing after the refusal");
    }
    let engine = engine_with(on("info", || exited(0, b"17179869184 8 true")));
    assert!(matches!(
        check_err(&engine),
        ContainerError::RemoteEngine(_)
    ));
}

#[test]
fn a6_an_engine_that_does_not_answer_or_fails_is_refused_and_every_call_is_bounded() {
    for end in [
        || End::TimedOut,
        || End::Overflow { stdout: vec![] },
        || exited(1, b""),
        || exited(0, b"lots of memory"),
        || exited(0, b"17179869184 0 false"),
    ] {
        let engine = engine_with(on("info", end));
        let e = check_err(&engine);
        assert!(matches!(e, ContainerError::Engine(_)), "{e}");
        assert!(e.to_string().contains("colima start"), "{e}");
    }
    let engine = FakeEngine::working();
    let (_dir, path) = private_dir();
    engine.check(&config(&path)).unwrap();
    for r in engine.runner().recorded() {
        let want = match args_of(&r.call)[0].as_str() {
            "run" => PROBE,
            "rm" => Bounds {
                timeout: GRACE,
                ..CALL
            },
            _ => CALL,
        };
        assert_eq!(r.bounds, want, "{:?}", r.call.args);
    }
    assert_eq!(
        (CALL.timeout, CALL.stdout_cap, CALL.stderr_cap),
        (Duration::from_secs(15), 64 << 10, 4 << 10)
    );
    assert_eq!(
        (PROBE.timeout, PROBE.stdout_cap, PROBE.stderr_cap),
        (Duration::from_secs(60), 16 << 10, 4 << 10)
    );
}

#[test]
fn a7_a_missing_image_is_refused_with_the_setup_command_other_failures_are_the_engines() {
    for stderr in [
        &b"Error: No such image: localhost/arc-guest-build:d60"[..],
        b"Error: image not known",
    ] {
        let engine = engine_with(on("image", move || failed(1, stderr)));
        let e = check_err(&engine);
        assert!(matches!(e, ContainerError::ImageMissing), "{e}");
        assert!(e.to_string().contains(SETUP_COMMAND), "{e}");
    }
    for end in [
        || End::TimedOut,
        || failed(1, b"Cannot connect to the Docker daemon"),
    ] {
        let engine = engine_with(on("image", end));
        let e = check_err(&engine);
        assert!(matches!(e, ContainerError::Engine(_)), "{e}");
        assert!(!e.to_string().contains(SETUP_COMMAND), "{e}");
    }
    for label in ["sha256:0000", "<no value>", ""] {
        let engine = engine_with(on("image", move || {
            exited(0, format!("{FAKE_IMAGE_ID} {label}").as_bytes())
        }));
        let e = check_err(&engine);
        assert!(
            matches!(e, ContainerError::ImageStale { .. }),
            "{label}: {e}"
        );
        assert!(e.to_string().contains(SETUP_COMMAND), "{e}");
        assert_eq!(engine.started("probe"), 0, "no probe for a stale image");
    }
    let label = inputs_label();
    for id in [
        "arc-guest-build".to_owned(),
        "sha256:abc123".to_owned(),
        format!("sha256:{}", "g".repeat(64)),
    ] {
        let e = parse_image(Ok(format!("{id} {label}"))).unwrap_err();
        assert!(matches!(e, ContainerError::Engine(_)), "{id}: {e}");
    }
    let e = parse_image(Err(CallFailure {
        what: "image inspect".into(),
        why: "no such image".into(),
        exited: false,
        cancelled: false,
    }))
    .unwrap_err();
    assert!(
        matches!(e, ContainerError::Engine(_)),
        "only an exit says missing: {e}"
    );
}

#[test]
fn a7_builds_run_the_inspected_id_and_never_pull() {
    let engine = FakeEngine::working();
    let (dir, cfg) = build_with(&engine);
    build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap();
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

// ---- A8: the probe -------------------------------------------------------------------------

/// A good probe report for the default limits with line `key …` replaced (`Some`) or dropped.
fn probe_with(key: &str, value: Option<&str>) -> String {
    let l = limits();
    let args: Vec<OsString> = [
        format!("--memory={}", l.memory),
        "--pids-limit=512".into(),
        "--cpus=4".into(),
        format!("--ulimit=cpu={}:{}", l.cpu_seconds, l.cpu_seconds + 5),
        format!("--ulimit=fsize={0}:{0}", l.file_size),
        l.as_kib().to_string(),
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    let report = good_probe(&args);
    let mut replaced = false;
    let lines: Vec<String> = report
        .lines()
        .filter_map(|line| {
            let hit = line == key || line.starts_with(&format!("{key} "));
            match (hit && !replaced, value) {
                (true, Some(v)) => {
                    replaced = true;
                    Some(format!("{key} {v}"))
                }
                (true, None) => None,
                _ => Some(line.to_owned()),
            }
        })
        .collect();
    lines.join("\n")
}

#[test]
fn a8_each_missing_isolation_property_is_a_refusal() {
    let l = limits();
    check_probe(&probe_with("none", None), &l, 4).unwrap();
    let over = (l.memory + 1).to_string();
    for (key, value) in [
        ("uid", Some("0")),
        ("uid", Some("")),
        ("net", Some("lo eth0")),
        ("net", Some("eth0")),
        ("rootfs", Some("rw")),
        ("memory.max", Some("max")),
        ("memory.max", Some("0")),
        ("memory.max", Some(over.as_str())),
        ("pids.max", Some("max")),
        ("pids.max", Some("0")),
        ("pids.max", Some("4096")),
        ("cpu.max", Some("max 100000")),
        ("cpu.max", Some("0 100000")),
        ("cpu.max", Some("800000 100000")),
        ("mount", Some("/run/secrets")),
        ("mount", Some("/home/op")),
        ("mount", Some("/procfs")),
        ("rlimit", Some("cpu unlimited unlimited")),
        ("rlimit", Some("cpu 240 240")),
        ("env", Some("HTTP_PROXY")),
        ("env", Some("ANTHROPIC_API_KEY")),
        ("memory.max", Some("missing")),
        ("uid", None),
        ("net", None),
        ("rootfs", None),
        ("memory.max", None),
        ("memory.swap.max", None),
        ("pids.max", None),
        ("cpu.max", None),
        ("rlimit", None),
        ("env-ok", None),
        ("end", None),
    ] {
        let out = probe_with(key, value);
        assert!(
            check_probe(&out, &l, 4).is_err(),
            "{key} {value:?} passed:\n{out}"
        );
    }
    // Each rlimit is required and must be exact.
    for name in ["cpu", "fsize", "as", "core"] {
        let out = probe_with("none", None)
            .lines()
            .filter(|l| !l.starts_with(&format!("rlimit {name} ")))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(check_probe(&out, &l, 4).is_err(), "rlimit {name} dropped");
    }
    // No env names at all, or no PATH: the environment was not read.
    let out = probe_with("none", None)
        .lines()
        .filter(|l| !l.starts_with("env "))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(check_probe(&out, &l, 4).is_err());
    // Swap is acceptable only when the limit is 0 or there is no swap at all.
    check_probe(&probe_with("memory.swap.max", Some("max")), &l, 4).unwrap();
    let swap = probe_with("memory.swap.max", Some("max")).replace("swaptotal 0", "swaptotal 1024");
    assert!(check_probe(&swap, &l, 4).is_err());
    // The engine's own trees and files are accepted.
    for point in [
        "/proc/sys",
        "/sys/fs/cgroup",
        "/dev/mqueue",
        "/etc/resolv.conf",
        "/run/.containerenv",
    ] {
        check_probe(&probe_with("mount", Some(point)), &l, 4)
            .unwrap_or_else(|e| panic!("{point}: {e}"));
    }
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
        good.replace("env-ok", "env-ok\nenv-ok"),
        good.replace("rlimit core 0 0", "rlimit core 0 0\nrlimit core 0 0"),
        good.replace("uid 65534", "uid\u{1b}[31m 1"),
        good.replace("end", "end now"),
    ] {
        assert!(check_probe(&out, &l, 4).is_err(), "{out:?}");
    }
    let engine = engine_with(on_run("probe", || exited(0, b"\xff\xfe garbage")));
    assert!(matches!(check_err(&engine), ContainerError::Isolation(_)));
}

#[test]
fn a8_a_probe_through_check_reports_an_ignored_limit_with_a_hint() {
    let engine = engine_with(on_run("probe", || {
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
fn a8_the_probe_container_is_removed_whatever_happens() {
    for end in [
        || End::TimedOut,
        || exited(3, b""),
        || End::Overflow { stdout: vec![] },
    ] {
        let engine = engine_with(on_run("probe", end));
        assert!(matches!(check_err(&engine), ContainerError::Engine(_)));
        assert_eq!(engine.removed(), engine.jobs("probe"));
    }
    // An unconfirmed removal names the probe's job.
    let engine = engine_with(on("rm", || End::TimedOut));
    let e = check_err(&engine);
    let ContainerError::Unconfirmed { job, cause } = &e else {
        panic!("{e}")
    };
    assert_eq!(
        (job.as_str(), cause.as_str()),
        (engine.jobs("probe")[0].as_str(), "finished")
    );
    // The probe's own failure is kept when its removal is not confirmed either.
    let engine = engine_with(on_run("probe", || {
        End::Io(std::io::Error::other("spawn failed"))
    }));
    engine
        .runner()
        .push(on("rm", || End::Io(std::io::Error::other("spawn failed"))));
    let e = check_err(&engine);
    assert!(
        matches!(&e, ContainerError::Unconfirmed { cause, .. } if cause.contains("spawn failed")),
        "{e}"
    );
}

#[test]
fn a8_engine_memory_below_the_container_limit_is_refused_equal_is_accepted() {
    let engine = engine_with(on("info", || exited(0, b"2147483648 2 false")));
    let e = check_err(&engine);
    let ContainerError::EngineMemory { have, need } = e else {
        panic!("{e}")
    };
    assert_eq!((have, need), (2 << 30, limits().memory));
    assert!(
        check_err(&engine)
            .to_string()
            .contains("colima start --memory 8")
    );
    assert_eq!(engine.started("probe"), 0, "no probe");
    let need = limits().memory;
    let engine = engine_with(Box::new(move |call: &Call, _, _| {
        (call.args[0] == "info").then(|| exited(0, format!("{need} 8 false").as_bytes()))
    }));
    let (_dir, path) = private_dir();
    engine.check(&config(&path)).unwrap();
}

// ---- B: the containerised compile ----------------------------------------------------------

fn build_with(engine: &FakeEngine) -> (PathBuf, FunctionBuildConfig) {
    let (dir, path) = private_dir();
    std::mem::forget(dir); // removed with the process's temp dir; the config outlives this fn
    let cfg = config(&path.join("cache"));
    let build = engine.check(&cfg).unwrap();
    (path, cfg.with_container(build))
}

fn build_runs(engine: &FakeEngine) -> Vec<Recorded> {
    engine
        .runner()
        .recorded()
        .into_iter()
        .filter(|r| is_run(&r.call, "build"))
        .collect()
}

#[test]
fn b1_b6_the_gated_source_goes_in_and_exactly_the_reply_bytes_are_published() {
    let engine = FakeEngine::working();
    let (dir, cfg) = build_with(&engine);
    let cache = dir.join("cache");
    let gate = SourceGate::default();
    let built = build_component(SOURCE, &gate, &cache, &cfg).unwrap();
    let expected = fake_wasm(SOURCE.as_bytes());
    assert_eq!(built.bytes, expected);
    assert_eq!(
        built.path,
        cache.join(crate::function_build::component_file_name(SOURCE))
    );
    // M5/02b A2: the build writes nothing; publishing is the caller's step (D60 d).
    assert!(!built.path.exists(), "the build published");
    crate::function_build::publish_component(&cache, SOURCE, &built.bytes).unwrap();
    assert_eq!(std::fs::read(&built.path).unwrap(), expected);
    assert_eq!(built.digest.0, <[u8; 32]>::from(Sha256::digest(&expected)));
    let mode = std::fs::metadata(&built.path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let runs = build_runs(&engine);
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].stdin.clone().unwrap(),
        format!("ARC-SOURCE {}\n{SOURCE}", SOURCE.len()).into_bytes()
    );
    // The entry gets the gate's source cap and RLIMIT_AS in KiB.
    let argv = args_of(&runs[0].call);
    let l = limits();
    assert_eq!(
        argv[argv.len() - 3..],
        [
            "build".to_owned(),
            gate.max_source_bytes().to_string(),
            l.as_kib().to_string()
        ]
    );
    // The build container is removed by its identity after the run.
    assert_eq!(engine.removed().last(), engine.jobs("build").last());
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
    let e =
        build_component(rejected, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap_err();
    assert!(matches!(e, HostError::SourceRejected(_)), "{e}");
    assert_eq!(engine.builds_started(), 0);
}

#[test]
fn b2_b3_b4_docker_runs_with_a_fixed_argv_and_environment() {
    let engine = FakeEngine::working();
    let (dir, path) = private_dir();
    let cfg = config(&path.join("cache"));
    let planted = |k: &str| match k {
        "PATH" => Some("/home/op/evil-bin:/usr/bin".to_owned()),
        "ANTHROPIC_API_KEY" | "CARGO_HOME" | "RUSTFLAGS" | "ARC_LIVE" | "HTTP_PROXY" => {
            Some("SENTINEL-planted".to_owned())
        }
        "HOME" => Some("/home/op".to_owned()),
        _ => None,
    };
    let jobs = ContainerJobs::default();
    let build = ContainerBuild::check_with(
        Box::new(Arc::clone(engine.runner())),
        fake_runtime(Kind::Docker),
        &planted,
        &cfg,
        &jobs,
    )
    .unwrap();
    let cfg = cfg.with_container(build);
    build_component(SOURCE, &SourceGate::default(), &path.join("cache"), &cfg).unwrap();
    let recorded = engine.runner().recorded();
    for r in &recorded {
        let env = env_map(&r.call);
        let all: Vec<String> = args_of(&r.call)
            .into_iter()
            .chain(env.iter().map(|(k, v)| format!("{k}={v}")))
            .collect();
        assert!(
            !all.iter()
                .any(|a| a.contains("SENTINEL") || a.contains("evil-bin")),
            "{all:?}"
        );
        assert!(
            !all.iter()
                .any(|a| a.contains(&dir.path().display().to_string())),
            "host path: {all:?}"
        );
        assert_eq!(
            env["PATH"], "/fake/bin:/usr/bin:/bin",
            "the fixed PATH, not the operator's"
        );
    }
    let later: BTreeSet<String> = recorded[1..]
        .iter()
        .flat_map(|r| env_map(&r.call).into_keys())
        .collect();
    assert_eq!(
        later,
        ["DOCKER_CONFIG", "DOCKER_HOST", "PATH"]
            .map(String::from)
            .into_iter()
            .collect()
    );
    let docker_config = env_map(&recorded[1].call)["DOCKER_CONFIG"].clone();
    assert!(
        Path::new(&docker_config).is_dir()
            && std::fs::read_dir(&docker_config).unwrap().next().is_none(),
        "empty"
    );
    assert_eq!(
        env_map(&recorded[1].call)["DOCKER_HOST"],
        "unix:///var/run/docker.sock"
    );
    let first: BTreeSet<String> = env_map(&recorded[0].call).into_keys().collect();
    assert_eq!(
        first,
        ["HOME", "PATH"].map(String::from).into_iter().collect()
    );
}

#[test]
fn b3_podman_runs_without_the_operators_containers_conf_or_default_mounts() {
    let engine = FakeEngine::working();
    let (_dir, path) = private_dir();
    let cfg = config(&path.join("cache"));
    let lookup = |k: &str| match k {
        "HOME" => Some("/home/op".to_owned()),
        "CONTAINERS_CONF" => Some("/home/op/evil.conf".to_owned()),
        "DOCKER_HOST" => Some("tcp://1.2.3.4:2375".to_owned()),
        _ => None,
    };
    let jobs = ContainerJobs::default();
    let build = ContainerBuild::check_with(
        Box::new(Arc::clone(engine.runner())),
        fake_runtime(Kind::Podman),
        &lookup,
        &cfg,
        &jobs,
    )
    .unwrap();
    let recorded = engine.runner().recorded();
    assert_eq!(
        args_of(&recorded[0].call)[0],
        "info",
        "no docker context call"
    );
    for r in &recorded {
        let env = env_map(&r.call);
        let conf = env
            .get("CONTAINERS_CONF")
            .unwrap_or_else(|| panic!("{env:?}"));
        assert_ne!(conf, "/home/op/evil.conf");
        let text = std::fs::read_to_string(conf).unwrap();
        let mounts = text
            .lines()
            .find_map(|l| l.strip_prefix("default_mounts_file = \""))
            .unwrap()
            .trim_end_matches('"');
        assert_eq!(std::fs::read(mounts).unwrap(), b"", "empty default mounts");
        assert!(text.starts_with("[containers]\n"), "{text}");
        assert!(!env.keys().any(|k| k.starts_with("DOCKER")), "{env:?}");
        assert_eq!(env["HOME"], "/home/op");
    }
    let probe = recorded.iter().find(|r| is_run(&r.call, "probe")).unwrap();
    assert!(probe.call.args.iter().any(|a| a == "--http-proxy=false"));
    drop(build);
    // A remote podman: reported by info, or chosen by the environment.
    let engine = engine_with(on("info", || exited(0, b"17179869184 8 true")));
    let e = ContainerBuild::check_with(
        Box::new(Arc::clone(engine.runner())),
        fake_runtime(Kind::Podman),
        &|_| None,
        &cfg,
        &jobs,
    )
    .unwrap_err();
    assert!(matches!(e, ContainerError::RemoteEngine(_)), "{e}");
    for var in ["CONTAINER_HOST", "CONTAINER_CONNECTION"] {
        let engine = FakeEngine::working();
        let lookup = |k: &str| (k == var).then(|| "ssh://core@vm/run/podman.sock".to_owned());
        let e = ContainerBuild::check_with(
            Box::new(Arc::clone(engine.runner())),
            fake_runtime(Kind::Podman),
            &lookup,
            &cfg,
            &jobs,
        )
        .unwrap_err();
        assert!(
            matches!(e, ContainerError::RemoteEngine(_)) && e.to_string().contains(var),
            "{e}"
        );
        assert_eq!(engine.calls(), Vec::<Vec<String>>::new());
    }
}

/// The `--ulimit` names docker's and podman's parser (go-units `ulimitNameMapping`) accepts.
const GO_UNITS_ULIMITS: [&str; 15] = [
    "core",
    "cpu",
    "data",
    "fsize",
    "locks",
    "memlock",
    "msgqueue",
    "nice",
    "nofile",
    "nproc",
    "rss",
    "rtprio",
    "rttime",
    "sigpending",
    "stack",
];

#[test]
fn b4_b5_golden_argv_of_a_build_run() {
    let engine = FakeEngine::working();
    let (_dir, cfg) = build_with(&engine);
    let build = cfg.container().unwrap();
    let l = Limits::of(&cfg).unwrap();
    let argv = args_of(&build.run_call("arc-build-0123", &l, &["build", "65536", "8388608"]));
    let memory = (4u64 << 30) + (2 << 30) + (256 << 20) + (64 << 20);
    let required: BTreeSet<String> = [
        "run",
        "--interactive",
        "--pull=never",
        "--name=arc-build-0123",
        "--label=org.reasoning-cache.container=build",
        &format!(
            "--label=org.reasoning-cache.creator={}",
            creator::this_process()
        ),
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
    for name in argv
        .iter()
        .filter_map(|a| a.strip_prefix("--ulimit="))
        .map(|u| u.split('=').next().unwrap())
    {
        assert!(
            GO_UNITS_ULIMITS.contains(&name),
            "--ulimit={name} is not a name docker or podman accepts"
        );
    }
    let image_at = argv.iter().position(|a| a == FAKE_IMAGE_ID).unwrap();
    assert_eq!(
        argv[image_at + 1..],
        [
            "-s",
            "KILL",
            "310s",
            "/opt/arc/entry.sh",
            "build",
            "65536",
            "8388608"
        ]
    );
    for forbidden in [
        "--privileged",
        "--rm",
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
}

#[test]
fn b5_custom_limits_are_honoured_and_engine_cpus_cap_the_quota() {
    let engine = engine_with(on("info", || exited(0, b"68719476736 2 false")));
    let (_dir, path) = private_dir();
    let mut cfg = config(&path);
    cfg.build.file_size_bytes = Some(1 << 20);
    cfg.build.memory_bytes = Some(2 << 30);
    cfg.max_target_bytes = 3 << 30;
    cfg.build.cpu_seconds = Some(60);
    let build = engine.check(&cfg).unwrap();
    let l = Limits::of(&cfg).unwrap();
    assert_eq!(l.as_kib(), 2 << 20);
    let argv = args_of(&build.run_call("j", &l, &["probe", "1"]));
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
    let probe = engine
        .runner()
        .recorded()
        .into_iter()
        .find(|r| is_run(&r.call, "probe"))
        .unwrap();
    assert_eq!(
        args_of(&probe.call).last().unwrap(),
        &(2u64 << 20).to_string(),
        "the probe sets RLIMIT_AS too"
    );
}

#[test]
fn b5_a_disabled_or_zero_limit_is_refused() {
    type Edit = fn(&mut FunctionBuildConfig);
    let edits: [(&str, Edit); 10] = [
        ("cpu_seconds", |c| c.build.cpu_seconds = None),
        ("cpu_seconds", |c| c.build.cpu_seconds = Some(0)),
        ("memory_bytes", |c| c.build.memory_bytes = None),
        ("file_size_bytes", |c| c.build.file_size_bytes = Some(0)),
        ("max_rss_bytes", |c| c.build.max_rss_bytes = None),
        ("max_target_bytes", |c| c.max_target_bytes = 0),
        ("max_wasm_bytes", |c| c.max_wasm_bytes = 0),
        ("max_log_bytes", |c| c.build.max_log_bytes = 0),
        ("timeout", |c| c.build.timeout = Duration::ZERO),
        ("timeout", |c| c.build.timeout = Duration::MAX),
    ];
    for (field, edit) in edits {
        let engine = FakeEngine::working();
        let (_dir, path) = private_dir();
        let mut cfg = config(&path);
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
    }
}

#[test]
fn b5_a_build_uses_exactly_the_limits_the_check_verified() {
    let engine = FakeEngine::working();
    let (dir, cfg) = build_with(&engine);
    let mut changed = cfg.clone();
    changed.max_target_bytes = 64 << 30;
    let e =
        build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &changed).unwrap_err();
    assert!(matches!(e, HostError::InvalidConfig { .. }), "{e}");
    assert_eq!(engine.builds_started(), 0);
    build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap();
}

fn reply(head: &str, body: &[u8]) -> Vec<u8> {
    let mut out = head.as_bytes().to_vec();
    out.extend_from_slice(body);
    out
}

/// The production decision ([`report::classify`]) for a run that exited with `code`, `stdout`
/// and `stderr`, on an engine that saw no OOM kill.
fn read(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Result<Vec<u8>, HostError> {
    report::classify(code, stdout, stderr, &limits(), || Some(false))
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
    let mut body = b"\0asm".to_vec();
    body.resize(usize::try_from(max).unwrap(), 0);
    assert_eq!(
        read(
            Some(0),
            &reply(&format!("ARC-REPLY ok 0 {max}\n"), &body),
            b""
        )
        .unwrap()
        .len() as u64,
        max
    );
    assert!(matches!(
        read(Some(0), b"ARC-REPLY ok 0 0\n", b"").unwrap_err(),
        HostError::MissingArtifact(_)
    ));
    assert!(matches!(
        read(Some(0), &reply("ARC-REPLY ok 0 4\n", b"ELF\x7f"), b"").unwrap_err(),
        HostError::MissingArtifact(_)
    ));
    assert!(matches!(
        read(Some(0), b"ARC-REPLY missing 0 0\n", b"error: x").unwrap_err(),
        HostError::MissingArtifact(_)
    ));
    assert_eq!(
        read(Some(0), &reply("ARC-REPLY ok 0 5\n", b"\0asmX"), b"").unwrap(),
        b"\0asmX"
    );
    // Overflow: a header declaring a component over the cap is too large (its declared size);
    // without a valid header it is the engine's fault.
    let declared = format!("ARC-REPLY ok 0 {}\n\0asm", max + 7);
    assert!(
        matches!(overflow(declared.as_bytes(), &l), HostError::BuildOutputTooLarge { size, .. } if size == max + 7)
    );
    for junk in [
        &b"xxxxxxxxxxxxxxxxxxxxxxxxxx"[..],
        b"ARC-REPLY failed 0 0\nxxxx",
        b"ARC-REPLY ok 0 5\n\0asmXjunk",
    ] {
        assert!(
            matches!(overflow(junk, &l), HostError::ContainerEngine(_)),
            "{junk:?}"
        );
    }
    let engine = engine_with(on_run("build", || End::Overflow {
        stdout: b"\0\0\0 flood".to_vec(),
    }));
    let (dir, cfg) = build_with(&engine);
    let e = build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap_err();
    assert!(matches!(e, HostError::ContainerEngine(_)), "{e}");
    let run = build_runs(&engine).pop().unwrap();
    assert_eq!(run.bounds.stdout_cap as u64, 64 + max + 1);
    assert_eq!(
        engine.removed().last(),
        engine.jobs("build").last(),
        "removed"
    );
    assert!(
        std::fs::read_dir(dir.join("cache")).map_or(true, |mut d| d.next().is_none()),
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
        (Some(0), b"ARC-REPLY failed 0 3\nabc"),
        (Some(0), b"ARC-REPLY missing 0 3\nabc"),
        (Some(0), b"ARC-REPLY failed 0 0"),
        (Some(0), b"ARC-REPLY maybe 0 0\n"),
        (Some(0), b"ARC-REPLY ok x 0\n"),
        (Some(0), b"ARC-REPLY ok 0 -1\n"),
        (Some(0), b"ARC-REPLY ok 0 +5\n\0asmX"),
        (Some(0), b"ARC-REPLY  ok 0 5\n\0asmX"),
        (Some(0), b"error: could not compile\n"),
        (Some(0), b"\xff\xfe\n"),
    ] {
        let e = read(
            code,
            stdout,
            b"Error response from daemon: \x1b[1mimage gone",
        )
        .unwrap_err();
        assert!(
            matches!(e, HostError::ContainerEngine(_)),
            "{code:?} {stdout:?}: {e}"
        );
        assert!(
            e.to_string().contains("image gone") && !e.to_string().contains('\x1b'),
            "{e}"
        );
    }
}

/// A build through the fake whose run ends with `stdout` (exit 0) and whose engine reports
/// `oom` for `.State.OOMKilled`.
fn build_ending(
    stdout: &'static [u8],
    oom: &'static [u8],
) -> (FakeEngine, Result<crate::BuiltComponent, HostError>) {
    let engine = engine_with(on_run("build", move || exited(0, stdout)));
    engine.runner().push(on("container", move || {
        if oom.is_empty() {
            End::TimedOut
        } else {
            exited(0, oom)
        }
    }));
    let (dir, cfg) = build_with(&engine);
    let result = build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg);
    (engine, result)
}

#[test]
fn b8_an_oom_kill_wins_over_the_compiler_failure_from_the_reply_or_the_engine() {
    for stdout in [&b"ARC-REPLY failed 1 0\n"[..], b"ARC-REPLY ok 3 5\n\0asmX"] {
        let e = read(
            Some(0),
            stdout,
            b"error: could not compile (signal: 9, SIGKILL)",
        )
        .unwrap_err();
        assert!(matches!(e, HostError::ContainerOutOfMemory { .. }), "{e}");
    }
    // No reply (the reporter was killed) or no count in it: the engine's OOM state decides,
    // read before the container is removed.
    for stdout in [&b""[..], b"ARC-REPLY failed unknown 0\n"] {
        let (engine, result) = build_ending(stdout, b"true");
        let e = result.unwrap_err();
        assert!(
            matches!(e, HostError::ContainerOutOfMemory { limit } if limit == limits().memory),
            "{e}"
        );
        let calls = engine.calls();
        let inspect = calls.iter().position(|c| c[0] == "container").unwrap();
        let rm = calls.iter().rposition(|c| c[0] == "rm").unwrap();
        assert!(inspect < rm, "inspected before removal: {calls:?}");
    }
    let (_, result) = build_ending(b"ARC-REPLY ok unknown 5\n\0asmX", b"false");
    assert_eq!(
        result.unwrap().bytes,
        b"\0asmX",
        "no count, no engine OOM: the reply stands"
    );
    let (_, result) = build_ending(b"ARC-REPLY failed unknown 0\n", b"false");
    assert!(matches!(result.unwrap_err(), HostError::GuestBuild(_)));
    let (_, result) = build_ending(b"ARC-REPLY ok unknown 5\n\0asmX", b"");
    assert!(
        matches!(result.unwrap_err(), HostError::ContainerEngine(_)),
        "OOM state unknown"
    );
    let (_, result) = build_ending(b"", b"false");
    assert!(matches!(result.unwrap_err(), HostError::ContainerEngine(_)));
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
    // The cut lands on a char boundary.
    let mut log = "\u{e9}".repeat(l.max_log);
    log.push_str("tail-marker");
    let HostError::GuestBuild(text) =
        read(Some(0), b"ARC-REPLY failed 0 0\n", log.as_bytes()).unwrap_err()
    else {
        panic!()
    };
    assert!(text.ends_with("tail-marker"), "{text}");
    // The real runner drains a flooding stderr while the CLI runs: it does not block.
    let (_dir, path) = private_dir();
    let script = runtime_script(&path, "head -c 20000000 /dev/zero >&2; printf ok");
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
    let engine = engine_with(on_run("build", || End::TimedOut));
    let (dir, cfg) = build_with(&engine);
    for _ in 0..2 {
        let e =
            build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap_err();
        assert!(matches!(e, HostError::BuildTimeout { .. }), "{e}");
    }
    let names: Vec<String> = engine
        .jobs("probe")
        .into_iter()
        .chain(engine.jobs("build"))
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
    assert_eq!(engine.removed(), names);
}

#[test]
fn c2_an_unconfirmed_removal_names_the_job_on_every_path() {
    for (end, cause) in [
        ((|| End::TimedOut) as fn() -> End, "timed out"),
        (|| failed(125, b"daemon went away"), "finished"),
        (|| exited(0, b"ARC-REPLY ok 0 5\n\0asmX"), "finished"),
    ] {
        let engine = engine_with(on_run("build", end));
        let (dir, cfg) = build_with(&engine);
        engine.runner().push(on("rm", || End::TimedOut));
        let e =
            build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap_err();
        let HostError::ContainerRemovalUnconfirmed { job, cause: c } = &e else {
            panic!("{e}")
        };
        assert_eq!(
            (job.as_str(), *c),
            (engine.jobs("build")[0].as_str(), cause)
        );
        assert!(
            e.to_string().contains(job.as_str()) && e.to_string().contains("not confirmed"),
            "{e}"
        );
        assert_eq!(
            cfg.container().unwrap().stop_all(),
            std::slice::from_ref(job),
            "reported by stop_all too"
        );
    }
    // `rm` reports the container already gone: confirmed.
    let engine = engine_with(on_run("build", || End::TimedOut));
    engine
        .runner()
        .push(on("rm", || failed(1, b"Error: No such container: x")));
    let (dir, cfg) = build_with(&engine);
    let e = build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap_err();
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
}

/// A shell script standing in for the runtime binary (the real runner's own bounds).
fn runtime_script(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("docker");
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

fn bounded(timeout: Duration) -> Bounds {
    Bounds {
        timeout,
        stdout_cap: 1000,
        stderr_cap: 16,
    }
}

#[test]
fn c2_the_real_runner_kills_a_hanging_cli_at_its_timeout() {
    let (_dir, path) = private_dir();
    let script = runtime_script(&path, "sleep 30 & sleep 30");
    let start = Instant::now();
    let end = RealRunner.run(
        &script_call(&script),
        Some(b"x"),
        bounded(Duration::from_millis(300)),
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
fn c2_the_real_runner_kills_a_cli_flooding_stdout_and_keeps_the_prefix() {
    let (_dir, path) = private_dir();
    let script = runtime_script(
        &path,
        "printf 'ARC-REPLY'; while :; do printf 'xxxxxxxxxxxxxxxx'; done",
    );
    let start = Instant::now();
    let end = RealRunner.run(
        &script_call(&script),
        None,
        bounded(Duration::from_secs(20)),
        &AtomicBool::new(false),
    );
    let End::Overflow { stdout } = end else {
        panic!("{end:?}")
    };
    assert!(stdout.len() == 1000 && stdout.starts_with(b"ARC-REPLY"));
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn c2_a_detached_holder_of_the_output_does_not_stretch_the_call() {
    let (_dir, path) = private_dir();
    // A process in another process group keeps stdout open after the CLI exits.
    let script = runtime_script(&path, "set -m; sleep 30 & printf done; exit 0");
    let start = Instant::now();
    let end = RealRunner.run(
        &script_call(&script),
        None,
        bounded(Duration::from_secs(60)),
        &AtomicBool::new(false),
    );
    assert!(matches!(end, End::OutputHeld), "{end:?}");
    assert!(
        start.elapsed() < Duration::from_secs(15),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn c3_the_real_runner_holds_stdin_open_and_inherits_no_environment() {
    let (_dir, path) = private_dir();
    let script = runtime_script(&path, "head -c 5 >/dev/null; cat >/dev/null; printf closed");
    let end = RealRunner.run(
        &script_call(&script),
        Some(b"12345"),
        bounded(Duration::from_millis(500)),
        &AtomicBool::new(false),
    );
    assert!(matches!(end, End::TimedOut), "stdin stayed open: {end:?}");
    let script = runtime_script(&path, "env | sort | tr '\\n' ' '");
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
fn c4_the_real_runner_stops_at_the_cancel_flag_and_never_starts_after_it() {
    let (_dir, path) = private_dir();
    let marker = path.join("started");
    let script = runtime_script(&path, &format!("touch '{}'; sleep 30", marker.display()));
    let cancel = Arc::new(AtomicBool::new(false));
    let (flag, seen) = (Arc::clone(&cancel), marker.clone());
    let setter = std::thread::spawn(move || {
        // Cancel once the CLI is running (whatever the machine's load).
        while !seen.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        flag.store(true, Ordering::Relaxed);
    });
    let start = Instant::now();
    let end = RealRunner.run(
        &script_call(&script),
        Some(b"x"),
        bounded(Duration::from_secs(20)),
        &cancel,
    );
    setter.join().unwrap();
    assert!(matches!(end, End::Cancelled), "{end:?}");
    assert!(start.elapsed() < Duration::from_secs(5));
    std::fs::remove_file(&marker).unwrap();
    let end = RealRunner.run(
        &script_call(&script),
        Some(b"x"),
        bounded(Duration::from_secs(20)),
        &cancel,
    );
    assert!(matches!(end, End::Cancelled), "{end:?}");
    assert!(!marker.exists(), "nothing started after the cancel");
}

#[test]
fn c4_stop_all_kills_the_running_build_waits_for_its_removal_and_refuses_new_ones() {
    let engine = FakeEngine::working().with_blocking_builds(Duration::from_secs(60));
    let (dir, cfg) = build_with(&engine);
    let cache = dir.join("cache");
    let (cfg2, cache2) = (cfg.clone(), cache.clone());
    let thread =
        std::thread::spawn(move || build_component(SOURCE, &SourceGate::default(), &cache2, &cfg2));
    let start = Instant::now();
    while engine.builds_started() == 0 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(cfg.container().unwrap().stop_all(), Vec::<String>::new());
    // stop_all returned after the build removed its container.
    let job = engine.jobs("build")[0].clone();
    assert_eq!(engine.removed().last(), Some(&job));
    let e = thread.join().unwrap().unwrap_err();
    assert!(matches!(e, HostError::BuildCancelled), "{e}");
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "returned promptly"
    );
    // Refused: by the table, or (M5/02b, D60 d) by the build's own cancel flag, which is the
    // running job's flag and so was set by `stop_all`.
    let e = build_component(SOURCE, &SourceGate::default(), &cache, &cfg).unwrap_err();
    let refused =
        matches!(e, HostError::BuildCancelled) || e.to_string().contains("no container is started");
    assert!(refused, "{e}");
    let fresh = cfg.with_cancel(crate::function_build::BuildCancel::default());
    let e = build_component(SOURCE, &SourceGate::default(), &cache, &fresh).unwrap_err();
    assert!(e.to_string().contains("no container is started"), "{e}");
    assert_eq!(engine.builds_started(), 1);
}

#[test]
fn c4_stop_all_during_the_check_removes_the_probe() {
    let engine = FakeEngine::working().with_blocking("probe", Duration::from_secs(60));
    let jobs = ContainerJobs::default();
    let (_dir, path) = private_dir();
    let cfg = config(&path);
    let start = Instant::now();
    let result = std::thread::scope(|s| {
        let check = s.spawn(|| engine.check_in(&cfg, &jobs));
        while engine.started("probe") == 0 {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(jobs.stop_all(), Vec::<String>::new());
        check.join().unwrap()
    });
    assert!(
        matches!(result, Err(ContainerError::Interrupted)),
        "{result:?}"
    );
    assert_eq!(engine.removed(), engine.jobs("probe"));
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(matches!(
        engine.check_in(&cfg, &jobs),
        Err(ContainerError::Interrupted)
    ));
}

#[test]
fn a9_a_container_config_needs_no_host_toolchain() {
    let (_dir, path) = private_dir();
    let cfg = config(&path);
    assert!(matches!(
        cfg.toolchain(),
        Err(crate::ToolchainError::NotUsed)
    ));
    let e = build_component(SOURCE, &SourceGate::default(), &path.join("cache"), &cfg).unwrap_err();
    assert!(
        matches!(e, HostError::Toolchain(crate::ToolchainError::NotUsed)),
        "{e}"
    );
    let (dir, cfg) = build_with(&FakeEngine::working());
    build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap();
}

// ---- D: image and setup --------------------------------------------------------------------

#[test]
fn d1_d2_the_containerfile_pins_the_toolchain_and_its_base_by_a_real_digest() {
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
    assert!(
        digest.bytes().any(|b| b != b'0'),
        "the all-zero placeholder is not a pin"
    );
    assert_eq!(
        CONTAINERFILE
            .lines()
            .filter(|l| l.starts_with("FROM "))
            .count(),
        1
    );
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
    let (_dir, path) = private_dir();
    let ctx = path.join("ctx");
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
    let owned: Vec<(String, String)> = context_files()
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

// ---- Round 2 (reviewer-tests N1, m1-m4; rust r2-m1; security i3) ----------------------------

/// N1: the OOM count in the reply decides alone, through `build_component` and `classify`:
/// the engine is not asked and its `false` cannot turn the kill into compiler output.
#[test]
fn rt_b8_the_reply_oom_count_wins_over_the_engine_flag() {
    for stdout in [&b"ARC-REPLY failed 1 0\n"[..], b"ARC-REPLY ok 3 0\n"] {
        let (engine, result) = build_ending(stdout, b"false");
        let e = result.unwrap_err();
        assert!(matches!(e, HostError::ContainerOutOfMemory { .. }), "{e}");
        assert!(
            !engine.calls().iter().any(|c| c[0] == "container"),
            "engine not asked"
        );
    }
    let asked = std::cell::Cell::new(false);
    let r = report::classify(Some(0), b"ARC-REPLY ok 0 5\n\0asmX", b"", &limits(), || {
        asked.set(true);
        Some(true)
    });
    assert_eq!(r.unwrap(), b"\0asmX");
    assert!(!asked.get(), "a count of 0 decides too");
}

/// m1 (B9): a stderr flood is kept within twice the tail plus one read, and the tail is exact.
#[test]
fn rt_b9_a_stderr_flood_is_kept_within_twice_the_tail() {
    let data: Vec<u8> = (0..(1u32 << 20)).map(|i| (i % 251) as u8).collect();
    let mut peak = 0;
    let tail = crate::guest_build::drain_tail(std::io::Cursor::new(data.clone()), 1024, &mut peak);
    assert!(peak <= 2 * 1024 + 8192, "{peak}");
    assert_eq!(tail, data[data.len() - 1024..]);
}

/// m2 (C3): a frame larger than a pipe buffer reaches the CLI whole.
#[test]
fn rt_c3_a_large_frame_reaches_the_cli_whole() {
    let (_dir, path) = private_dir();
    let script = runtime_script(&path, "sleep 0.3; head -c 1048576 | wc -c");
    let frame = vec![120u8; 1 << 20];
    let end = RealRunner.run(
        &script_call(&script),
        Some(&frame),
        bounded(Duration::from_secs(20)),
        &AtomicBool::new(false),
    );
    let End::Exited {
        code: Some(0),
        stdout,
        ..
    } = end
    else {
        panic!("{end:?}")
    };
    assert_eq!(String::from_utf8_lossy(&stdout).trim(), "1048576");
}

/// m3 (C2): output that closes shortly after the CLI exits is drained, not cut.
#[test]
fn rt_c2_output_closing_shortly_after_exit_is_drained() {
    let (_dir, path) = private_dir();
    let script = runtime_script(&path, "(sleep 0.5; printf late >&2) >/dev/null & printf ok");
    let end = RealRunner.run(
        &script_call(&script),
        None,
        bounded(Duration::from_secs(20)),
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
    assert_eq!(
        (stdout.as_slice(), stderr.as_slice()),
        (&b"ok"[..], &b"late"[..])
    );
}

/// r2-m1: the pipes are read at full speed (20 MB of stderr is not throttled by the poll).
#[test]
fn rt_b9_a_stderr_flood_is_read_at_full_speed() {
    let (_dir, path) = private_dir();
    let script = runtime_script(&path, "head -c 20000000 /dev/zero >&2; printf ok");
    let start = Instant::now();
    let end = RealRunner.run(
        &script_call(&script),
        None,
        bounded(Duration::from_secs(20)),
        &AtomicBool::new(false),
    );
    assert!(matches!(end, End::Exited { code: Some(0), .. }), "{end:?}");
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
}

/// m4 (A6, A7): the `info` and `image inspect` templates are the ones the parsers expect.
#[test]
fn rt_a7_the_engine_is_asked_with_the_expected_templates() {
    let engine = FakeEngine::working();
    let (_dir, path) = private_dir();
    engine.check(&config(&path)).unwrap();
    let calls = engine.calls();
    let image = calls.iter().find(|c| c[0] == "image").unwrap();
    let want = format!("{{{{.Id}}}} {{{{index .Config.Labels \"{INPUTS_LABEL}\"}}}}");
    assert_eq!(
        image[..],
        ["image", "inspect", "--format", want.as_str(), IMAGE]
    );
    let info = calls.iter().find(|c| c[0] == "info").unwrap();
    assert_eq!(
        info[..],
        ["info", "--format", "{{.MemTotal}} {{.NCPU}} false"]
    );
    let podman = FakeEngine::working();
    let jobs = ContainerJobs::default();
    let runner = Box::new(Arc::clone(podman.runner()));
    let _ = ContainerBuild::check_with(
        runner,
        fake_runtime(Kind::Podman),
        &|_| None,
        &config(&path),
        &jobs,
    );
    let info = podman.calls().into_iter().find(|c| c[0] == "info").unwrap();
    let want = "{{.Host.MemTotal}} {{.Host.CPUs}} {{.Host.ServiceIsRemote}}";
    assert_eq!(info[..], ["info", "--format", want]);
}

/// Security i3: output held open past the CLI's exit is the engine's fault, never a
/// `BuildTimeout` fed to B; the container is still removed.
#[test]
fn rt_c2_output_held_after_exit_is_an_engine_error() {
    let engine = engine_with(on_run("build", || End::OutputHeld));
    let (dir, cfg) = build_with(&engine);
    let e = build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap_err();
    assert!(matches!(e, HostError::ContainerEngine(_)), "{e}");
    assert_eq!(engine.removed().last(), engine.jobs("build").last());
}

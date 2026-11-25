//! M5/02b (D60 d): a cancelled container build (B2), the leftover-container sweep (D2) and the
//! exact mount allowlist under `/proc`, `/sys` and `/dev` (D3).
#![allow(
    clippy::assert_is_empty,
    clippy::case_sensitive_file_extension_comparisons
)]

use super::*;

/// B2: a build whose own cancel flag is set (its future was dropped) has its runtime CLI
/// killed within a poll and its container removed by job identity; the blocking call returns
/// `BuildCancelled` within the bound (here the fake removal is instant, so well under 10 s).
#[test]
fn b2_a_cancelled_build_stops_its_container_by_job_identity() {
    let engine = FakeEngine::working().with_blocking_builds(Duration::from_secs(60));
    let (dir, cfg) = build_with(&engine);
    let cancel = crate::function_build::BuildCancel::default();
    let cfg = cfg.with_cancel(cancel.clone());
    let cache = dir.join("cache");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(build_component(
            SOURCE,
            &SourceGate::default(),
            &cache,
            &cfg,
        ));
    });
    let start = Instant::now();
    while engine.builds_started() == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no build started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "returned early"
    );
    let cancelled = Instant::now();
    cancel.cancel();
    let result = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("not stopped");
    assert!(cancelled.elapsed() < Duration::from_secs(10));
    assert!(
        matches!(result, Err(HostError::BuildCancelled)),
        "{result:?}"
    );
    let removed = engine.removed();
    assert_eq!(
        removed.last(),
        engine.jobs("build").last(),
        "removed by identity"
    );
    let name = crate::function_build::component_file_name(SOURCE);
    assert!(!dir.join("cache").join(name).exists());
}

/// B2: a build already cancelled starts no container; a removal the engine does not confirm
/// after a cancel is reported as in 02a C2, naming the job.
#[test]
fn b2_an_unconfirmed_removal_after_a_cancel_is_reported() {
    let engine = FakeEngine::working().with_blocking_builds(Duration::from_secs(60));
    let (dir, cfg) = build_with(&engine);
    engine
        .runner()
        .push(on("rm", || failed(1, b"engine on fire")));
    let cancel = crate::function_build::BuildCancel::default();
    cancel.cancel();
    let first = cfg.clone().with_cancel(cancel);
    let e =
        build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &first).unwrap_err();
    assert!(matches!(e, HostError::BuildCancelled), "{e:?}");
    assert_eq!(engine.builds_started(), 0);
    let cancel = crate::function_build::BuildCancel::default();
    let cfg = cfg.with_cancel(cancel.clone());
    let cache = dir.join("cache");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(build_component(
            SOURCE,
            &SourceGate::default(),
            &cache,
            &cfg,
        ));
    });
    let start = Instant::now();
    while engine.builds_started() == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no build started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    cancel.cancel();
    match rx
        .recv_timeout(Duration::from_secs(10))
        .expect("not stopped")
    {
        Err(HostError::ContainerRemovalUnconfirmed { job, cause }) => {
            assert_eq!(Some(&job), engine.jobs("build").last());
            assert_eq!(cause, "cancelled");
        }
        other => panic!("expected ContainerRemovalUnconfirmed, got {other:?}"),
    }
}

/// D2: every probe and build container carries the kind label and its creator's identity,
/// `<pid>@<start time>@<domain>` of this process.
#[test]
fn d2_every_container_is_labelled_with_its_creator() {
    let engine = FakeEngine::working();
    let (dir, cfg) = build_with(&engine);
    build_component(SOURCE, &SourceGate::default(), &dir.join("cache"), &cfg).unwrap();
    let me = creator::this_process();
    let (pid, start, domain) = creator::parse(me).unwrap();
    assert_eq!(pid, std::process::id());
    assert_ne!(start, creator::UNKNOWN, "the start time is readable here");
    assert_eq!(creator::start_time(pid).as_deref(), Some(start));
    assert_eq!(
        Some(domain),
        creator::domain(),
        "the domain is readable here"
    );
    assert_eq!(domain.len(), 16);
    let runs: Vec<Vec<String>> = (engine.calls().into_iter())
        .filter(|c| c[0] == "run")
        .collect();
    assert_eq!(runs.len(), 2, "the probe and the build");
    for run in runs {
        assert!(
            run.contains(&format!("--label={KIND_LABEL}=build")),
            "{run:?}"
        );
        assert!(
            run.contains(&format!("--label={CREATOR_LABEL}={me}")),
            "{run:?}"
        );
    }
}

/// D2: the creator label's parser accepts only `<pid>@<word>@<word>` with a pid above zero.
#[test]
fn d2_creator_labels_parse_strictly() {
    assert_eq!(creator::parse("42@123@ab"), Some((42, "123", "ab")));
    assert_eq!(
        creator::parse("42@Wed_Nov_25_10:00:00_2026@0123456789abcdef"),
        Some((42, "Wed_Nov_25_10:00:00_2026", "0123456789abcdef"))
    );
    for bad in [
        "",
        "42",
        "42@1",
        "@1@d",
        "0@1@d",
        "-1@1@d",
        "x@1@d",
        "42@@d",
        "42@1@",
        "42@a b@d",
        "42@a@b@c",
        "<no value>",
    ] {
        assert_eq!(creator::parse(bad), None, "{bad:?}");
    }
}

/// D2: liveness of real processes: this one is alive under its own label; under another start
/// time its pid counts as reused (a dead creator); an unknown start time counts as alive; a
/// reaped child's pid is dead; a malformed label counts as alive.
#[test]
fn d2_creator_liveness_tells_a_reused_pid_apart() {
    let me = creator::this_process();
    assert!(creator::alive(me));
    let pid = std::process::id();
    assert!(!creator::alive(&format!("{pid}@not-my-start@d")));
    assert!(creator::alive(&format!("{pid}@{}@d", creator::UNKNOWN)));
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let gone = child.id();
    child.wait().unwrap();
    assert!(
        !creator::alive(&format!("{gone}@1@d")),
        "a reaped child's pid"
    );
    assert!(creator::alive("garbage"));
}

/// D2 (reviewer-tests round 1, m3): start times tell processes apart: this process and pid 1
/// (started at boot) have readable, different start times, and a reading is stable.
#[test]
fn d2_start_times_differ_between_processes() {
    let me = creator::start_time(std::process::id()).expect("own start time");
    let init = creator::start_time(1).expect("pid 1 start time");
    assert!(!me.is_empty() && !init.is_empty());
    assert_ne!(me, init, "this process and pid 1 did not start together");
    assert_eq!(creator::start_time(std::process::id()), Some(me), "stable");
}

/// The sweep's `rm` calls (not the probe's `rm --force <job>`).
fn sweep_rms(engine: &FakeEngine) -> Vec<Vec<String>> {
    (engine.calls().into_iter())
        .filter(|c| c[0] == "rm" && c[1] != "--force")
        .collect()
}

/// An engine whose `ps` lists `listing`.
fn sweep_engine(listing: String) -> FakeEngine {
    let listing: &'static str = Box::leak(listing.into_boxed_str());
    engine_with(on("ps", move || exited(0, listing.as_bytes())))
}

/// This process's domain (the tests need it readable).
fn dom() -> &'static str {
    creator::domain().expect("this process's domain is readable here")
}

/// D2: removed: exited, labelled containers of this domain whose creator is gone (or whose pid
/// was reused). Left alone: one whose creator is alive, one from another pid namespace or host
/// (whatever its pid looks like here), one without a creator label, malformed lines. The `ps`
/// call asks only for exited containers with the kind label (running and unlabelled ones are
/// the engine's filter); the one `rm` has no `--force`.
#[test]
fn d2_the_sweep_removes_only_exited_containers_of_dead_creators() {
    let d = dom();
    let engine = sweep_engine(format!(
        "aaaa 100@1@{d}\nbbbb 200@2@{d}\ncccc \ndddd <no value>\nnot-hex 100@1@{d}\n\
         eeee 300@3@{d}\nffff 100@1@00000000other000\n"
    ));
    let (_dir, cfg) = build_with(&engine);
    let build = cfg.container().unwrap();
    // 100 is gone, 200 runs with the labelled start, 300 is a reused pid (another start).
    let alive = |label: &str| label.starts_with("200@2@");
    let removed = build.sweep_with(&alive, Duration::from_secs(5)).unwrap();
    assert_eq!(removed, ["aaaa", "eeee"], "ffff is another domain's");
    let calls = engine.calls();
    let ps = calls.iter().find(|c| c[0] == "ps").unwrap();
    let format = format!("{{{{.ID}}}} {{{{.Label \"{CREATOR_LABEL}\"}}}}");
    let kind = format!("label={KIND_LABEL}=build");
    assert_eq!(
        ps[..],
        [
            "ps",
            "--all",
            "--no-trunc",
            "--filter",
            kind.as_str(),
            "--filter",
            "status=exited",
            "--format",
            format.as_str(),
        ]
    );
    let rm = sweep_rms(&engine);
    assert_eq!(rm.len(), 1);
    assert_eq!(rm[0][..], ["rm", "aaaa", "eeee"], "one call, never --force");
}

/// Security m2, spec 6, Codex M6 (round 1): a live creator in another pid namespace sharing the
/// engine, whose pid here names no process, is not judged: its container stays.
#[test]
fn d2_the_sweep_leaves_another_namespaces_containers() {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let gone = child.id();
    child.wait().unwrap();
    let engine = sweep_engine(format!("aaaa {gone}@1@ffffffffffffffff\n"));
    let (_dir, cfg) = build_with(&engine);
    let removed = cfg.container().unwrap().sweep_leftovers().unwrap();
    assert_eq!(removed, Vec::<String>::new());
    assert_eq!(sweep_rms(&engine), Vec::<Vec<String>>::new());
}

/// D2 (reviewer-tests round 1, m2) through the public API and the real liveness: a container
/// whose label names this process's pid with another start time (a reused pid) is removed; one
/// labelled with this process is not.
#[test]
fn d2_the_public_sweep_removes_a_reused_pids_container() {
    let (pid, me) = (std::process::id(), creator::this_process());
    let engine = sweep_engine(format!("aaaa {pid}@not-my-start@{}\nbbbb {me}\n", dom()));
    let (_dir, cfg) = build_with(&engine);
    let removed = cfg.container().unwrap().sweep_leftovers().unwrap();
    assert_eq!(removed, ["aaaa"]);
}

/// D2: nothing to remove makes no `rm` call; one sweep removes at most 64; the `ps` call has
/// the short-call bounds.
#[test]
fn d2_the_sweep_is_bounded() {
    let d = dom();
    let engine = sweep_engine(format!("aaaa 200@2@{d}\n"));
    let (_dir, cfg) = build_with(&engine);
    let removed = cfg
        .container()
        .unwrap()
        .sweep_with(&|_| true, Duration::from_secs(5));
    assert_eq!(removed.unwrap(), Vec::<String>::new());
    assert_eq!(sweep_rms(&engine), Vec::<Vec<String>>::new());
    let recorded = engine.runner().recorded();
    let ps = recorded.iter().find(|r| r.call.args[0] == "ps").unwrap();
    assert_eq!(ps.bounds, CALL, "the bounded short call");
    let many: String = (0..100).fold(String::new(), |acc, i| {
        acc + &format!("{i:04x}aa {}@7@{d}\n", i + 1)
    });
    let engine = sweep_engine(many);
    let (_dir, cfg) = build_with(&engine);
    let removed = cfg
        .container()
        .unwrap()
        .sweep_with(&|_| false, Duration::from_secs(5));
    assert_eq!(removed.unwrap().len(), 64);
}

/// Codex M7 (round 1): the creator checks share one time budget, and each distinct label is
/// checked once: repeated labels cost one check; past the budget the rest stay, unchecked.
#[test]
fn d2_the_creator_checks_have_one_budget() {
    let d = dom();
    let mut listing: String = (0..50).fold(String::new(), |acc, i| {
        acc + &format!("{i:04x}aa 7@7@{d}\n")
    });
    listing += &(0..20).fold(String::new(), |acc, i| {
        acc + &format!("{i:04x}bb {}@1@{d}\n", i + 100)
    });
    let engine = sweep_engine(listing);
    let (_dir, cfg) = build_with(&engine);
    let checks = std::sync::atomic::AtomicUsize::new(0);
    let slow_dead = |label: &str| {
        checks.fetch_add(1, Ordering::Relaxed);
        if !label.starts_with("7@") {
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    };
    let start = Instant::now();
    let removed = (cfg.container().unwrap())
        .sweep_with(&slow_dead, Duration::from_millis(250))
        .unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    let checks = checks.load(Ordering::Relaxed);
    assert!(
        checks <= 5,
        "{checks} checks: one for the 50 repeats, a few slow ones"
    );
    assert!(
        removed.len() >= 50 && removed.len() < 70,
        "{}",
        removed.len()
    );
}

/// D2: an engine error in the sweep (the `ps` or the `rm`) is returned for the caller's
/// warning; nothing else is attempted.
#[test]
fn d2_an_engine_error_in_the_sweep_is_returned_not_retried() {
    let engine = engine_with(on("ps", || failed(1, b"daemon gone")));
    let (_dir, cfg) = build_with(&engine);
    let e = (cfg.container().unwrap())
        .sweep_with(&|_| false, Duration::from_secs(5))
        .unwrap_err();
    assert!(e.to_string().contains("daemon gone"), "{e}");
    assert!(sweep_rms(&engine).is_empty());
    let engine = sweep_engine(format!("aaaa 1@1@{}\n", dom()));
    let (_dir, cfg) = build_with(&engine);
    engine.runner().push(on("rm", || End::TimedOut));
    let swept = cfg
        .container()
        .unwrap()
        .sweep_with(&|_| false, Duration::from_secs(5));
    assert!(swept.is_err());
}

/// Codex M2 (round 1): a removal left unconfirmed by a cancelled build (whose caller is gone)
/// is kept for `take_unconfirmed`, once.
#[test]
fn b2_an_unconfirmed_removal_is_kept_for_take_unconfirmed() {
    let engine = FakeEngine::working().with_blocking_builds(Duration::from_secs(60));
    let (dir, cfg) = build_with(&engine);
    engine
        .runner()
        .push(on("rm", || failed(1, b"engine on fire")));
    let cancel = crate::function_build::BuildCancel::default();
    let build_cfg = cfg.clone().with_cancel(cancel.clone());
    let cache = dir.join("cache");
    let thread = std::thread::spawn(move || {
        let _ = build_component(SOURCE, &SourceGate::default(), &cache, &build_cfg);
    });
    let start = Instant::now();
    while engine.builds_started() == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no build started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    cancel.cancel();
    thread.join().unwrap();
    let container = cfg.container().unwrap();
    assert_eq!(container.take_unconfirmed(), engine.jobs("build"));
    assert_eq!(container.take_unconfirmed(), Vec::<String>::new());
}

/// D3: under `/proc`, `/sys` and `/dev` only the exact engine mounts pass, the colima run's
/// recorded mounts among them; anything else there is a refusal.
#[test]
fn d3_the_mount_allowlist_is_exact_under_proc_sys_and_dev() {
    let l = limits();
    // Recorded on colima (docker 29.5.2) for M5/02b: every mount point of a build container.
    let colima = [
        "/",
        "/proc",
        "/dev",
        "/dev/pts",
        "/sys",
        "/sys/fs/cgroup",
        "/dev/mqueue",
        "/dev/shm",
        "/scratch",
        "/tmp",
        "/etc/resolv.conf",
        "/etc/hostname",
        "/etc/hosts",
        "/proc/bus",
        "/proc/fs",
        "/proc/irq",
        "/proc/sys",
        "/proc/sysrq-trigger",
        "/proc/acpi",
        "/proc/interrupts",
        "/proc/kcore",
        "/proc/keys",
        "/proc/latency_stats",
        "/proc/scsi",
        "/proc/timer_list",
        "/sys/firmware",
    ];
    for point in colima.iter().chain(report::ENGINE_MOUNTS.iter()) {
        check_probe(&probe_with("mount", Some(point)), &l, 4)
            .unwrap_or_else(|e| panic!("{point}: {e}"));
    }
    for point in [
        "/proc/self",
        "/proc/1/root",
        "/proc/sys/kernel",
        "/sys/kernel/debug",
        "/sys/fs/cgroup/extra",
        "/dev/sda",
        "/dev/fuse",
        "/dev/shm/x",
        "/dev/pts/ptmx",
        "/proc/pressure",
        "/sys/fs/fuse/connections",
    ] {
        assert!(
            check_probe(&probe_with("mount", Some(point)), &l, 4).is_err(),
            "{point} passed"
        );
    }
}

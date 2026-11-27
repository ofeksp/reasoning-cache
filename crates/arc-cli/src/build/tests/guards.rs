//! Live-run guards (M5/02 A; D60, D58 c): a live build checks the container build environment
//! before the client is built, sweeps leftover containers and then reaches the client (M5/02b
//! C1: 02a's A10 refusal is lifted); the removed
//! `ARC_ALLOW_HOST_BUILD` is an error; a store directory that is or contains the signing key's
//! directory is refused. No test here builds a paid client or touches the real state
//! directory, even with a guard broken: every run goes through `run_with_key` with a key in a
//! temp directory and a fake container check, and stops at a refusal before the client (the
//! lookup records what it was asked), at the [`LIVE_VARS`] tripwire, or (replayed from an
//! empty directory) at a replay miss. `run`'s use of the real state base is tested through the
//! binary with a temporary `HOME` (`e2e_build_cli`).

use std::cell::Cell;

use arc_host::container::testing::FakeEngine;

use super::*;

const OPT_IN: &str = "ARC_ALLOW_HOST_BUILD";
/// The live variables, plus a tripwire: a bad `ARC_HTTP_TIMEOUT_SECS` makes the live client
/// fail before its budget guard (no ledger) and before any request, so a broken guard fails
/// these tests instead of reaching the network or the real state directory.
const LIVE_VARS: [(&str, &str); 4] = [
    ("ARC_LIVE", "1"),
    ("ANTHROPIC_API_KEY", "sk-ant-SENTINEL-not-a-real-key"),
    ("ARC_BUDGET_USD", "1"),
    ("ARC_HTTP_TIMEOUT_SECS", "tripwire"),
];
const LIVE_NAMES: [&str; 3] = ["ARC_LIVE", "ANTHROPIC_API_KEY", "ARC_BUDGET_USD"];

/// A directory with the three input files; the store is `<dir>/store`, not created.
fn live_args(dir: &Path) -> BuildArgs {
    for (name, text) in [("q", QUERY), ("t", TRANSCRIPT), ("g", GOLDEN)] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    BuildArgs {
        query: dir.join("q"),
        transcript: dir.join("t"),
        golden: dir.join("g"),
        store: Some(dir.join("store")),
        replay: None,
        primitives: false,
        embedder: crate::args::EmbedderSource::Gemma,
        embedding_dim: EMBEDDING_DIM,
        record_embeddings: None,
        trace: None,
        source_model: None,
        print_tests: false,
        judge_committee: 1,
    }
}

/// What a test run saw: the result, every variable looked up, whether the key step and the
/// container check ran, and the key directory.
struct Ran {
    result: Result<(), RunError>,
    asked: Vec<String>,
    keyed: bool,
    checked: bool,
}

/// `run` over `vars` with `check` as the container check and the key in a temp directory.
fn run_checked(args: &BuildArgs, vars: &[(&str, &str)], check: ContainerCheck<'_>) -> Ran {
    let keys = private_tempdir();
    run_full(
        args,
        vars,
        &keys.path().join("reasoning-cache"),
        check,
        &watch_signals,
    )
}

/// A container check that fails the test: replayed builds and refusals before it never call it.
fn no_check(_: &FunctionBuildConfig, _: &ContainerJobs) -> Result<ContainerBuild, ContainerError> {
    panic!("the container environment was checked")
}

/// [`run_checked`] with the key (and its directory) at `key_dir`.
fn run_full(
    args: &BuildArgs,
    vars: &[(&str, &str)],
    key_dir: &Path,
    check: ContainerCheck<'_>,
    signals: Signals<'_>,
) -> Ran {
    let asked = RefCell::new(Vec::new());
    let (keyed, checked) = (Cell::new(false), Cell::new(false));
    let lookup = |k: &str| {
        asked.borrow_mut().push(k.to_owned());
        vars.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| (*v).to_owned())
    };
    let key = || {
        keyed.set(true);
        let key = StoreKey::at(&key_dir.join("store.key")).map_err(|e| e.to_string())?;
        Ok(key)
    };
    let counted = |config: &FunctionBuildConfig, jobs: &ContainerJobs| {
        checked.set(true);
        check(config, jobs)
    };
    let result = run_with_key(args, &lookup, None, &key, &counted, signals, &loads);
    Ran {
        result,
        asked: asked.into_inner(),
        keyed: keyed.get(),
        checked: checked.get(),
    }
}

/// `run_full` for a replayed build into a store holding the key (C section).
fn run_keyed(
    args: &BuildArgs,
    vars: &[(&str, &str)],
    key_dir: &Path,
) -> (Result<(), RunError>, Vec<String>) {
    let ran = run_full(args, vars, key_dir, &no_check, &watch_signals);
    (ran.result, ran.asked)
}

/// Nothing of the run is left: no store, no key (its directory), no live variable read (so no
/// client, no ledger, no request).
#[track_caller]
fn assert_nothing_created(dir: &Path, ran: &Ran) {
    assert!(!dir.join("store").exists());
    assert!(!ran.keyed, "the store key was created");
    for name in LIVE_NAMES {
        assert!(
            !ran.asked.iter().any(|k| k == name),
            "{name} read: {:?}",
            ran.asked
        );
    }
}

// ---- A: the container build environment (M5/02, D60) ---------------------------------------

/// A3: `ARC_ALLOW_HOST_BUILD` set to any value is an error for a live build, before the
/// container check and the client; a replayed build ignores it.
#[test]
fn a3_the_removed_host_opt_in_is_an_error_for_a_live_build() {
    for value in ["1", "0", "", "yes", "\u{1b}1"] {
        for live in [true, false] {
            let dir = private_tempdir();
            let args = live_args(dir.path());
            let mut vars: Vec<(&str, &str)> = if live { LIVE_VARS.to_vec() } else { vec![] };
            vars.push((OPT_IN, value));
            let ran = run_checked(&args, &vars, &no_check);
            let e = ran.result.as_ref().unwrap_err();
            assert_eq!(e.code, 1);
            for needle in [
                "ARC_ALLOW_HOST_BUILD was removed in M5/02",
                "container",
                "scripts/container-image",
            ] {
                assert!(e.message.contains(needle), "{needle}: {}", e.message);
            }
            assert!(!e.message.chars().any(char::is_control), "{:?}", e.message);
            assert_nothing_created(dir.path(), &ran);
        }
    }
    // Replayed: the variable is not looked at; the build goes on to its replay miss.
    let dir = private_tempdir();
    let mut args = live_args(dir.path());
    let replay = dir.path().join("replay");
    std::fs::create_dir(&replay).unwrap();
    args.replay = Some(replay);
    let ran = run_checked(&args, &[(OPT_IN, "1")], &no_check);
    let e = ran.result.unwrap_err();
    assert!(!e.message.contains("removed"), "{}", e.message);
    assert!(!ran.asked.iter().any(|k| k == OPT_IN), "{:?}", ran.asked);
}

/// A4: each container refusal exits 1 naming the problem and the fix, before the client:
/// nothing is sent, no store, key or ledger is created.
#[test]
fn a4_each_container_refusal_creates_nothing_and_sends_nothing() {
    type Refusal = fn() -> ContainerError;
    let refusals: Vec<(Refusal, &str)> = vec![
        (|| ContainerError::NoRuntime, "colima"),
        (
            || ContainerError::BadRuntimeVar("docker".into()),
            "ARC_CONTAINER_RUNTIME must be an absolute path",
        ),
        (
            || ContainerError::RemoteEngine("tcp://1.2.3.4:2375".into()),
            "remote engines",
        ),
        (
            || ContainerError::Engine("`info` failed: no answer".into()),
            "colima start",
        ),
        (|| ContainerError::ImageMissing, "scripts/container-image"),
        (
            || ContainerError::ImageStale {
                found: "x".into(),
                expected: "y".into(),
            },
            "scripts/container-image",
        ),
        (
            || ContainerError::Isolation("pids limit".into()),
            "cgroup controllers",
        ),
        (
            || ContainerError::EngineMemory {
                have: 2 << 30,
                need: 6 << 30,
            },
            "colima start --memory",
        ),
    ];
    for (refusal, fix) in refusals {
        let dir = private_tempdir();
        let args = live_args(dir.path());
        let check = |_: &FunctionBuildConfig, _: &ContainerJobs| Err(refusal());
        let ran = run_checked(&args, &LIVE_VARS, &check);
        let e = ran.result.as_ref().unwrap_err();
        assert_eq!(e.code, 1);
        assert!(e.message.contains(fix), "{fix}: {}", e.message);
        assert!(
            e.message.contains("container build environment"),
            "{}",
            e.message
        );
        assert!(e.message.contains("nothing was sent"), "{}", e.message);
        assert!(ran.checked);
        assert_nothing_created(dir.path(), &ran);
    }
}

/// A1, A9; M5/02b C1, D2: with a fully working (fake) container environment the live path
/// checks it for a container config that resolved no host toolchain, sweeps leftover
/// containers once and then **reaches the client**: the live variables are read and the
/// client's tripwire (a bad `ARC_HTTP_TIMEOUT_SECS`) stops it before its budget guard and any
/// request. No store or key is created; no build container started.
#[test]
fn c1_a_working_container_environment_reaches_the_client() {
    let engine = FakeEngine::working();
    let dir = private_tempdir();
    let args = live_args(dir.path());
    let seen = RefCell::new(None);
    let check = |config: &FunctionBuildConfig, jobs: &ContainerJobs| {
        *seen.borrow_mut() = Some(matches!(
            config.toolchain(),
            Err(arc_host::ToolchainError::NotUsed)
        ));
        engine.check_in(config, jobs)
    };
    let ran = run_checked(&args, &LIVE_VARS, &check);
    let e = ran.result.as_ref().unwrap_err();
    assert_eq!(e.code, 1);
    assert!(e.message.contains("live client"), "{}", e.message);
    assert!(e.message.contains("ARC_HTTP_TIMEOUT_SECS"), "{}", e.message);
    for stale in ["D55 e", "refused until", "M5/02b"] {
        assert!(!e.message.contains(stale), "{stale}: {}", e.message);
    }
    // The tripwire stops the client before its budget guard (`ARC_BUDGET_USD`).
    for name in ["ARC_LIVE", "ANTHROPIC_API_KEY", "ARC_HTTP_TIMEOUT_SECS"] {
        assert!(
            ran.asked.iter().any(|k| k == name),
            "{name}: {:?}",
            ran.asked
        );
    }
    assert_eq!(*seen.borrow(), Some(true), "A9: no host toolchain resolved");
    assert!(!dir.path().join("store").exists());
    assert!(!ran.keyed, "the key comes after the client");
    // A8: the probe ran; D2: one sweep (`ps`), before the client; no build container.
    assert_eq!(engine.started("probe"), 1, "{:?}", engine.calls());
    let ps = engine.calls().into_iter().filter(|c| c[0] == "ps").count();
    assert_eq!(ps, 1, "{:?}", engine.calls());
    assert_eq!(engine.builds_started(), 0);
}

/// M5/02b D2: an engine error during the sweep is only a warning: the run still reaches the
/// client, as above.
#[test]
fn d2_a_sweep_engine_error_does_not_stop_the_build() {
    let engine = FakeEngine::working().with_failing("ps");
    let dir = private_tempdir();
    let args = live_args(dir.path());
    let check = |c: &FunctionBuildConfig, j: &ContainerJobs| engine.check_in(c, j);
    let ran = run_checked(&args, &LIVE_VARS, &check);
    let e = ran.result.as_ref().unwrap_err();
    assert!(e.message.contains("live client"), "{}", e.message);
    assert!(ran.asked.iter().any(|k| k == "ARC_LIVE"), "{:?}", ran.asked);
    assert!(
        engine.calls().iter().any(|c| c[0] == "ps"),
        "the failing sweep ran"
    );
}

/// A1: the live config builds in the checked container (every candidate and the D52 f probe
/// go through `build_component` with it).
#[test]
fn a1_the_live_config_builds_in_the_container() {
    let engine = FakeEngine::working();
    let dir = private_tempdir();
    let config = live_build_config(
        &dir.path().join("store"),
        &|_| None,
        &|c, j| engine.check_in(c, j),
        &ContainerJobs::default(),
    )
    .unwrap();
    let container = config.container().expect("container mode");
    assert_eq!(container.image_id(), engine_image_id(&engine));
    let built = arc_host::build_component(
        "pub fn run() -> Result<(), String> {\n    Ok(())\n}\n",
        &arc_host::SourceGate::default(),
        &dir.path().join("cache"),
        &config,
    )
    .unwrap();
    assert!(built.bytes.starts_with(b"\0asm"));
    assert_eq!(engine.builds_started(), 1);
}

/// The image ID the fake engine's `image inspect` reported.
fn engine_image_id(engine: &FakeEngine) -> String {
    let calls = engine.calls();
    let run = calls.iter().find(|c| c[0] == "run").unwrap();
    run.iter()
        .find(|a| a.starts_with("sha256:"))
        .unwrap()
        .clone()
}

/// A2: a replayed build never checks (looks for, runs or inspects) a container runtime: the
/// check panics if called; the run goes on to its replay miss.
#[test]
fn a2_a_replayed_build_never_touches_the_container_runtime() {
    let dir = private_tempdir();
    let mut args = live_args(dir.path());
    let replay = dir.path().join("replay");
    std::fs::create_dir(&replay).unwrap();
    args.replay = Some(replay);
    let ran = run_checked(&args, &[], &no_check);
    assert!(!ran.checked);
    let e = ran.result.unwrap_err();
    assert!(!e.message.contains("container"), "{}", e.message);
    assert!(
        !ran.asked
            .iter()
            .any(|k| k == arc_host::container::RUNTIME_VAR)
    );
}

/// Order (D53): the inputs and the store path are checked before the container environment.
#[test]
fn inputs_and_store_path_are_checked_before_the_container() {
    let dir = private_tempdir();
    let mut args = live_args(dir.path());
    args.store = Some(dir.path().join("a\u{1f}b"));
    let ran = run_checked(&args, &[], &no_check);
    assert!(
        ran.result
            .unwrap_err()
            .message
            .contains("control character")
    );
    let mut args = live_args(dir.path());
    args.query = dir.path().join("missing");
    let ran = run_checked(&args, &[], &no_check);
    assert!(ran.result.unwrap_err().message.contains("--query"));
}

const ECHO: &str = "pub fn run() -> Result<(), String> {\n    Ok(())\n}\n";

/// Waits (at most 10 s) until `engine` started a container running `entry.sh <mode>`.
fn wait_started(engine: &FakeEngine, mode: &str) {
    let start = std::time::Instant::now();
    while engine.started(mode) == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no {mode} started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// C4: after the interrupt `stop_then_drain` kills and removes the running build's container
/// **before** the runtime drains, so dropping the runtime (which waits for the blocked build
/// task) returns at once instead of after the build's 60 s; no new container starts after.
#[test]
fn c4_an_interrupt_stops_the_running_container_build_before_the_runtime_drains() {
    let engine = FakeEngine::working().with_blocking_builds(Duration::from_secs(60));
    let dir = private_tempdir();
    let check = |c: &FunctionBuildConfig, j: &ContainerJobs| engine.check_in(c, j);
    let jobs = ContainerJobs::default();
    let config = live_build_config(&dir.path().join("store"), &|_| None, &check, &jobs).unwrap();
    let container = config.container().cloned();
    let cache = dir.path().join("cache");
    let runtime = tokio::runtime::Builder::new_multi_thread().build().unwrap();
    let (task_config, task_cache) = (config.clone(), cache.clone());
    let task = runtime.spawn_blocking(move || {
        arc_host::build_component(
            ECHO,
            &arc_host::SourceGate::default(),
            &task_cache,
            &task_config,
        )
    });
    wait_started(&engine, "build");
    let start = std::time::Instant::now();
    assert_eq!(
        stop_then_drain(runtime, container.as_ref()),
        None,
        "removal confirmed"
    );
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    drop(task);
    assert_eq!(engine.removed().last(), engine.jobs("build").last());
    let again = arc_host::build_component(ECHO, &arc_host::SourceGate::default(), &cache, &config);
    assert!(again.is_err());
    assert_eq!(engine.builds_started(), 1);
    // A removal that is not confirmed is named.
    assert_eq!(
        unconfirmed_note(&["arc-build-x".to_owned()]).unwrap(),
        "; removing container(s) arc-build-x was not confirmed: they may still be running"
    );
}

/// C4: a signal during the container checks stops and removes the probe container and ends
/// the run with exit 130; nothing is created or sent.
#[test]
fn c4_an_interrupt_during_the_container_checks_removes_the_probe() {
    let engine = FakeEngine::working().with_blocking("probe", Duration::from_secs(60));
    let dir = private_tempdir();
    let check = |c: &FunctionBuildConfig, j: &ContainerJobs| engine.check_in(c, j);
    let signal = || (engine.started("probe") > 0).then_some("SIGINT");
    let start = std::time::Instant::now();
    let e = preflight(&dir.path().join("store"), &|_| None, &check, &signal).unwrap_err();
    assert_eq!(e.code, INTERRUPTED);
    assert!(
        e.message
            .contains("interrupted (SIGINT) during the container checks"),
        "{}",
        e.message
    );
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(engine.removed(), engine.jobs("probe"));
    assert!(!dir.path().join("store").exists());
    // Without a signal the checks pass.
    let engine = FakeEngine::working();
    let check = |c: &FunctionBuildConfig, j: &ContainerJobs| engine.check_in(c, j);
    preflight(&dir.path().join("store"), &|_| None, &check, &|| None).unwrap();
}

/// Round 2 m6 (C4): through `run_with_key`, the first signal during the container checks
/// reaches `preflight` (the installed handler's receiver is polled): the probe is removed and
/// the run exits 130 before the sweep and the client; nothing is created or sent.
#[test]
fn c4_run_with_key_polls_the_signal_during_the_container_checks() {
    let engine = FakeEngine::working().with_blocking("probe", Duration::from_secs(60));
    let dir = private_tempdir();
    let args = live_args(dir.path());
    let check = |c: &FunctionBuildConfig, j: &ContainerJobs| engine.check_in(c, j);
    let signals = || {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let engine = engine.clone();
        std::thread::spawn(move || {
            wait_started(&engine, "probe");
            let _ = tx.send("SIGINT");
        });
        Ok(rx)
    };
    let start = std::time::Instant::now();
    let ran = run_full(
        &args,
        &LIVE_VARS,
        &dir.path().join("keys"),
        &check,
        &signals,
    );
    let e = ran.result.as_ref().unwrap_err();
    assert_eq!(e.code, INTERRUPTED, "{}", e.message);
    assert!(
        e.message.contains("during the container checks"),
        "{}",
        e.message
    );
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(engine.removed(), engine.jobs("probe"));
    assert_nothing_created(dir.path(), &ran);
}
// ---- C: the store must not hold the signing key (D58 c) -------------------------------------

/// `<dir>/st<U+202E>ate/reasoning-cache`, created as `StoreKey::user` creates it.
fn key_dir_in(dir: &Path) -> PathBuf {
    let key_dir = dir.join("st\u{202e}ate").join("reasoning-cache");
    std::fs::create_dir_all(&key_dir).unwrap();
    key_dir
}

/// `check_store_holds_no_key` with the key at `<key_dir>/store.key` (created if missing).
fn checked_in(store: &Path, key_dir: &Path) -> Result<(), String> {
    let key = StoreKey::at(&key_dir.join("store.key")).unwrap();
    check_store_holds_no_key(store, &key)
}

#[track_caller]
fn assert_key_refusal(store: &Path, key_dir: &Path) {
    let e = checked_in(store, key_dir).unwrap_err();
    assert!(
        e.contains("would contain the signing key") && e.contains("pass another --store DIR"),
        "{}: {e}",
        store.display()
    );
    assert!(
        e.contains(&display_safe(&store.display().to_string())),
        "{e}"
    );
    assert!(!e.contains('\u{202e}'), "{e:?}");
}

/// C1: the key directory, an ancestor, through a symlinked store or a symlinked ancestor,
/// with a trailing `/` or `.`, and `..` in the key directory's own path (rust m1), all
/// refused by identity.
#[test]
fn c1_a_store_that_is_or_contains_the_key_directory_is_refused() {
    let dir = private_tempdir();
    let key_dir = key_dir_in(dir.path());
    let base = key_dir.parent().unwrap().to_path_buf();
    let links = dir.path().join("links");
    std::fs::create_dir(&links).unwrap();
    std::os::unix::fs::symlink(&key_dir, links.join("to-key")).unwrap();
    std::os::unix::fs::symlink(&base, links.join("to-base")).unwrap();
    std::os::unix::fs::symlink(dir.path(), links.join("to-dir")).unwrap();
    let mut slash = key_dir.as_os_str().to_owned();
    slash.push("/");
    for store in [
        key_dir.clone(),
        PathBuf::from(slash),
        key_dir.join("."),
        base.clone(),
        base.join("."),
        dir.path().to_path_buf(),
        PathBuf::from("/"),
        links.join("to-key"),
        links.join("to-base"),
        links.join("to-base").join("reasoning-cache"),
        links.join("to-dir").join("st\u{202e}ate"),
    ] {
        assert_key_refusal(&store, &key_dir);
    }
    let detour = dir.path().join("links/../st\u{202e}ate/reasoning-cache");
    assert_key_refusal(&base, &detour);
    assert_key_refusal(&key_dir, &detour);
}

/// C1 (security minor-2, Codex 1): a dangling symlink whose target has `..`, under a key base
/// that does not exist before the run. Once `StoreKey::user` has created the key directory,
/// the kernel resolves the store to it and the identity check refuses it.
#[test]
fn c1_a_symlink_with_a_parent_component_is_resolved_by_the_kernel() {
    let dir = private_tempdir();
    let d = dir.path();
    std::fs::create_dir(d.join("share")).unwrap();
    std::fs::create_dir(d.join("links")).unwrap();
    std::os::unix::fs::symlink(d.join("share"), d.join("links/lnk")).unwrap();
    std::os::unix::fs::symlink("lnk/../state", d.join("links/L")).unwrap();
    let store = d.join("links/L/reasoning-cache");
    assert!(!store.exists());
    let key_dir = d.join("state/reasoning-cache");
    std::fs::create_dir_all(&key_dir).unwrap();
    assert_key_refusal(&store, &key_dir);
    assert_key_refusal(&d.join("links/L"), &key_dir);
}

/// C1/C2 (tests m1, Codex 2): case, long-s and NFD aliases of key-directory components that
/// did not exist before the run. Where the filesystem makes the alias the same directory
/// (APFS), it is refused; where it does not, it is another directory and accepted.
#[test]
fn c1_case_and_unicode_aliases_are_refused_where_they_are_the_key_directory() {
    let dir = private_tempdir();
    let key_dir = dir.path().join("caf\u{e9}-state/reasoning-cache");
    std::fs::create_dir_all(&key_dir).unwrap();
    for alias in [
        dir.path().join("caf\u{e9}-state/rea\u{17f}oning-cache"),
        dir.path().join("caf\u{e9}-state/REASONING-CACHE"),
        dir.path().join("cafe\u{301}-state/reasoning-cache"),
        dir.path().join("CAFE\u{301}-STATE"),
    ] {
        if std::fs::metadata(&alias).is_ok() {
            assert_key_refusal(&alias, &key_dir);
        } else {
            checked_in(&alias, &key_dir).unwrap_or_else(|e| panic!("{}: {e}", alias.display()));
        }
    }
}

/// C2: the default store, any other path inside the key directory or beside it, and a store
/// that does not exist yet are accepted.
#[test]
fn c2_stores_beside_or_inside_the_key_directory_are_accepted() {
    let dir = private_tempdir();
    let key_dir = key_dir_in(dir.path());
    let base = key_dir.parent().unwrap().to_path_buf();
    let caches = key_dir.join("caches");
    std::fs::create_dir_all(caches.join("existing")).unwrap();
    std::fs::create_dir_all(base.join("sibling")).unwrap();
    for store in [
        default_store_dir(&base, QUERY),
        caches.join("existing"),
        caches.clone(),
        key_dir.join("other/store"),
        base.join("sibling"),
        base.join("reasoning-cache-2"),
        dir.path().join("elsewhere"),
    ] {
        checked_in(&store, &key_dir).unwrap_or_else(|e| panic!("{}: {e}", store.display()));
    }
}

/// C1: an error other than "not found" while looking at the store or the key directory is a
/// refusal, never an acceptance.
#[test]
fn c1_a_store_that_cannot_be_checked_is_refused() {
    let dir = private_tempdir();
    let key_dir = key_dir_in(dir.path());
    let file = dir.path().join("file");
    std::fs::write(&file, "x").unwrap();
    let e = checked_in(&file.join("store"), &key_dir).unwrap_err();
    assert!(e.contains("cannot check"), "{e}");
    // A `..` component (normally refused earlier by `check_store_path`) says so.
    let e = checked_in(&key_dir.join("new/.."), &key_dir).unwrap_err();
    assert!(e.contains("`..` component, which is not allowed"), "{e}");
    // The key's directory removed after the key was read: its parent is still refused
    // (where the OS still resolves `..` of the removed directory) or the walk fails; either
    // way a refusal.
    let gone = dir.path().join("gone");
    let key = StoreKey::at(&gone.join("store.key")).unwrap();
    std::fs::remove_dir_all(&gone).unwrap();
    let e = check_store_holds_no_key(dir.path(), &key).unwrap_err();
    assert!(e.contains("pass another --store DIR"), "{e}");
}

/// C1 through `run`: a replayed build into the key directory or an ancestor is refused after
/// the key exists and before the build: no lock file and no manifest (the replay directory is
/// empty, so a build that started would fail with a replay miss instead).
#[test]
fn c1_run_refuses_a_store_holding_the_key_before_the_build() {
    let dir = private_tempdir();
    let replay = dir.path().join("replay");
    std::fs::create_dir(&replay).unwrap();
    let keys = dir.path().join("keys");
    let key_dir = keys.join("reasoning-cache");
    for store in [key_dir.clone(), keys.clone()] {
        let mut args = live_args(dir.path());
        args.replay = Some(replay.clone());
        args.store = Some(store.clone());
        let (result, _) = run_keyed(&args, &[], &key_dir);
        let e = result.unwrap_err();
        assert!(
            e.message.contains("would contain the signing key"),
            "{}",
            e.message
        );
        assert!(key_dir.join("store.key").is_file());
        assert!(!store.join(arc_build::LOCK_FILE).exists());
        assert!(!store.join(MANIFEST_FILE).exists());
    }
}

/// Review round 2 (tests m5): the key directory's path is canonicalized before the identity
/// walk, so a parent of its real location, reached only through a symlinked ancestor, is
/// refused.
#[test]
fn c1_an_ancestor_of_the_real_key_dir_behind_a_symlink_is_refused() {
    let dir = private_tempdir();
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("real/state/reasoning-cache")).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("real"), dir.path().join("home")).unwrap();
    let key_dir = dir.path().join("home/state/reasoning-cache");
    assert_key_refusal(&elsewhere, &key_dir);
}

// ---- M5/02b round 1 ---------------------------------------------------------------------------

/// M5/02b A3 (tests n2, round 2): a store refused for leftover components says how to proceed.
#[test]
fn a_store_with_leftover_components_names_the_remedy() {
    let failure = BuildFailure {
        error: BuildError::LeftoverComponents {
            dir: PathBuf::from("/s/store"),
            count: 2,
        },
        attempts: 0,
        spent: MicroUsd::ZERO,
        reserved: MicroUsd::ZERO,
        usage: arc_build::PipelineUsage::default(),
        summary: Box::new(BuildSummary::for_tests()),
    };
    let text = failure_text(&failure);
    assert!(text.contains("2 component file(s)"), "{text}");
    assert!(
        text.contains("pass another --store DIR, or remove /s/store (or its .wasm files)"),
        "{text}"
    );
}

/// Spec 4, tests m5 (round 1): the second signal exits at once with 130 after saying so; the
/// first only prints the stopping line and is handed on. One signal alone never exits.
#[tokio::test]
async fn a_second_signal_exits_130_naming_it() {
    let said = std::sync::Mutex::new(Vec::<String>::new());
    let code = std::sync::Mutex::new(None);
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let (first_tx, first_rx) = tokio::sync::oneshot::channel();
    tx.send("SIGINT").await.unwrap();
    tx.send("SIGTERM").await.unwrap();
    let say = |s: &str| said.lock().unwrap().push(s.to_owned());
    let exit = |c| *code.lock().unwrap() = Some(c);
    relay_signals(rx, first_tx, say, exit).await;
    assert_eq!(first_rx.await.unwrap(), "SIGINT");
    let said = said.into_inner().unwrap();
    assert_eq!(said[0], STOPPING);
    assert!(
        said[1].contains("SIGTERM again: exiting now without cleanup"),
        "{said:?}"
    );
    assert_eq!(code.into_inner().unwrap(), Some(i32::from(INTERRUPTED)));
    // One signal, then no more: no exit.
    let code = std::sync::Mutex::new(None);
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let (first_tx, _first_rx) = tokio::sync::oneshot::channel();
    tx.send("SIGINT").await.unwrap();
    drop(tx);
    relay_signals(rx, first_tx, |_| {}, |c| *code.lock().unwrap() = Some(c)).await;
    assert_eq!(code.into_inner().unwrap(), None);
}

/// Codex M2 (round 1): a container removal left unconfirmed by a build that was abandoned
/// (here cancelled, as the deadline's drop does) is still reported, naming the job, once the
/// runtime has drained without an interrupt.
#[test]
fn an_unconfirmed_removal_after_the_deadline_is_reported() {
    let engine = FakeEngine::working().with_blocking_builds(Duration::from_secs(60));
    let dir = private_tempdir();
    let check = |c: &FunctionBuildConfig, j: &ContainerJobs| engine.check_in(c, j);
    let config = live_build_config(
        &dir.path().join("store"),
        &|_| None,
        &check,
        &ContainerJobs::default(),
    )
    .unwrap();
    let _ = engine.clone().with_failing("rm");
    let container = config.container().cloned();
    let cancel = arc_host::function_build::BuildCancel::default();
    let config = config.with_cancel(cancel.clone());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let cache = dir.path().join("cache");
    runtime.spawn_blocking(move || {
        let source = "pub fn run() -> Result<(), String> {\n    Ok(())\n}\n";
        let _ =
            arc_host::build_component(source, &arc_host::SourceGate::default(), &cache, &config);
    });
    wait_started(&engine, "build");
    cancel.cancel();
    let note = drain_then_report(runtime, container.as_ref()).expect("no note");
    let job = engine.jobs("build").pop().unwrap();
    assert!(note.contains(&job), "{note}");
    assert!(note.contains("not confirmed"), "{note}");
    // Nothing left to report a second time.
    assert_eq!(container.unwrap().take_unconfirmed(), Vec::<String>::new());
}

// ---- D63 g: the embedder before the container probe and the client (M5/05 B4) -------------

/// B4: a live build whose embedder cannot be set up (here `ARC_GEMMA_DIR` names an empty
/// directory: no weights) stops at the embedder step, through the real setup: the fake engine
/// records no call at all (no probe), no live variable is read (no client, no ledger), no key
/// or store exists. With an embedder that loads the same run reaches the probe, so the order is
/// what is tested, not a refusal that happens to come first.
#[test]
fn b4_a_live_build_without_weights_stops_before_the_probe() {
    let engine = FakeEngine::working();
    let dir = private_tempdir();
    let weights = dir.path().join("no-weights");
    std::fs::create_dir(&weights).unwrap();
    let args = live_args(dir.path());
    let weights_text = weights.to_str().unwrap().to_owned();
    let mut vars = LIVE_VARS.to_vec();
    vars.push((embedder::GEMMA_DIR_ENV, &weights_text));
    let check = |config: &FunctionBuildConfig, jobs: &ContainerJobs| engine.check_in(config, jobs);
    let asked = RefCell::new(Vec::new());
    let lookup = |k: &str| {
        asked.borrow_mut().push(k.to_owned());
        vars.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| (*v).to_owned())
    };
    let keys = private_tempdir();
    let keyed = Cell::new(false);
    let key = || {
        keyed.set(true);
        StoreKey::at(&keys.path().join("store.key")).map_err(|e| e.to_string())
    };
    let e = run_with_key(
        &args,
        &lookup,
        None,
        &key,
        &check,
        &watch_signals,
        &embedder::setup,
    )
    .unwrap_err();
    assert_eq!(e.code, 1, "{}", e.message);
    if cfg!(all(
        feature = "gemma",
        not(all(target_arch = "aarch64", target_os = "linux"))
    )) {
        assert!(e.message.contains(&weights_text), "{}", e.message);
        assert!(
            e.message.contains("scripts/fetch-model.sh"),
            "{}",
            e.message
        );
    } else {
        assert!(e.message.contains("`gemma` feature"), "{}", e.message);
    }
    assert!(engine.calls().is_empty(), "{:?}", engine.calls());
    assert!(!keyed.get(), "the store key was created");
    assert!(!dir.path().join("store").exists());
    for name in LIVE_NAMES {
        assert!(!asked.borrow().iter().any(|k| k == name), "{name} read");
    }

    // The same run with an embedder that loads goes on to the probe.
    let ran = run_checked(&args, &LIVE_VARS, &check);
    assert!(ran.checked);
    assert_eq!(engine.started("probe"), 1, "{:?}", engine.calls());
}

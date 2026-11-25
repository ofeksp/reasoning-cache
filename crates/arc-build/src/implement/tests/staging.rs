//! M5/02b (D60 d): a candidate is published only at acceptance (A2), an existing component is
//! reused, not rebuilt (A3), a conflicting entry is a host fault (A1), and the probe publishes
//! nothing.
#![allow(
    clippy::assert_is_empty,
    clippy::case_sensitive_file_extension_comparisons
)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use arc_host::function_build::{component_file_name, publish_component};

use super::*;

/// Candidate builds per cache directory (each test has its own), counted by [`counting`].
static BUILDS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

fn builds(cache: &Path) -> usize {
    BUILDS.lock().unwrap().get(cache).copied().unwrap_or(0)
}

/// `memo_build`, counting its calls per cache directory.
fn counting(
    source: &str,
    gate: &SourceGate,
    cache: &Path,
    config: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    *BUILDS.lock().unwrap().entry(cache.to_owned()).or_default() += 1;
    memo_build(source, gate, cache, config)
}

/// Returns only the Wasm magic for `MODAL_RS`'s `quiet` variant (never compiles), else builds.
fn magic_only(
    source: &str,
    gate: &SourceGate,
    cache: &Path,
    config: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    if source.contains("MAGIC-ONLY-SENTINEL") {
        let mut built = memo_build(ADD_RS, gate, cache, config)?;
        built.path = wasm_path(cache, source);
        built.bytes = b"\0asm".to_vec();
        built.digest = ComponentDigest(Sha256::digest(&built.bytes).into());
        return Ok(built);
    }
    memo_build(source, gate, cache, config)
}

/// The `.wasm` files in `dir`, sorted.
fn components_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".wasm"))
        .collect();
    names.sort();
    names
}

/// A2: candidates that fail a check (a guest error) or the judge leave no file under a
/// component name; only the accepted one is published, exactly the bytes the build returned.
#[tokio::test]
async fn a2_only_the_accepted_candidate_is_published() {
    let env = env();
    let judged = format!("{ADD_RS}\n// JUDGED-OUT-SENTINEL\n");
    let replies = [
        modal("err"),
        helper_reply(&judged, &json!(3), &json!(4)),
        add_reply(),
    ];
    let replies: Vec<&str> = replies.iter().map(String::as_str).collect();
    let o = run("add", &replies, &[&fail(&["wrong"]), PASS], cfg(3, 0), &env).await;
    let c = o.result.unwrap();
    assert_eq!(c.iterations, 3);
    assert_eq!(o.j.len(), 2, "J judged the second and the third");
    assert_eq!(
        components_in(env.cache.path()),
        [component_file_name(ADD_RS)]
    );
    let shared = memo_build(
        ADD_RS,
        &SourceGate::default(),
        env.cache.path(),
        &build_config(),
    );
    assert_eq!(std::fs::read(&c.component).unwrap(), shared.unwrap().bytes);
}

/// A2 (spec review M5): a build that returns only the Wasm magic never reaches the store,
/// whatever the compile error is classified as; nor does anything of a loop that accepts
/// nothing, or the probe after a failed build.
#[tokio::test]
async fn a2_magic_bytes_an_exhausted_loop_and_the_probe_publish_nothing() {
    let mut env = env();
    env.build_fn = magic_only;
    let magic = format!("{ADD_RS}\n// MAGIC-ONLY-SENTINEL\n");
    let replies = [helper_reply(&magic, &json!(3), &json!(4)), modal("err")];
    let replies: Vec<&str> = replies.iter().map(String::as_str).collect();
    let o = run("add", &replies, &[], cfg(2, 0), &env).await;
    assert!(o.result.is_err(), "{:?}", o.result.map(|c| c.iterations));
    assert!(components_in(env.cache.path()).is_empty());
    // A failed build (fed back after the probe builds): still nothing in the store.
    env.build_fn = failing_then_probe;
    let o = run("add", &[&add_reply()], &[], cfg(1, 0), &env).await;
    exhausted(o.result, 1);
    assert!(
        std::fs::read_dir(env.cache.path())
            .unwrap()
            .next()
            .is_none(),
        "the probe wrote into the store"
    );
}

/// A candidate build fails as B's code would; the probe source builds.
fn failing_then_probe(
    source: &str,
    gate: &SourceGate,
    cache: &Path,
    config: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    if source == PROBE_RS {
        return memo_build(source, gate, cache, config);
    }
    Err(HostError::GuestBuild(
        "error[E0425]: cannot find value".to_owned(),
    ))
}

/// A3 (amended; security round 1 M1, Codex blocker 1): a file under a component name that
/// this environment did not publish is never reused, here a different source's real component
/// (`MODAL_RS`'s) planted under `ADD_RS`'s name: `ADD_RS` is built (one build), and publishing
/// it at acceptance finds other bytes, a host fault; nothing is registered and the planted
/// file is left as it was. (Through `build_cache` such a store is refused before any call,
/// `driver::tests::d6_…`.)
#[tokio::test]
async fn a3_a_planted_component_is_never_reused() {
    let mut env = env();
    env.build_fn = counting;
    let gate = SourceGate::default();
    let modal = memo_build(MODAL_RS, &gate, env.cache.path(), &build_config()).unwrap();
    let path = wasm_path(env.cache.path(), ADD_RS);
    std::fs::write(&path, &modal.bytes).unwrap();
    let o = run("add", &[&add_reply()], &[PASS], cfg(3, 0), &env).await;
    match o.result {
        Err(ImplementError::Host {
            source: HostFault::Build(HostError::ComponentConflict { path: p, .. }),
            ..
        }) => assert_eq!(p, path),
        other => panic!(
            "expected the publication conflict, got {:?}",
            other.map(|c| c.digest)
        ),
    }
    assert_eq!(builds(env.cache.path()), 1, "built, not reused");
    assert!(o.library.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), modal.bytes);
}

/// A3: a component published earlier in this build (another attempt's library) is reused by
/// the next attempt's identical source: one build of it in all, every acceptance judged, the
/// run still made.
#[tokio::test]
async fn a3_a_component_accepted_earlier_in_the_build_is_reused() {
    let mut env = env();
    env.build_fn = counting;
    let (b_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&b_fake, &[&add_reply(), &modal("err"), &add_reply()]);
    script(&j_fake, &[PASS, PASS]);
    let mut first = env.library();
    let accepted = run_with(&b_fake, &j_fake, "add", cfg(5, 0), &env, &mut first)
        .await
        .unwrap();
    assert_eq!(builds(env.cache.path()), 1);
    // The next attempt: a fresh library; one other candidate, then the same source again.
    let mut second = env.library();
    let c = run_with(&b_fake, &j_fake, "add", cfg(5, 0), &env, &mut second)
        .await
        .unwrap();
    assert_eq!(c.iterations, 2);
    assert_eq!(
        builds(env.cache.path()),
        2,
        "only the other candidate was built"
    );
    assert_eq!(j_fake.calls(), 2, "both acceptances were judged");
    assert!(
        c.run.outputs.as_object().is_some_and(|o| !o.is_empty()),
        "the run ran"
    );
    assert_eq!(
        (c.component, c.digest),
        (accepted.component, accepted.digest)
    );
    assert_eq!(
        components_in(env.cache.path()),
        [component_file_name(ADD_RS)]
    );
}

/// A3: a component this build published that no longer holds the recorded bytes (replaced by
/// garbage, or a symlink) is a host fault, never feedback, and nothing is built.
#[tokio::test]
async fn a3_a_published_component_changed_since_is_a_host_fault() {
    for case in ["symlink", "garbage"] {
        let mut env = env();
        env.build_fn = counting;
        let (b_fake, j_fake) = (
            Arc::new(FakeTransport::new()),
            Arc::new(FakeTransport::new()),
        );
        script(&b_fake, &[&add_reply(), &add_reply(), &add_reply()]);
        script(&j_fake, &[PASS]);
        let mut first = env.library();
        run_with(&b_fake, &j_fake, "add", cfg(3, 0), &env, &mut first)
            .await
            .unwrap();
        let path = wasm_path(env.cache.path(), ADD_RS);
        std::fs::remove_file(&path).unwrap();
        if case == "symlink" {
            let target = env.cache.path().join("elsewhere");
            std::fs::write(&target, b"x").unwrap();
            std::os::unix::fs::symlink(&target, &path).unwrap();
        } else {
            std::fs::write(&path, b"\0asm-not-a-component").unwrap();
        }
        let mut second = env.library();
        let r = run_with(&b_fake, &j_fake, "add", cfg(3, 0), &env, &mut second).await;
        assert!(
            matches!(
                r,
                Err(ImplementError::Host {
                    source: HostFault::Build(HostError::ComponentConflict { .. }),
                    ..
                })
            ),
            "{case}: {r:?}"
        );
        assert_eq!(b_fake.calls(), 2, "{case}: no further paid candidate");
        assert_eq!(builds(env.cache.path()), 1, "{case}");
    }
}

/// A3 (reviewer-tests round 1, m1): a reused component the executor refuses to compile is a
/// host fault, never feedback to B, even when that compile error (`ComponentTooLarge`) would be
/// feedback for a fresh build. The record says this build published it.
#[tokio::test]
async fn a3_a_reused_component_over_the_executor_cap_is_a_host_fault() {
    let mut host = HostConfig::default();
    host.max_component_bytes = 1000;
    let env = env_with(&host, &host, &[]);
    let gate = SourceGate::default();
    let shared = memo_build(ADD_RS, &gate, env.cache.path(), &build_config()).unwrap();
    assert!(shared.bytes.len() > 1000);
    publish_component(env.cache.path(), ADD_RS, &shared.bytes).unwrap();
    env.record_published(ADD_RS, shared.digest);
    let o = run("add", &[&add_reply(), &add_reply()], &[], cfg(2, 0), &env).await;
    let host_fault = matches!(
        o.result,
        Err(ImplementError::Host {
            source: HostFault::Build(HostError::ComponentTooLarge { .. }),
            ..
        })
    );
    assert!(host_fault, "expected a host fault: {:?}", o.result.err());
    assert_eq!(
        o.b.len(),
        1,
        "B was asked again: the store's file was fed back"
    );
}

/// Codex M5 (round 1): a config whose caller already cancelled it builds nothing: no candidate
/// (a host fault, not counted as a build) and no probe.
#[tokio::test]
async fn b2_a_cancelled_config_starts_no_candidate_and_no_probe() {
    let mut env = env();
    env.build_fn = counting;
    let cancel = BuildCancel::default();
    cancel.cancel();
    env.build = Arc::new(build_config().with_cancel(cancel));
    let o = run("add", &[&add_reply()], &[], cfg(3, 0), &env).await;
    assert!(
        matches!(
            o.result,
            Err(ImplementError::Host {
                source: HostFault::Build(HostError::BuildCancelled),
                ..
            })
        ),
        "{:?}",
        o.result.err()
    );
    assert_eq!(builds(env.cache.path()), 0);
    let probe = probe_environment(&env).await;
    assert!(
        matches!(probe, Err(HostFault::Build(HostError::BuildCancelled))),
        "{probe:?}"
    );
    assert_eq!(builds(env.cache.path()), 0);
}

/// Codex M5: cancelling the caller's flag reaches a build already running under its own child
/// flag.
#[tokio::test(flavor = "multi_thread")]
async fn b2_cancelling_the_callers_flag_stops_a_running_build() {
    let mut env = env();
    env.build_fn = waits_for_cancel;
    let cancel = BuildCancel::default();
    let mut config = build_config();
    config.work_dir = env.cache.path().join("parent-cancel-key");
    env.build = Arc::new(config.with_cancel(cancel.clone()));
    let key = env.build.work_dir.clone();
    let task = {
        let env_host = env.host.clone();
        let (b_fake, j_fake) = (
            Arc::new(FakeTransport::new()),
            Arc::new(FakeTransport::new()),
        );
        script(&b_fake, &[&add_reply()]);
        let mut library = env.library();
        tokio::spawn(async move {
            let b = builder_with(&b_fake, RoleConfigs::defaults(), cfg(1, 0));
            let j = judge_with(&b, &j_fake, cfg(1, 0));
            let r = b
                .implement(&analysis(), TRANSCRIPT, "add", &env_host, &j, &mut library)
                .await;
            r.err().map(|e| e.to_string())
        })
    };
    let start = std::time::Instant::now();
    while !WAITING.lock().unwrap().contains(&key) {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "the build never started"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cancel.cancel();
    let r = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("the build did not stop")
        .unwrap();
    assert!(r.is_some_and(|e| e.contains("cancelled")));
}

/// Builds that are waiting for their cancel, by work directory.
static WAITING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Waits (up to 60 s) for its build's cancel, then returns `BuildCancelled`.
fn waits_for_cancel(
    _: &str,
    _: &SourceGate,
    _: &Path,
    config: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    WAITING.lock().unwrap().insert(config.work_dir.clone());
    let start = std::time::Instant::now();
    while !config.is_cancelled() {
        if start.elapsed() > Duration::from_secs(60) {
            return Err(HostError::GuestBuild("never cancelled".to_owned()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(HostError::BuildCancelled)
}

/// Rust m1, Codex M1 (round 1): a future dropped while its publication writes leaves no
/// component: the write completes (the drop waits for it) and the drop removes what it
/// created; nothing is registered.
#[tokio::test(flavor = "multi_thread")]
async fn a2_a_future_dropped_during_its_publication_leaves_no_component() {
    let mut env = env();
    let during = Arc::new(std::sync::Barrier::new(2));
    env.hooks.during = Some(Arc::clone(&during));
    let (b_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&b_fake, &[&add_reply()]);
    script(&j_fake, &[PASS]);
    let b = builder_with(&b_fake, RoleConfigs::defaults(), cfg(1, 0));
    let j = judge_with(&b, &j_fake, cfg(1, 0));
    let (a, mut library) = (analysis(), env.library());
    let path = wasm_path(env.cache.path(), ADD_RS);
    let mut call = Box::pin(b.implement(&a, TRANSCRIPT, "add", &env, &j, &mut library));
    let d = Arc::clone(&during);
    let writing = tokio::task::spawn_blocking(move || d.wait());
    tokio::select! {
        r = &mut call => panic!("ended before the publication: {:?}", r.map(|c| c.digest)),
        joined = writing => { joined.unwrap(); }
    }
    assert!(path.is_file(), "written, the ticket still held");
    let d = Arc::clone(&during);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        d.wait();
    });
    drop(call);
    assert!(!path.exists(), "the dropped future's component stayed");
    assert!(library.is_empty());
}

/// A2 (Codex minor 3, round 1): while J judges a candidate, nothing is published, so no test
/// can mistake "published, then cleaned up" for "published at acceptance".
#[tokio::test]
async fn a2_nothing_is_published_while_j_judges() {
    let env = env();
    let b_fake = Arc::new(FakeTransport::new());
    let j_fake = Arc::new(FakeTransport::new().with_delay(Duration::from_secs(3600)));
    script(&b_fake, &[&add_reply()]);
    script(&j_fake, &[&fail(&["wrong"])]);
    let b = builder_with(&b_fake, RoleConfigs::defaults(), cfg(1, 0));
    let j = judge_with(&b, &j_fake, cfg(1, 0));
    let (a, mut library) = (analysis(), env.library());
    let mut call = Box::pin(b.implement(&a, TRANSCRIPT, "add", &env, &j, &mut library));
    let judge_asked = async {
        while j_fake.calls() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        r = &mut call => panic!("J cannot answer: {:?}", r.map(|c| c.digest)),
        () = judge_asked => {}
    }
    assert!(
        components_in(env.cache.path()).is_empty(),
        "published before J's verdict"
    );
}

/// A1: a publication conflict (and a cancelled publication) is a host fault, never feedback.
#[test]
fn a1_a_publication_conflict_is_a_host_fault() {
    let conflict = HostError::ComponentConflict {
        path: PathBuf::from("/c/x.wasm"),
        problem: "holds a different component",
    };
    assert!(matches!(
        host_feedback(conflict),
        Err(HostFault::Build(HostError::ComponentConflict { .. }))
    ));
    assert!(matches!(
        host_feedback(HostError::BuildCancelled),
        Err(HostFault::Build(HostError::BuildCancelled))
    ));
}

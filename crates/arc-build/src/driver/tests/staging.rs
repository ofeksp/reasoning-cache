//! M5/02b (D60 d): after `build_cache` returns, nothing it started writes under a component
//! name (B1); a build it leaves behind is cancelled (B2), also while it waits for a held work
//! lock (B3, triage C6).
#![allow(
    clippy::assert_is_empty,
    clippy::case_sensitive_file_extension_comparisons
)]

use std::collections::BTreeMap;
use std::sync::{Barrier, Mutex};

use super::*;

/// The barrier a held build waits on twice, per store directory (each test has its own).
static HELD: Mutex<BTreeMap<PathBuf, Arc<Barrier>>> = Mutex::new(BTreeMap::new());
/// When a cancel-aware build saw its cancel, per store directory.
static SAW_CANCEL: Mutex<BTreeMap<PathBuf, Instant>> = Mutex::new(BTreeMap::new());

/// Waits on the store's barrier twice (started, released), ignoring any cancel, then builds as
/// `memo_build` (which, like `build_component`, writes nothing into the store).
fn held_build(
    source: &str,
    gate: &SourceGate,
    store: &Path,
    config: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    let barrier = HELD.lock().unwrap().get(store).cloned();
    if let Some(b) = barrier {
        b.wait();
        b.wait();
    }
    memo_build(source, gate, store, config)
}

/// Waits (up to 60 s) for its build's cancel and records when it saw it.
fn cancel_aware_build(
    _: &str,
    _: &SourceGate,
    store: &Path,
    config: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    let start = Instant::now();
    while !config.cancel().is_cancelled() {
        if start.elapsed() > Duration::from_secs(60) {
            return Err(HostError::GuestBuild("never cancelled".to_owned()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    SAW_CANCEL
        .lock()
        .unwrap()
        .insert(store.to_owned(), Instant::now());
    Err(HostError::BuildCancelled)
}

/// The rig's store directory created `0700` and canonical (as `build_cache` names it).
fn made_store(rig: &Rig) -> PathBuf {
    let store = rig.store();
    fs::create_dir(&store).unwrap();
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
    store.canonicalize().unwrap()
}

fn wall_time_cap(e: &BuildFailure) -> bool {
    matches!(
        e.error,
        BuildError::Cap(CapExceeded {
            cap: Cap::WallTime,
            ..
        })
    )
}

/// Every entry of `store` but `.build` and the lock file.
fn store_entries(store: &Path) -> BTreeSet<OsString> {
    (fs::read_dir(store).unwrap())
        .map(|e| e.unwrap().file_name())
        .filter(|n| n != ".build" && n != LOCK_FILE)
        .collect()
}

/// B1: a candidate build held across the deadline, released only after `build_cache`
/// returned, runs to its end, and the store is unchanged outside `.build` (no component, no
/// temp file). Tokio's clock is paused and moved past the deadline while the build is held.
#[tokio::test(start_paused = true)]
async fn b1_a_build_held_across_the_deadline_writes_nothing() {
    let wall = Duration::from_secs(3600);
    let mut c = cfg(1);
    c.caps.max_wall_time = wall;
    let mut rig = Rig::new(c);
    rig.env.primitives = None;
    rig.env.build_fn = held_build;
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 8]);
    let store = made_store(&rig);
    let barrier = Arc::new(Barrier::new(2));
    HELD.lock()
        .unwrap()
        .insert(store.clone(), Arc::clone(&barrier));
    let mut pending = Box::pin(build_cache(seed_texts(), &store, rig.key(), &rig.env));
    let b = Arc::clone(&barrier);
    let started = tokio::task::spawn_blocking(move || b.wait());
    tokio::select! {
        r = &mut pending => panic!("ended before the build started: {:?}", r.err()),
        joined = started => { joined.unwrap(); }
    }
    tokio::time::advance(wall * 2).await;
    let e = err(pending.await);
    assert!(wall_time_cap(&e), "{e:?}");
    assert_eq!(e.usage.candidate_builds, 1);
    // Released now: the build finishes after `build_cache` returned.
    let b = Arc::clone(&barrier);
    tokio::task::spawn_blocking(move || b.wait()).await.unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        store_entries(&store).is_empty(),
        "{:?}",
        store_entries(&store)
    );
}

/// B1: a publication queued on a blocking thread when the deadline drops the pipeline (held
/// before it takes its ticket) never writes, even once released after `build_cache` returned;
/// the store is unchanged outside `.build`. Without the ticket the component would appear
/// after the sweep.
#[tokio::test(start_paused = true)]
async fn b1_a_publication_queued_at_the_deadline_never_writes() {
    let wall = Duration::from_secs(3600);
    let mut c = cfg(1);
    c.caps.max_wall_time = wall;
    let mut rig = Rig::new(c);
    rig.env.primitives = None;
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 8]);
    let barrier = Arc::new(Barrier::new(2));
    rig.env.before_publish = Some(Arc::clone(&barrier));
    let store = made_store(&rig);
    let mut pending = Box::pin(build_cache(seed_texts(), &store, rig.key(), &rig.env));
    let b = Arc::clone(&barrier);
    let queued = tokio::task::spawn_blocking(move || b.wait());
    tokio::select! {
        r = &mut pending => panic!("ended before a publication: {:?}", r.err()),
        joined = queued => { joined.unwrap(); }
    }
    tokio::time::advance(wall * 2).await;
    let e = err(pending.await);
    assert!(wall_time_cap(&e), "{e:?}");
    let b = Arc::clone(&barrier);
    tokio::task::spawn_blocking(move || b.wait()).await.unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        store_entries(&store).is_empty(),
        "{:?}",
        store_entries(&store)
    );
}

/// B2: the build `build_cache` leaves behind at its deadline is cancelled: its flag is set
/// when the pipeline is dropped, before `build_cache` returns.
#[tokio::test(start_paused = true)]
async fn b2_a_build_in_flight_at_the_deadline_is_cancelled() {
    let wall = Duration::from_secs(3600);
    let mut c = cfg(1);
    c.caps.max_wall_time = wall;
    let mut rig = Rig::new(c);
    rig.env.primitives = None;
    rig.env.build_fn = cancel_aware_build;
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 8]);
    let store = made_store(&rig);
    let mut pending = Box::pin(build_cache(seed_texts(), &store, rig.key(), &rig.env));
    // Let the pipeline reach the build (the clock does not move while it blocks).
    for _ in 0..200 {
        tokio::select! {
            r = &mut pending => panic!("ended early: {:?}", r.err()),
            () = tokio::task::yield_now() => {}
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !SAW_CANCEL.lock().unwrap().contains_key(&store),
        "cancelled early"
    );
    tokio::time::advance(wall * 2).await;
    let e = err(pending.await);
    let returned = Instant::now();
    assert!(wall_time_cap(&e), "{e:?}");
    assert_eq!(e.usage.candidate_builds, 1);
    let start = Instant::now();
    let seen = loop {
        if let Some(seen) = SAW_CANCEL.lock().unwrap().get(&store).copied() {
            break seen;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "never cancelled");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(
        seen <= returned + Duration::from_millis(100),
        "{:?}",
        seen - returned
    );
    assert!(
        store_entries(&store).is_empty(),
        "{:?}",
        store_entries(&store)
    );
}

/// B3 (triage C6): with the host work lock held by another thread, the real `build_component`
/// waits for it; `build_cache` returns at its deadline, and the runtime, which waits for its
/// blocking tasks when dropped (as `arc build` drops it), drains at once: the lock wait ended
/// with the cancel. The lock holder is undisturbed.
#[test]
fn b3_a_held_work_lock_does_not_outlive_the_deadline() {
    let mut c = cfg(1);
    c.caps.max_wall_time = Duration::from_secs(3);
    let mut rig = Rig::new(c);
    rig.env.primitives = None;
    rig.env.build_fn = build_component;
    let store = made_store(&rig);
    let mut config = FunctionBuildConfig::new(&store);
    config.work_dir = rig.dir.path().join("work");
    config.target_dir = rig.dir.path().join("target");
    config.registry_source = crate::test_support::cargo_home();
    rig.env.function_build = config.clone();
    rig.script(&attempt_replies(&analysis(), ENTRY_RS), &[PASS; 8]);
    fs::create_dir(&config.work_dir).unwrap();
    fs::set_permissions(&config.work_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let held = File::create(config.work_dir.join(".lock")).unwrap();
    held.lock().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let started = Instant::now();
    let e = err(runtime.block_on(build_cache(seed_texts(), &store, rig.key(), &rig.env)));
    assert!(wall_time_cap(&e), "{e:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    // Dropped on another thread, so a build thread still waiting fails the test, not hangs it.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(runtime);
        let _ = tx.send(());
    });
    let drained = rx.recv_timeout(Duration::from_secs(2));
    drop(held);
    assert!(drained.is_ok(), "the runtime waited for the build thread");
    assert!(
        store_entries(&store).is_empty(),
        "{:?}",
        store_entries(&store)
    );
}

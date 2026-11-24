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

/// A3: a written candidate whose component an earlier build left in the store is not rebuilt
/// (zero builds) and still runs and is judged; the file is used and left untouched.
#[tokio::test]
async fn a3_a_component_left_by_an_earlier_build_is_reused_not_rebuilt() {
    let mut env = env();
    env.build_fn = counting;
    let shared = memo_build(
        ADD_RS,
        &SourceGate::default(),
        env.cache.path(),
        &build_config(),
    )
    .unwrap();
    publish_component(env.cache.path(), ADD_RS, &shared.bytes).unwrap();
    let path = wasm_path(env.cache.path(), ADD_RS);
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    let o = run("add", &[&add_reply()], &[PASS], cfg(1, 0), &env).await;
    let c = o.result.unwrap();
    assert_eq!(builds(env.cache.path()), 0, "rebuilt");
    assert_eq!(o.j.len(), 1, "the judge still ran");
    assert!(
        c.run.outputs.as_object().is_some_and(|o| !o.is_empty()),
        "the run ran"
    );
    assert_eq!(
        (c.component.clone(), c.digest),
        (path.clone(), shared.digest)
    );
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );
}

/// A3: a component published earlier in this build (another attempt's library) is reused by
/// the next attempt's identical source: one build in all, every attempt judged.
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
    run_with(&b_fake, &j_fake, "add", cfg(5, 0), &env, &mut first)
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
    assert_eq!(
        components_in(env.cache.path()),
        [component_file_name(ADD_RS)]
    );
}

/// A3: what is under the name is the host's problem, never feedback: a symlink is refused
/// (`ComponentConflict`), a file that does not compile is a host fault; neither is built.
#[tokio::test]
async fn a3_a_bad_existing_entry_is_a_host_fault() {
    for case in ["symlink", "garbage"] {
        let mut env = env();
        env.build_fn = counting;
        let path = wasm_path(env.cache.path(), ADD_RS);
        if case == "symlink" {
            let target = env.cache.path().join("elsewhere");
            std::fs::write(&target, b"x").unwrap();
            std::os::unix::fs::symlink(&target, &path).unwrap();
        } else {
            std::fs::write(&path, b"\0asm-not-a-component").unwrap();
        }
        let o = run("add", &[&add_reply()], &[], cfg(3, 0), &env).await;
        match o.result {
            Err(ImplementError::Host {
                source: HostFault::Build(e),
                ..
            }) => {
                let conflict = matches!(e, HostError::ComponentConflict { .. });
                assert_eq!(conflict, case == "symlink", "{case}: {e:?}");
            }
            other => panic!("{case}: expected a host fault, got {other:?}"),
        }
        assert_eq!(o.b.len(), 1, "{case}: no second paid candidate");
        assert_eq!(builds(env.cache.path()), 0, "{case}");
    }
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

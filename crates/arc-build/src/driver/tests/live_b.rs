//! D74 a (M5/15a A1, A3-A5): `build_cache` never combines a paid B with a host compile. A paid
//! B needs a checked container build attached to the function-build config; free clients keep
//! host compiles; only B's client decides. Every rig here clears the test seam
//! (`paid_host_compile`) that `Rig::new`'s injected build function sets.
#![allow(clippy::large_futures)]

use arc_host::container::testing::FakeEngine;

use super::*;
use crate::test_support::{paid_client, system_text};

/// A rig whose builds take the production guard (no test seam).
fn guarded() -> Rig {
    let mut rig = Rig::new(cfg(1));
    rig.env.paid_host_compile = false;
    rig
}

/// The models and judge replies of one successful attempt with one T round.
fn script_success(rig: &Rig) {
    let mut models = attempt_replies(&analysis(), ENTRY_RS);
    models.push(extracted(24, 0.5));
    rig.script(&models, &[PASS; 6]);
}

/// The ledger of a paid client made by [`paid_client`] in `dir`: what the guard reserved or
/// settled (empty or missing when nothing was).
fn ledger(dir: &tempfile::TempDir) -> String {
    fs::read_to_string(dir.path().join("ledger.jsonl")).unwrap_or_default()
}

/// A config building in a checked container of the scripted engine `engine`.
fn in_container(rig: &Rig, engine: &FakeEngine) -> FunctionBuildConfig {
    let config = FunctionBuildConfig::for_container(&rig.store());
    let container = engine.check(&config).unwrap();
    config.with_container(container)
}

/// Whether B was asked for a Phase 5 source (the implement system prompt).
fn phase5_asked(rig: &Rig) -> bool {
    let want = prompts::implement_system(rig.env.builder.branches_per_narration);
    (rig.models.requests().iter()).any(|r| system_text(r) == want)
}

#[track_caller]
fn assert_container_refusal(e: &BuildError) {
    match e {
        BuildError::InvalidInput { problems } => {
            let all = problems.join("\n");
            assert!(all.contains("container"), "{all}");
            assert!(all.contains("D60"), "{all}");
            assert!(
                all.contains(arc_host::container::SETUP_COMMAND),
                "names the setup: {all}"
            );
        }
        other => panic!("expected the host-compile refusal, got {other:?}"),
    }
}

/// A1: a paid B with a host config is refused before any model call, reservation or file.
#[tokio::test(flavor = "multi_thread")]
async fn a_paid_b_with_a_host_config_is_refused_before_any_call() {
    let mut rig = guarded();
    let dir = private_tempdir();
    rig.env.models = Arc::new(paid_client(&rig.models, &dir, 50_000_000));
    script_success(&rig);
    let f = err(rig.build().await);
    assert_container_refusal(&f.error);
    assert_eq!(rig.requests(), (0, 0, 0), "no request was sent");
    assert_eq!((f.spent, f.reserved), (MicroUsd::ZERO, MicroUsd::ZERO));
    assert_eq!(f.attempts, 0);
    assert_eq!(ledger(&dir), "", "nothing was reserved");
    assert!(!rig.store().exists(), "the store directory was not created");
}

/// A1: `for_container` alone (no checked container attached) is a host config.
#[tokio::test(flavor = "multi_thread")]
async fn for_container_without_a_checked_container_is_refused_too() {
    let mut rig = guarded();
    let dir = private_tempdir();
    rig.env.models = Arc::new(paid_client(&rig.models, &dir, 50_000_000));
    rig.env.function_build = FunctionBuildConfig::for_container(&rig.store());
    script_success(&rig);
    let f = err(rig.build().await);
    assert_container_refusal(&f.error);
    assert_eq!(rig.requests(), (0, 0, 0));
    assert!(!rig.store().exists());
}

/// A1, A4: a paid B with a checked container build is not refused: the build reaches Phase 5
/// (B is asked for a source) and the candidate is built in the container. The scripted engine's
/// component is not loadable, so the build fails later, for that reason.
#[tokio::test(flavor = "multi_thread")]
async fn a_paid_b_with_a_checked_container_reaches_phase_5() {
    let mut rig = guarded();
    let dir = private_tempdir();
    rig.env.models = Arc::new(paid_client(&rig.models, &dir, 50_000_000));
    let engine = FakeEngine::working();
    rig.env.function_build = in_container(&rig, &engine);
    rig.env.build_fn = build_component;
    script_success(&rig);
    let r = rig.build().await;
    if let Err(f) = &r
        && let BuildError::InvalidInput { problems } = &f.error
    {
        panic!("refused: {problems:?}");
    }
    assert!(phase5_asked(&rig), "B was asked for a Phase 5 source");
    assert!(
        engine.builds_started() >= 1,
        "the candidate built in the container"
    );
    assert_ne!(ledger(&dir), "", "the paid B calls went through the guard");
}

/// A3: a free B with a host config still builds on the host, with no test seam.
#[tokio::test(flavor = "multi_thread")]
async fn a_free_b_with_a_host_config_builds_on_the_host() {
    let rig = guarded();
    assert!(!rig.env.models.is_paid());
    script_success(&rig);
    let out = ok(rig.build().await);
    assert_eq!(out.functions.len(), 3);
}

/// A5: only B's client decides: a free B with a paid J and paid primitives is not refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_free_b_with_a_paid_judge_and_primitives_is_not_refused() {
    let mut rig = guarded();
    let dir = private_tempdir();
    rig.env.judge = Arc::new(paid_client(&rig.judge, &dir, 50_000_000));
    let prims = private_tempdir();
    let paid_prims = Arc::new(paid_client(&rig.prims, &prims, 50_000_000));
    rig.env.primitives = Some((paid_prims, LlmPrimitivesConfig::default()));
    assert!(rig.env.judge.is_paid() && !rig.env.models.is_paid());
    script_success(&rig);
    let out = ok(rig.build().await);
    assert_eq!(out.functions.len(), 3);
    assert_ne!(ledger(&dir), "", "J's calls were paid");
}

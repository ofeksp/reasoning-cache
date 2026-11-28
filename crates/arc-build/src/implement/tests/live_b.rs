//! D74 a (M5/15a A2, A3): `Builder::implement`, the public Phase 5 entry, never builds a paid
//! B's source on the host. The test seam (`HostEnv::paid_host_compile`) stays off here.

use arc_host::container::testing::FakeEngine;

use super::*;

/// A paid builder over `fake` (cap $50) and a free judge over `j_fake` sharing its budget.
fn paid(
    fake: &Arc<FakeTransport>,
    j_fake: &Arc<FakeTransport>,
    dir: &tempfile::TempDir,
) -> (Builder, Judge) {
    let client = paid_client(fake, dir, 50_000_000);
    assert!(client.is_paid());
    let b = Builder::new(Arc::new(client), cfg(1, 0), budget(&cfg(1, 0))).unwrap();
    let j = judge_with(&b, j_fake, cfg(1, 0));
    (b, j)
}

fn fakes() -> (Arc<FakeTransport>, Arc<FakeTransport>) {
    let (b, j) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&b, &[&add_reply()]);
    script(&j, &[PASS]);
    (b, j)
}

/// A2: a paid B with a host build config is refused before any B call.
#[tokio::test]
async fn a_paid_b_with_a_host_config_is_refused_before_any_b_call() {
    let (b_fake, j_fake) = fakes();
    let dir = private_tempdir();
    let (b, j) = paid(&b_fake, &j_fake, &dir);
    for env in [env(), {
        // `for_container` alone attaches no checked container.
        let mut env = env();
        env.host.build = Arc::new(FunctionBuildConfig::for_container(&cache_dir()));
        env
    }] {
        assert!(!env.paid_host_compile);
        let mut library = env.library();
        let r = b
            .implement(&analysis(), TRANSCRIPT, "add", &env, &j, &mut library)
            .await;
        match r {
            Err(ImplementError::InvalidInput { function, problems }) => {
                assert_eq!(function, "add");
                let all = problems.join("\n");
                assert!(all.contains("container") && all.contains("D60"), "{all}");
            }
            other => panic!("expected the host-compile refusal, got {other:?}"),
        }
        assert!(library.is_empty());
    }
    assert_eq!((b_fake.calls(), j_fake.calls()), (0, 0), "nothing was sent");
    let ledger = std::fs::read_to_string(dir.path().join("ledger.jsonl")).unwrap_or_default();
    assert_eq!(ledger, "", "nothing was reserved");
}

/// A2, A4: a paid B whose build config has a checked container build is not refused.
#[tokio::test]
async fn a_paid_b_with_a_checked_container_is_not_refused() {
    let (b_fake, j_fake) = fakes();
    let dir = private_tempdir();
    let (b, j) = paid(&b_fake, &j_fake, &dir);
    // The production build function (not `memo_build`, which would memoise the scripted
    // engine's unloadable bytes under `ADD_RS` for other tests; Codex r1 #2).
    let mut env = env();
    env.build_fn = build_component;
    let config = FunctionBuildConfig::for_container(&dir.path().join("cache"));
    let engine = FakeEngine::working();
    let container = engine.check(&config).unwrap();
    env.host.build = Arc::new(config.with_container(container));
    let mut library = env.library();
    let r = b
        .implement(&analysis(), TRANSCRIPT, "add", &env, &j, &mut library)
        .await;
    if let Err(ImplementError::InvalidInput { problems, .. }) = &r {
        panic!("refused: {problems:?}");
    }
    assert_eq!(b_fake.calls(), 1, "B was asked for the source");
    assert_eq!(
        engine.builds_started(),
        1,
        "the candidate built in the container"
    );
}

/// A3: a free B with a host build config builds on the host (no test seam).
#[tokio::test]
async fn a_free_b_with_a_host_config_builds_on_the_host() {
    let env = env();
    assert!(!env.paid_host_compile);
    let (r, reqs) = implement("add", &[&add_reply()], cfg(1, 0), &env).await;
    assert_eq!(reqs.len(), 1);
    assert_eq!(r.unwrap().run.outputs, json!({"the sum": 7}));
}

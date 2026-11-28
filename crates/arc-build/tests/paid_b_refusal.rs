//! D74 a (M5/15a A1) through the public API, built without `cfg(test)`: the production build
//! of `arc-build` refuses `build_cache` with a paid B and a host function-build config before
//! any request, reservation or file. (The unit tests of the same rule run with the crate's
//! `#[cfg(test)]` seam compiled in; this one has none.)
#![allow(clippy::unwrap_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::time::Duration;

use arc_build::{BuildEnv, BuildError, EmbedderIdentity, RootTexts, StoreKey, build_cache};
use arc_embed::{Embedder, FakeEmbedder};
use arc_host::FunctionBuildConfig;
use arc_llm::{BudgetConfig, BudgetGuard, FakeTransport, LlmClient, MicroUsd, RoleConfigs};

fn private_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    builder.tempdir().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paid_b_with_a_host_config_is_refused_by_the_production_build() {
    let dir = private_tempdir();
    let ledger_path = dir.path().join("ledger.jsonl");
    let guard = BudgetGuard::for_tests(BudgetConfig {
        run_cap: MicroUsd(50_000_000),
        monthly_cap: MicroUsd(100_000_000),
        run_id: format!("arc-build-test:{}", ledger_path.display()),
        ledger_path: ledger_path.clone(),
        lock_timeout: Duration::from_secs(5),
    })
    .unwrap();
    let (models, judge) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    let paid = LlmClient::fake_paid(RoleConfigs::defaults(), Arc::clone(&models), guard);
    assert!(paid.is_paid());
    let free = LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&judge));
    let store = dir.path().join("store");
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(256).unwrap());
    let env = BuildEnv::new(
        Arc::new(paid),
        Arc::new(free),
        embedder,
        EmbedderIdentity::for_tests(256),
        FunctionBuildConfig::new(&store),
    );
    let texts = RootTexts {
        query: "Maya picks 24 apples. How many apples does she pick?",
        transcript: "She picks 24 apples.",
        golden: "24",
    };
    let key = StoreKey::at(&dir.path().join("key/store.key")).unwrap();
    let f = build_cache(texts, &store, key, &env).await.unwrap_err();
    match &f.error {
        BuildError::InvalidInput { problems } => {
            let all = problems.join("\n");
            assert!(all.contains("container") && all.contains("D60"), "{all}");
        }
        other => panic!("expected the host-compile refusal, got {other:?}"),
    }
    assert_eq!((models.calls(), judge.calls()), (0, 0));
    assert_eq!((f.spent, f.reserved), (MicroUsd::ZERO, MicroUsd::ZERO));
    let ledger = std::fs::read_to_string(&ledger_path).unwrap_or_default();
    assert_eq!(ledger, "", "nothing was reserved");
    assert!(!store.exists(), "the store directory was not created");
}

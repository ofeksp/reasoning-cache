//! D74 a (M5/15a A2) through the public API, built without `cfg(test)`: the production build
//! of `arc-build` refuses `Builder::implement` with a paid B and any function-build config
//! that has no checked container (a host config, `for_container` alone, a one-build copy)
//! before any request, reservation or file. The unit tests of the same rule run with the
//! crate's `#[cfg(test)]` seam compiled in; this one has none, so it fails if the
//! `#[cfg(not(test))]` branch of `HostEnv::refuses_host_compile` lets a paid B compile.
//! (Adapted from the PR #269 reviewer-tests and reviewer-security probes.)
#![allow(clippy::unwrap_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::time::Duration;

use arc_build::{
    Analysis, BuildBudget, Builder, BuilderConfig, FunctionLibrary, HostEnv, ImplementError, Judge,
};
use arc_embed::{Embedder, FakeEmbedder};
use arc_host::{Executor, FunctionBuildConfig, HostConfig, SourceGate};
use arc_llm::{BudgetConfig, BudgetGuard, FakeTransport, LlmClient, MicroUsd, RoleConfigs};
use serde_json::{from_value, json};

fn private_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    builder.tempdir().unwrap()
}

/// A minimal analysis: the refusal comes before anything reads it.
fn analysis() -> Analysis {
    Analysis {
        isolation: from_value(json!({"input": "x", "expected_output": "1"})).unwrap(),
        decomposition: from_value(json!({"operations": []})).unwrap(),
        parameters: from_value(json!({"template": "x", "parameters": []})).unwrap(),
        contracts: from_value(json!({
            "parameters": [],
            "answer": {"kind": "integer", "shape": "scalar", "min": null, "max": null},
            "conditions": [],
            "other_conditions": false
        }))
        .unwrap(),
        plan: from_value(json!({
            "functions": [], "order": [], "root": "f", "granularity": "medium"
        }))
        .unwrap(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn implement_refuses_a_paid_b_without_a_checked_container_in_the_production_build() {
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
    let config = BuilderConfig::default();
    let budget = Arc::new(BuildBudget::new(&config).unwrap());
    let b = Builder::new(Arc::new(paid), config.clone(), Arc::clone(&budget)).unwrap();
    let j = Judge::new(Arc::new(free), config, Arc::clone(&budget)).unwrap();
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(256).unwrap());
    let host = HostConfig::default();
    let exec = Arc::new(Executor::new(&host).unwrap());
    let cache = dir.path().join("cache");
    let builds = [
        ("host", FunctionBuildConfig::new(&cache)),
        (
            "for_container alone",
            FunctionBuildConfig::for_container(&cache),
        ),
        (
            "one-build copy",
            FunctionBuildConfig::new(&cache).for_one_build().0,
        ),
    ];
    for (what, build) in builds {
        let env = HostEnv::new(
            Arc::clone(&exec),
            Arc::clone(&embedder),
            SourceGate::default(),
            build,
            cache.clone(),
        );
        let mut library = FunctionLibrary::new(Arc::clone(&embedder), &host).unwrap();
        let r = b
            .implement(&analysis(), "She picks 24.", "f", &env, &j, &mut library)
            .await;
        match r {
            Err(ImplementError::InvalidInput { problems, .. }) => {
                let all = problems.join("\n");
                assert!(
                    all.contains("container") && all.contains("D60"),
                    "{what}: {all}"
                );
            }
            other => panic!("{what}: expected the host-compile refusal, got {other:?}"),
        }
    }
    assert_eq!((models.calls(), judge.calls()), (0, 0), "no request");
    assert_eq!(
        (budget.spent(), budget.reserved()),
        (MicroUsd::ZERO, MicroUsd::ZERO)
    );
    let ledger = std::fs::read_to_string(&ledger_path).unwrap_or_default();
    assert_eq!(ledger, "", "nothing was reserved");
    assert!(!cache.exists(), "no build directory was created");
}

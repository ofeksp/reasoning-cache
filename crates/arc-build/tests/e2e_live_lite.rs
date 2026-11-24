//! The `live-lite` check (D62, slice M5/04): one short real call per role on Haiku 5.5 under a
//! hard $0.25 cap, and the per-call report ([`live_lite`] documents the plan and the format).
//!
//! **Costs money.** Only the user starts it, by hand, with `ARC_LIVE=1 scripts/gate live lite`
//! (or as part of `scripts/gate live`); agents never do (CLAUDE.md). Without `ARC_LIVE=1`,
//! `ANTHROPIC_API_KEY` or `ARC_BUDGET_USD` it refuses before any call (`live_from_env`). The
//! key comes from the process environment; nothing here reads `.env`.
//!
//! This test only builds the live client from the masked environment ([`live_lite::lookup`]:
//! Haiku for every role, pinned effort and `max_tokens`, cap `min(ARC_BUDGET_USD, $0.25)`, no
//! recording, the default API host) and calls the shared driver, which the fake proofs in
//! `live_lite_fake` exercise.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic)]

mod live_lite;

use std::sync::Arc;

use arc_llm::{BudgetConfig, LlmClient};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: spends real money (cap $0.25); only the user runs it, via `ARC_LIVE=1 scripts/gate live lite`"]
async fn live_lite() {
    let env = live_lite::lookup(|k| std::env::var(k).ok());
    let client = LlmClient::live_from_env(&env)
        .unwrap_or_else(|e| panic!("live-lite setup refused: {e}"))
        .with_call_log();
    let cap = BudgetConfig::from_env(&env)
        .unwrap_or_else(|e| panic!("live-lite budget: {e}"))
        .run_cap;
    let run = live_lite::run(Arc::new(client), cap).await;
    println!("{}", run.report);
    assert!(
        run.passed,
        "live-lite failed; the report above lists each role's outcome"
    );
}

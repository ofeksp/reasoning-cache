//! reviewer-tests (PR #96 round 2): the adapter refuses inputs whose raw size already passes
//! `max_prompt_bytes` before copying or escaping them. One test per binary (global allocator).
#![cfg(feature = "llm")]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::alloc::System;
use std::sync::Arc;

use arc_host::{LlmPrimitives, LlmPrimitivesConfig, PrimitiveError, Primitives};
use arc_llm::{FakeTransport, LlmClient, RoleConfigs};
use serde_json::json;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const BIG: usize = 16 * 1024 * 1024;

#[test]
fn oversized_adapter_inputs_are_refused_before_escaping() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let fake = Arc::new(FakeTransport::new());
    let client = LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake));
    let p = LlmPrimitives::new(
        Arc::new(client),
        rt.handle().clone(),
        LlmPrimitivesConfig::default(),
    )
    .unwrap();
    let text = "<".repeat(BIG);
    let value = json!([text.clone()]);
    for what in ["extract", "smart-convert"] {
        let region = Region::new(GLOBAL);
        let r = if what == "extract" {
            p.extract(&text, "d")
        } else {
            p.smart_convert_fallback(&value, "integer")
        };
        let allocated = region.change().bytes_allocated;
        assert!(matches!(r, Err(PrimitiveError::Llm(_))), "{what}: {r:?}");
        eprintln!("{what}: allocated {allocated}");
        assert!(
            allocated < 64 * 1024,
            "{what}: allocated {allocated} for a refused {BIG}-byte input"
        );
    }
    assert_eq!(fake.calls(), 0);
}

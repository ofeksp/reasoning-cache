//! [`crate::LlmPrimitives`] (M3/06; D17, D25, D29, D36) over `arc-llm` fakes only: the free
//! [`LlmClient::fake`] and the paid [`LlmClient::fake_paid`] behind a temp-dir budget guard.
//! No network, no key, no recorded fixtures.

// `HostConfig` and `LlmPrimitivesConfig` are `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default)]

use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use arc_core::{Context, ContextConfig, Value};
use arc_embed::FakeEmbedder;
use arc_llm::wire::{Effort, MessagesRequest};
use arc_llm::{
    BudgetConfig, BudgetError, BudgetGuard, FakeTransport, LlmClient, LlmError, MicroUsd, Role,
    RoleConfigs, SetupError, TransportError,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::runtime::Runtime;

use super::invoke::{DIM, module, outputs};
use crate::llm::map_error;
use crate::{
    Executor, FunctionRegistry, HostConfig, IN_RUNTIME, LlmPrimitives, LlmPrimitivesConfig,
    LlmPrimitivesError, PrimitiveError, Primitives,
};

const HAIKU: &str = "claude-haiku-5-5";
const OPUS: &str = "claude-opus-5-5";
/// Must never appear in any error or `Debug` output.
const SECRET_PROMPT: &str = "SENTINEL-PROMPT-7f3a";
const SECRET_KEY: &str = "sk-ant-api03-SENTINEL-KEY-91c2";

fn runtime() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap()
}

fn body(model: &str, stop: &str, content: &Value) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": model,
        "content": content, "stop_reason": stop,
        "usage": {"input_tokens": 120, "output_tokens": 30},
    })
    .to_string()
}

fn reply(text: &str) -> String {
    body(HAIKU, "end_turn", &json!([{"type": "text", "text": text}]))
}

fn tokens(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

/// A free client over `fake`, and the adapter over it.
fn free(rt: &Runtime, fake: &Arc<FakeTransport>, config: LlmPrimitivesConfig) -> LlmPrimitives {
    let client = LlmClient::fake(RoleConfigs::defaults(), Arc::clone(fake));
    LlmPrimitives::new(Arc::new(client), rt.handle().clone(), config).unwrap()
}

/// A paid client over `fake` behind a guard on a ledger in `dir` with this run cap.
fn paid(rt: &Runtime, fake: &Arc<FakeTransport>, dir: &TempDir, run_cap: u64) -> LlmPrimitives {
    let ledger_path = dir.path().join("ledger.jsonl");
    let config = BudgetConfig {
        run_cap: MicroUsd(run_cap),
        monthly_cap: MicroUsd(100_000_000),
        run_id: format!("arc-host-llm-test:{}", ledger_path.display()),
        ledger_path,
        lock_timeout: Duration::from_secs(5),
    };
    let guard = BudgetGuard::for_tests(config).unwrap();
    let client = LlmClient::fake_paid(RoleConfigs::defaults(), Arc::clone(fake), guard);
    assert!(client.is_paid());
    let config = LlmPrimitivesConfig::default();
    LlmPrimitives::new(Arc::new(client), rt.handle().clone(), config).unwrap()
}

fn user_text(req: &MessagesRequest) -> String {
    let v = serde_json::to_value(&req.messages).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1, "{v}");
    v[0]["content"][0]["text"].as_str().unwrap().to_owned()
}

fn llm_msg(r: Result<String, PrimitiveError>) -> String {
    match r {
        Err(PrimitiveError::Llm(m)) => m,
        other => panic!("expected Llm, got {other:?}"),
    }
}

#[test]
fn llm_requests_use_the_role_settings_and_map_replies() {
    let rt = runtime();
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(reply("four"));
    fake.push_raw(reply(r#"{"total": 42}"#));
    fake.push_raw(reply("12"));
    let mut config = LlmPrimitivesConfig::default();
    config.lm.max_tokens = tokens(111);
    config.extract.max_tokens = tokens(222);
    config.smart_convert.max_tokens = tokens(333);
    let p = free(&rt, &fake, config);

    assert_eq!(p.lm("what is two plus two?").unwrap(), "four");
    assert_eq!(
        p.extract("the total is forty-two", "the total").unwrap(),
        r#"{"total": 42}"#
    );
    assert_eq!(
        p.smart_convert_fallback(&json!({"n": "twelve"}), "integer")
            .unwrap(),
        "12"
    );

    let reqs = fake.requests();
    assert_eq!(reqs.len(), 3);
    for (req, max) in reqs.iter().zip([111, 222, 333]) {
        assert_eq!(req.model, HAIKU, "T by default");
        assert_eq!(req.max_tokens.get(), max);
        assert_eq!(req.output_config.as_ref().unwrap().effort, Effort::Low);
        assert!(req.fallbacks.is_none(), "no fallbacks (D17)");
        assert!(req.system.is_none());
    }
    assert_eq!(user_text(&reqs[0]), "what is two plus two?");
    let extract = user_text(&reqs[1]);
    assert!(extract.starts_with(crate::EXTRACT_PROMPT), "{extract}");
    assert!(extract.contains("the total is forty-two") && extract.contains("the total"));
    let convert = user_text(&reqs[2]);
    assert!(
        convert.starts_with(crate::SMART_CONVERT_PROMPT),
        "{convert}"
    );
    assert!(convert.contains(r#"{"n":"twelve"}"#) && convert.contains("integer"));
}

#[test]
fn llm_role_is_configurable_per_primitive() {
    let rt = runtime();
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(reply("a")).push_raw(reply("1"));
    let mut config = LlmPrimitivesConfig::default();
    config.extract.role = Role::Judge;
    let p = free(&rt, &fake, config);
    p.lm("x").unwrap();
    p.extract("t", "d").unwrap();
    let models: Vec<_> = fake.requests().into_iter().map(|r| r.model).collect();
    assert_eq!(models, [HAIKU, OPUS]);
}

#[test]
fn llm_guard_refusal_is_budget_with_zero_transport_calls() {
    let rt = runtime();
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(reply("never sent"));
    let p = paid(&rt, &fake, &dir, 0);
    assert_eq!(p.lm("hi"), Err(PrimitiveError::Budget));
    assert_eq!(p.extract("t", "d"), Err(PrimitiveError::Budget));
    assert_eq!(
        p.smart_convert_fallback(&json!("x"), "integer"),
        Err(PrimitiveError::Budget)
    );
    assert_eq!(fake.calls(), 0, "the guard refused before the transport");
}

#[test]
fn llm_stopped_run_is_budget() {
    // A reply from a model missing from the price table is `Flagged`, which latches the run's
    // stop (D34); the next call is `RunStopped` without reaching the transport.
    let rt = runtime();
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let unpriced = json!([{"type": "text", "text": "4"}]);
    fake.push_raw(body("claude-mystery-1", "end_turn", &unpriced));
    fake.push_raw(reply("never sent"));
    let p = paid(&rt, &fake, &dir, 100_000_000);
    assert_eq!(p.lm("a"), Err(PrimitiveError::Budget));
    assert_eq!(fake.calls(), 1);
    assert_eq!(p.lm("b"), Err(PrimitiveError::Budget));
    assert_eq!(fake.calls(), 1, "a stopped run sends nothing");

    let reason = Arc::from(Box::<dyn std::error::Error + Send + Sync>::from("x"));
    assert_eq!(
        map_error(&LlmError::RunStopped { reason }),
        PrimitiveError::Budget
    );
}

#[test]
fn llm_paid_reply_goes_through_the_guard() {
    let rt = runtime();
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(reply("paid answer"));
    let p = paid(&rt, &fake, &dir, 100_000_000);
    assert_eq!(p.lm("q").unwrap(), "paid answer");
    let ledger = std::fs::read_to_string(dir.path().join("ledger.jsonl")).unwrap();
    assert!(ledger.contains("reserve"), "{ledger}");
}

/// The `use-primitives` guest runs `ops` through an executor over `prims`.
fn run_guest(prims: LlmPrimitives, ops: &Value) -> Value {
    let exec = Executor::with_primitives(&HostConfig::default(), Arc::new(prims)).unwrap();
    let embedder = Arc::new(FakeEmbedder::new(DIM).unwrap());
    let registry = Arc::new(FunctionRegistry::new(embedder.clone(), exec.config()).unwrap());
    let mut ctx = Context::new(embedder, ContextConfig::default()).unwrap();
    let module = module(&exec, "use-primitives");
    let payload = outputs(&[("the script", ops.clone())]);
    let inv = exec.invoke(&mut ctx, &registry, &module, &payload).unwrap();
    inv.outputs
        .into_iter()
        .collect::<serde_json::Map<_, _>>()
        .into()
}

#[test]
fn llm_guest_sees_budget_on_a_guard_refusal() {
    let rt = runtime();
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let r = run_guest(paid(&rt, &fake, &dir, 0), &json!([{"lm": "hi"}]));
    assert_eq!(r["result 0"], json!({"err": "llm", "msg": "budget"}));
    assert_eq!(fake.calls(), 0);
}

#[test]
fn llm_guest_round_trip() {
    let rt = runtime();
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(reply("hello, guest"));
    fake.push_raw(reply(r#"{"total": 42}"#));
    let p = free(&rt, &fake, LlmPrimitivesConfig::default());
    let r = run_guest(
        p,
        &json!([{"lm": "say hello"}, {"extract": ["the total is 42", "the total"]}]),
    );
    assert_eq!(r["result 0"], json!({"ok": "hello, guest"}));
    assert_eq!(r["result 1"], json!({"ok": {"total": 42}}));
}

#[test]
fn llm_refusal_and_errors_map_to_fixed_messages() {
    let rt = runtime();
    let fake = Arc::new(FakeTransport::new());
    let refusal = json!({
        "id": "m", "type": "message", "role": "assistant", "model": HAIKU, "content": [],
        "stop_reason": "refusal",
        "stop_details": {"type": "refusal", "category": "cyber", "explanation": SECRET_PROMPT},
        "usage": {"input_tokens": 1, "output_tokens": 1},
    });
    fake.push_raw(refusal.to_string());
    let api_body = json!({
        "type": "error",
        "error": {"type": "authentication_error", "message": format!("bad key {SECRET_KEY} for {SECRET_PROMPT}")},
    });
    fake.push_api_error(401, &api_body.to_string());
    fake.push_error(TransportError::Network {
        message: format!("{SECRET_KEY} {SECRET_PROMPT}"),
        sent: true,
    });
    fake.push_raw(format!("not json {SECRET_KEY}"));
    let p = free(&rt, &fake, LlmPrimitivesConfig::default());
    let prompt = format!("{SECRET_PROMPT} {SECRET_KEY}");

    let results = [
        p.lm(&prompt),
        p.lm(&prompt),
        p.extract(&prompt, &prompt),
        p.smart_convert_fallback(&json!(prompt), &prompt),
    ];
    assert_eq!(results[0], Err(PrimitiveError::Refused));
    assert_eq!(
        results[1],
        Err(PrimitiveError::Llm("API error (HTTP 401)".into()))
    );
    assert_eq!(results[2], Err(PrimitiveError::Llm("network error".into())));
    assert_eq!(
        results[3],
        Err(PrimitiveError::Llm("undecodable reply".into()))
    );
    let shown = format!(
        "{results:?} {p:?} {:?}",
        results
            .each_ref()
            .map(|r| r.as_ref().map_err(ToString::to_string))
    );
    assert!(!shown.contains("SENTINEL"), "{shown}");
}

#[test]
fn llm_error_mapping_never_shows_inner_text() {
    let setup = LlmError::Setup(SetupError::NoRuntime);
    let budget = LlmError::Budget(BudgetError::NoRunCap);
    let miss = LlmError::Transport(TransportError::ReplayMiss {
        key: SECRET_PROMPT.into(),
    });
    let io = LlmError::Transport(TransportError::Io(SECRET_KEY.into()));
    let mapped = [&setup, &budget, &miss, &io].map(map_error);
    assert_eq!(mapped[1], PrimitiveError::Budget);
    for m in &mapped {
        let shown = format!("{m:?} {m}");
        assert!(!shown.contains("SENTINEL"), "{shown}");
    }
    assert!(matches!(&mapped[0], PrimitiveError::Llm(_)));
    assert!(matches!(&mapped[2], PrimitiveError::Llm(_)));
}

#[test]
fn llm_new_rejects_fallbacks_on_a_used_role_only() {
    let rt = runtime();
    let with_fallback = |role| {
        let mut roles = RoleConfigs::defaults();
        roles.get_mut(role).fallbacks = vec!["claude-opus-5".into()];
        Arc::new(LlmClient::fake(roles, FakeTransport::new()))
    };
    let new = |client, config| LlmPrimitives::new(client, rt.handle().clone(), config);
    assert_eq!(
        new(with_fallback(Role::Target), LlmPrimitivesConfig::default()).unwrap_err(),
        LlmPrimitivesError::Fallbacks { role: Role::Target }
    );
    let mut config = LlmPrimitivesConfig::default();
    config.smart_convert.role = Role::Source;
    assert_eq!(
        new(with_fallback(Role::Source), config).unwrap_err(),
        LlmPrimitivesError::Fallbacks { role: Role::Source }
    );
    // An unused role may have fallbacks.
    assert!(new(with_fallback(Role::Judge), LlmPrimitivesConfig::default()).is_ok());
}

#[test]
fn llm_new_rejects_bad_settings_and_current_thread_runtimes() {
    let rt = runtime();
    let client = || {
        Arc::new(LlmClient::fake(
            RoleConfigs::defaults(),
            FakeTransport::new(),
        ))
    };
    for field in ["call_timeout", "max_prompt_bytes", "max_response_bytes"] {
        let mut config = LlmPrimitivesConfig::default();
        match field {
            "call_timeout" => config.call_timeout = Duration::ZERO,
            "max_prompt_bytes" => config.max_prompt_bytes = 0,
            _ => config.max_response_bytes = 0,
        }
        let err = LlmPrimitives::new(client(), rt.handle().clone(), config).unwrap_err();
        assert!(
            matches!(err, LlmPrimitivesError::InvalidConfig { field: f, .. } if f == field),
            "{err:?}"
        );
    }
    let current = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let err = LlmPrimitives::new(
        client(),
        current.handle().clone(),
        LlmPrimitivesConfig::default(),
    )
    .unwrap_err();
    assert_eq!(err, LlmPrimitivesError::CurrentThreadRuntime);
}

#[test]
fn llm_inside_a_runtime_errors_without_deadlock() {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rt = runtime();
        let fake = Arc::new(FakeTransport::new());
        fake.push_raw(reply("never sent"));
        let p = free(&rt, &fake, LlmPrimitivesConfig::default());
        let inside = rt.block_on(async { p.lm("hi") });
        let spawned = rt.block_on(async {
            let p = Arc::new(p);
            tokio::spawn(async move { p.extract("t", "d") })
                .await
                .unwrap()
        });
        tx.send((inside, spawned, fake.calls())).unwrap();
    });
    let (inside, spawned, calls) = rx
        .recv_timeout(Duration::from_secs(20))
        .expect("no deadlock");
    assert_eq!(inside, Err(PrimitiveError::Llm(IN_RUNTIME.into())));
    assert_eq!(spawned, Err(PrimitiveError::Llm(IN_RUNTIME.into())));
    assert_eq!(calls, 0);
}

#[test]
fn llm_call_timeout_covers_retries() {
    // A 529 is retried after at least 1 s of backoff (D34); the 50 ms timeout fires first.
    let rt = runtime();
    let fake = Arc::new(FakeTransport::new());
    fake.push_error(TransportError::Api {
        status: 529,
        error_type: "overloaded_error".into(),
        message: "overloaded".into(),
        request_id: None,
        retry_after: None,
    });
    fake.push_raw(reply("too late"));
    let mut config = LlmPrimitivesConfig::default();
    config.call_timeout = Duration::from_millis(50);
    let p = free(&rt, &fake, config);
    let start = Instant::now();
    assert_eq!(llm_msg(p.lm("slow")), "timed out");
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(fake.calls(), 1, "the retry never started");
}

#[test]
fn llm_response_and_prompt_caps() {
    let rt = runtime();
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(reply(&"x".repeat(10)));
    fake.push_raw(reply(&"x".repeat(11)));
    fake.push_raw(reply(""));
    fake.push_raw(body(HAIKU, "end_turn", &json!([])));
    let mut config = LlmPrimitivesConfig::default();
    config.max_response_bytes = 10;
    config.max_prompt_bytes = 100;
    let p = free(&rt, &fake, config);
    assert_eq!(p.lm("a").unwrap(), "x".repeat(10));
    assert_eq!(llm_msg(p.lm("a")), "response too large");
    assert_eq!(llm_msg(p.lm("a")), "empty reply");
    assert_eq!(llm_msg(p.lm("a")), "empty reply");
    assert_eq!(fake.calls(), 4);

    assert_eq!(llm_msg(p.lm(&"p".repeat(101))), "prompt too large");
    assert!(p.lm(&"p".repeat(100)).is_err(), "nothing scripted is left");
    assert_eq!(fake.calls(), 5, "a prompt at the cap is sent");
    // The template counts: short inputs, long prompt.
    assert_eq!(llm_msg(p.extract("t", "d")), "prompt too large");
    assert_eq!(fake.calls(), 5);
}

#[test]
fn llm_default_prompt_cap_bounds_smart_convert_and_invoke_tool_is_unsupported() {
    let rt = runtime();
    let fake = Arc::new(FakeTransport::new());
    let p = free(&rt, &fake, LlmPrimitivesConfig::default());
    // A value well under the host's 1 MiB JSON cap, over the 64 KiB prompt cap (D36).
    let big = json!({"v": "y".repeat(70 * 1024)});
    assert_eq!(
        llm_msg(p.smart_convert_fallback(&big, "integer")),
        "prompt too large"
    );
    assert!(matches!(
        p.invoke_tool("calculator", &json!({})),
        Err(PrimitiveError::Unsupported(_))
    ));
    assert_eq!(fake.calls(), 0);
}

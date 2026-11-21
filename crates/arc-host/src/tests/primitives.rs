//! The model- and tool-backed primitives (§2.1; D17, D26, D29, D31): `lm`, `extract`,
//! `convert`, `smart-convert` and `invoke-tool` behind [`crate::Primitives`]. Only fakes: no
//! network, no API key.

// `HostConfig` is `#[non_exhaustive]`; the tests set fields on a default one.
#![allow(clippy::field_reassign_with_default)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_core::Value;
use arc_embed::FakeEmbedder;
use serde_json::json;

use super::invoke::{DIM, module, outputs};
use super::workspace_root;
use crate::bindings::arc::cache::host::Host;
use crate::imports::{HostState, WitError, test_state_with};
use crate::{
    ENTRY_FUNCTION, Executor, FakePrimitives, FunctionRegistry, HostConfig, HostError,
    PrimitiveCall, PrimitiveError, Primitives,
};

/// The `use-primitives` guest is registered under this description for nested `do`.
const PRIMS: &str = "run a script of primitive calls";

/// An executor over `fake` plus a registry holding the `use-primitives` guest.
struct Fixture {
    exec: Executor,
    registry: Arc<FunctionRegistry>,
    fake: Arc<FakePrimitives>,
}

impl Fixture {
    fn new(config: &HostConfig, fake: FakePrimitives) -> Self {
        let fake = Arc::new(fake);
        let exec = Executor::with_primitives(config, fake.clone()).unwrap();
        Self::with_exec(exec, fake)
    }

    fn with_exec(exec: Executor, fake: Arc<FakePrimitives>) -> Self {
        let embedder = Arc::new(FakeEmbedder::new(DIM).unwrap());
        let mut registry = FunctionRegistry::new(embedder, exec.config()).unwrap();
        registry
            .register(PRIMS, Arc::new(module(&exec, "use-primitives")))
            .unwrap();
        Self {
            exec,
            registry: Arc::new(registry),
            fake,
        }
    }

    /// Runs `use-primitives` with `ops` as "the script"; returns `result <k>` → outcome.
    fn script(&self, ops: &Value) -> BTreeMap<String, Value> {
        let embedder = Arc::new(FakeEmbedder::new(DIM).unwrap());
        let mut ctx = arc_core::Context::new(embedder, arc_core::ContextConfig::default()).unwrap();
        let module = module(&self.exec, "use-primitives");
        let inv = self
            .exec
            .invoke(
                &mut ctx,
                &self.registry,
                &module,
                &outputs(&[("the script", ops.clone())]),
            )
            .unwrap();
        assert_eq!(ctx.depth(), 1, "the payload layer was popped");
        inv.outputs.into_iter().collect()
    }
}

fn ok(v: Value) -> Value {
    Value::Object([("ok".to_owned(), v)].into_iter().collect())
}

/// The `err` kind of a recorded outcome, e.g. `"limit"`.
fn kind(outcome: &Value) -> &str {
    outcome["err"]
        .as_str()
        .unwrap_or_else(|| panic!("expected an error, got {outcome}"))
}

fn err_msg(outcome: &Value) -> &str {
    outcome["msg"].as_str().unwrap()
}

/// A JSON-text argument: the guest sends strings verbatim.
fn j(v: &Value) -> String {
    v.to_string()
}

fn state(config: &HostConfig, fake: &Arc<FakePrimitives>) -> HostState {
    test_state_with(config, ENTRY_FUNCTION, fake.clone())
}

fn wit_err(r: wasmtime::Result<Result<String, WitError>>) -> WitError {
    r.unwrap().unwrap_err()
}

#[test]
fn primitives_unsupported_with_no_primitives() {
    // `Executor::new` uses `NoPrimitives`.
    let exec = Executor::new(&HostConfig::default()).unwrap();
    let f = Fixture::with_exec(exec, Arc::new(FakePrimitives::new()));
    let r = f.script(&json!([
        {"lm": "hi"},
        {"extract": ["some text", "a number"]},
        {"smart_convert": [j(&json!("twelve")), "integer"]},
        {"invoke_tool": ["calculator", "{}"]},
        {"convert": [j(&json!("1,234")), "integer"]},
    ]));
    for (k, name) in ["lm", "extract", "smart-convert", "invoke-tool"]
        .iter()
        .enumerate()
    {
        let outcome = &r[&format!("result {k}")];
        assert_eq!(kind(outcome), "unsupported", "{name}");
        assert_eq!(
            err_msg(outcome),
            format!("{name} not available in this host")
        );
    }
    // `convert` is deterministic: it works without a model.
    assert_eq!(r["result 4"], ok(json!(1234)));
}

#[test]
fn primitives_fake_round_trip_records_exact_arguments() {
    let fake = FakePrimitives::new();
    fake.push_lm(Ok("hello, guest".into()))
        .push_extract(Ok(r#"{"total": 42}"#.into()))
        .push_smart_convert(Ok("12".into()))
        .push_invoke_tool(Ok("[1, 2, 3]".into()));
    let f = Fixture::new(&HostConfig::default(), fake);
    let r = f.script(&json!([
        {"lm": "say hello"},
        {"extract": ["the total is forty-two", "the total"]},
        {"smart_convert": [j(&json!("twelve")), "integer"]},
        {"invoke_tool": ["calculator", j(&json!({"op": "sum", "of": [1, 2]}))]},
    ]));
    assert_eq!(r["result 0"], ok(json!("hello, guest")));
    assert_eq!(r["result 1"], ok(json!({"total": 42})));
    assert_eq!(r["result 2"], ok(json!(12)));
    assert_eq!(r["result 3"], ok(json!([1, 2, 3])));
    assert_eq!(
        f.fake.calls(),
        [
            PrimitiveCall::Lm {
                prompt: "say hello".into()
            },
            PrimitiveCall::Extract {
                text: "the total is forty-two".into(),
                description: "the total".into()
            },
            PrimitiveCall::SmartConvert {
                value: json!("twelve"),
                target: "integer".into()
            },
            PrimitiveCall::InvokeTool {
                name: "calculator".into(),
                args: json!({"op": "sum", "of": [1, 2]})
            },
        ]
    );
}

#[test]
fn primitives_convert_through_the_guest() {
    let f = Fixture::new(&HostConfig::default(), FakePrimitives::new());
    let r = f.script(&json!([
        {"convert": [j(&json!("1,234.5")), "number"]},
        {"convert": [j(&json!("50%")), "number"]},
        {"convert": [j(&json!("yes")), "boolean"]},
        {"convert": [j(&json!("abc")), "integer"]},
        {"convert": ["1", "a date"]},
        {"convert": ["{not json", "integer"]},
    ]));
    assert_eq!(r["result 0"], ok(json!(1234.5)));
    assert_eq!(r["result 1"], ok(json!(0.5)));
    assert_eq!(r["result 2"], ok(json!(true)));
    assert_eq!(kind(&r["result 3"]), "invalid-json");
    assert_eq!(kind(&r["result 4"]), "unsupported");
    assert_eq!(kind(&r["result 5"]), "invalid-json");
    assert!(f.fake.calls().is_empty(), "convert never asks the model");
}

#[test]
fn primitives_smart_convert_calls_the_model_only_when_convert_fails() {
    let fake = FakePrimitives::new();
    fake.push_smart_convert(Ok("12".into()))
        .push_smart_convert(Ok(r#""2026-11-21""#.into()));
    let f = Fixture::new(&HostConfig::default(), fake);
    let r = f.script(&json!([
        {"smart_convert": [j(&json!("1,234")), "integer"]},
        {"smart_convert": [j(&json!("75%")), "number"]},
        {"smart_convert": [j(&json!("twelve")), "integer"]},
        {"smart_convert": [j(&json!("today")), "a date"]},
        {"smart_convert": ["{not json", "integer"]},
    ]));
    assert_eq!(r["result 0"], ok(json!(1234)));
    assert_eq!(r["result 1"], ok(json!(0.75)));
    assert_eq!(r["result 2"], ok(json!(12)));
    assert_eq!(r["result 3"], ok(json!("2026-11-21")));
    // Invalid input JSON is the guest's error: no model call.
    assert_eq!(kind(&r["result 4"]), "invalid-json");
    assert_eq!(
        f.fake.calls(),
        [
            PrimitiveCall::SmartConvert {
                value: json!("twelve"),
                target: "integer".into()
            },
            PrimitiveCall::SmartConvert {
                value: json!("today"),
                target: "a date".into()
            },
        ]
    );
}

#[test]
fn primitives_model_output_is_validated() {
    let mut config = HostConfig::default();
    config.max_json_bytes = 1000;
    config.max_json_depth = 8;
    config.max_text_bytes = 10;
    let fake = Arc::new(FakePrimitives::new());
    fake.push_extract(Ok("not json".into()))
        .push_extract(Ok(format!("\"{}\"", "x".repeat(1000))))
        .push_extract(Ok(format!("{}{}", "[".repeat(9), "]".repeat(9))))
        .push_extract(Ok(format!("{}{}", "[".repeat(5000), "]".repeat(5000))))
        .push_extract(Ok(format!("{}{}", "[".repeat(8), "]".repeat(8))))
        .push_smart_convert(Ok("{".into()))
        .push_invoke_tool(Ok("nope".into()))
        .push_extract(Ok(" { \"a\" :  1 } ".into()))
        .push_lm(Ok("é".repeat(20)));
    let mut s = state(&config, &fake);
    for what in ["invalid", "oversized", "too deep", "far too deep"] {
        assert!(
            matches!(
                wit_err(s.extract("t".into(), "d".into())),
                WitError::InvalidJson(_)
            ),
            "{what}"
        );
    }
    // At the depth limit it is accepted.
    let deep = s.extract("t".into(), "d".into()).unwrap().unwrap();
    assert_eq!(deep, format!("{}{}", "[".repeat(8), "]".repeat(8)));
    assert!(matches!(
        wit_err(s.smart_convert(j(&json!("x")), "integer".into())),
        WitError::InvalidJson(_)
    ));
    assert!(matches!(
        wit_err(s.invoke_tool("t".into(), "{}".into())),
        WitError::InvalidJson(_)
    ));
    // Valid output reaches the guest re-serialised.
    assert_eq!(
        s.extract("t".into(), "d".into()).unwrap().unwrap(),
        r#"{"a":1}"#
    );
    // `lm` text is cut to `max_text_bytes` on a char boundary.
    assert_eq!(s.lm("p".into()).unwrap().unwrap(), "é".repeat(5));
}

#[test]
fn primitives_model_output_counts_against_parsed_json_bytes() {
    let mut config = HostConfig::default();
    config.max_parsed_json_bytes = 10;
    let fake = Arc::new(FakePrimitives::new());
    fake.push_extract(Ok("[1,2,3,4]".into()))
        .push_extract(Ok("[1,2]".into()));
    let mut s = state(&config, &fake);
    s.extract("t".into(), "d".into()).unwrap().unwrap();
    assert!(matches!(
        wit_err(s.extract("t".into(), "d".into())),
        WitError::Limit(_)
    ));
}

#[test]
fn primitives_error_messages_are_cut_to_the_text_limit() {
    let mut config = HostConfig::default();
    config.max_text_bytes = 16;
    let fake = Arc::new(FakePrimitives::new());
    fake.push_lm(Err(PrimitiveError::Llm("m".repeat(100))))
        .push_extract(Err(PrimitiveError::InvalidJson("i".repeat(100))))
        .push_invoke_tool(Err(PrimitiveError::Unsupported("u".repeat(100))));
    let mut s = state(&config, &fake);
    let msg = |e: WitError| match e {
        WitError::Llm(m) => ("llm", m),
        WitError::InvalidJson(m) => ("invalid-json", m),
        WitError::Unsupported(m) => ("unsupported", m),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(msg(wit_err(s.lm("p".into()))), ("llm", "m".repeat(16)));
    assert_eq!(
        msg(wit_err(s.extract("t".into(), "d".into()))),
        ("invalid-json", "i".repeat(16))
    );
    assert_eq!(
        msg(wit_err(s.invoke_tool("t".into(), "{}".into()))),
        ("unsupported", "u".repeat(16))
    );
}

#[test]
fn primitives_slow_fake_does_not_time_the_guest_out() {
    let mut config = HostConfig::default();
    config.guest_time_budget = Duration::from_millis(150);
    let fake = FakePrimitives::new().with_delay(Duration::from_millis(300));
    fake.push_lm(Ok("a".into())).push_lm(Ok("b".into()));
    let f = Fixture::new(&config, fake);
    let started = Instant::now();
    let r = f.script(&json!([{"lm": "1"}, {"lm": "2"}]));
    assert!(started.elapsed() >= Duration::from_millis(600));
    assert_eq!(r["result 0"], ok(json!("a")));
    assert_eq!(r["result 1"], ok(json!("b")));
}

#[test]
fn primitives_refused_and_budget_reach_the_guest_once() {
    let fake = FakePrimitives::new();
    // A retry would get the second, successful response.
    fake.push_lm(Err(PrimitiveError::Refused))
        .push_lm(Ok("retried".into()))
        .push_extract(Err(PrimitiveError::Budget))
        .push_extract(Ok("1".into()))
        .push_smart_convert(Err(PrimitiveError::Refused))
        .push_smart_convert(Ok("1".into()))
        .push_invoke_tool(Err(PrimitiveError::Budget))
        .push_invoke_tool(Ok("1".into()));
    let f = Fixture::new(&HostConfig::default(), fake);
    let r = f.script(&json!([
        {"lm": "p"},
        {"extract": ["t", "d"]},
        {"smart_convert": [j(&json!("x")), "integer"]},
        {"invoke_tool": ["t", "{}"]},
    ]));
    let expected = [
        json!({"err": "llm", "msg": "refused"}),
        json!({"err": "llm", "msg": "budget"}),
        json!({"err": "llm", "msg": "refused"}),
        json!({"err": "llm", "msg": "budget"}),
    ];
    for (k, e) in expected.iter().enumerate() {
        assert_eq!(&r[&format!("result {k}")], e, "result {k}");
    }
    assert_eq!(
        f.fake.calls().len(),
        4,
        "each primitive was called exactly once"
    );
}

#[test]
fn primitives_call_cap_returns_limit_without_calling() {
    let mut config = HostConfig::default();
    config.max_primitive_calls = 3;
    let fake = FakePrimitives::new();
    for _ in 0..5 {
        fake.push_lm(Ok("x".into()));
    }
    fake.push_smart_convert(Ok("1".into()));
    let f = Fixture::new(&config, fake);
    let r = f.script(&json!([
        // Deterministic conversions do not count, even through smart-convert.
        {"repeat": [5, {"convert": ["\"7\"", "integer"]}]},
        {"repeat": [5, {"smart_convert": ["\"7\"", "integer"]}]},
        {"lm": "1"},
        {"smart_convert": ["\"seven\"", "integer"]},
        {"lm": "2"},
        {"lm": "3"},
        {"extract": ["t", "d"]},
        {"invoke_tool": ["t", "{}"]},
        {"smart_convert": ["\"eight\"", "integer"]},
        // Still free once the cap is reached.
        {"convert": ["\"7\"", "integer"]},
    ]));
    assert_eq!(r["result 2"], ok(json!("x")));
    assert_eq!(r["result 3"], ok(json!(1)));
    assert_eq!(r["result 4"], ok(json!("x")));
    for k in 5..=8 {
        assert_eq!(kind(&r[&format!("result {k}")]), "limit", "result {k}");
    }
    assert_eq!(r["result 9"], ok(json!(7)));
    assert_eq!(f.fake.calls().len(), 3);
}

#[test]
fn primitives_time_cap_returns_limit_without_calling() {
    let mut config = HostConfig::default();
    config.max_primitive_time = Duration::from_millis(100);
    let fake = FakePrimitives::new().with_delay(Duration::from_millis(150));
    fake.push_lm(Ok("x".into())).push_lm(Ok("y".into()));
    let f = Fixture::new(&config, fake);
    let r = f.script(&json!([{"lm": "1"}, {"lm": "2"}, {"invoke_tool": ["t", "{}"]}]));
    // The first call starts under the cap and runs to completion (no pre-emption).
    assert_eq!(r["result 0"], ok(json!("x")));
    assert_eq!(kind(&r["result 1"]), "limit");
    assert_eq!(kind(&r["result 2"]), "limit");
    assert_eq!(f.fake.calls().len(), 1);
}

#[test]
fn primitives_caps_shared_across_do() {
    // Calls: the caller makes one, the callee two; the cap is two.
    let mut config = HostConfig::default();
    config.max_primitive_calls = 2;
    let fake = FakePrimitives::new();
    for _ in 0..3 {
        fake.push_lm(Ok("x".into()));
    }
    let f = Fixture::new(&config, fake);
    let callee = json!({"the script": [{"lm": "callee 1"}, {"lm": "callee 2"}]});
    let r = f.script(&json!([{"lm": "caller"}, {"do": [PRIMS, j(&callee)]}]));
    assert_eq!(r["result 0"], ok(json!("x")));
    let inner = &r["result 1"]["ok"];
    assert_eq!(inner["result 0"], ok(json!("x")));
    assert_eq!(kind(&inner["result 1"]), "limit");
    assert_eq!(f.fake.calls().len(), 2);

    // Time: the caller uses it all, the callee gets none.
    let mut config = HostConfig::default();
    config.max_primitive_time = Duration::from_millis(100);
    let fake = FakePrimitives::new().with_delay(Duration::from_millis(150));
    fake.push_lm(Ok("x".into())).push_lm(Ok("y".into()));
    let f = Fixture::new(&config, fake);
    let callee = json!({"the script": [{"lm": "callee"}]});
    let r = f.script(&json!([{"lm": "caller"}, {"do": [PRIMS, j(&callee)]}]));
    assert_eq!(r["result 0"], ok(json!("x")));
    assert_eq!(kind(&r["result 1"]["ok"]["result 0"]), "limit");
    assert_eq!(f.fake.calls().len(), 1);
}

#[test]
fn primitives_zero_caps_are_rejected_by_validate() {
    let defaults = HostConfig::default();
    assert_eq!(defaults.max_primitive_calls, 64);
    assert_eq!(defaults.max_primitive_time, Duration::from_secs(120));
    let mut config = HostConfig::default();
    config.max_primitive_calls = 0;
    assert!(matches!(
        config.validate(),
        Err(HostError::InvalidConfig {
            field: "max_primitive_calls",
            ..
        })
    ));
    let mut config = HostConfig::default();
    config.max_primitive_time = Duration::ZERO;
    assert!(matches!(
        config.validate(),
        Err(HostError::InvalidConfig {
            field: "max_primitive_time",
            ..
        })
    ));
}

#[test]
fn primitives_input_caps_text() {
    let mut config = HostConfig::default();
    config.max_text_bytes = 100;
    let fake = Arc::new(FakePrimitives::new());
    let mut s = state(&config, &fake);
    let long = "a".repeat(101);
    let limit = |r| matches!(wit_err(r), WitError::Limit(_));
    assert!(limit(s.lm(long.clone())), "prompt");
    assert!(limit(s.extract(long.clone(), "d".into())), "text");
    assert!(limit(s.extract("t".into(), long.clone())), "description");
    assert!(limit(s.invoke_tool(long.clone(), "{}".into())), "name");
    assert!(limit(s.convert("1".into(), long.clone())), "convert target");
    assert!(
        limit(s.smart_convert("\"x\"".into(), long.clone())),
        "smart-convert target"
    );
    assert!(
        fake.calls().is_empty(),
        "nothing reached the implementation"
    );
    // At the limit the inputs pass (and the empty fake answers `llm`).
    let exact = "a".repeat(100);
    assert!(matches!(wit_err(s.lm(exact.clone())), WitError::Llm(_)));
    assert!(matches!(
        wit_err(s.extract(exact.clone(), exact.clone())),
        WitError::Llm(_)
    ));
    assert!(matches!(
        wit_err(s.invoke_tool(exact.clone(), "{}".into())),
        WitError::Llm(_)
    ));
    assert_eq!(fake.calls().len(), 3);
}

#[test]
fn primitives_input_caps_json() {
    let mut config = HostConfig::default();
    config.max_json_bytes = 100;
    config.max_json_depth = 4;
    let fake = Arc::new(FakePrimitives::new());
    let mut s = state(&config, &fake);
    let big = j(&json!("x".repeat(100)));
    let deep = format!("{}{}", "[".repeat(5), "]".repeat(5));
    for (what, args) in [("oversized", &big), ("too deep", &deep)] {
        assert!(
            matches!(
                wit_err(s.invoke_tool("t".into(), args.clone())),
                WitError::Limit(_)
            ),
            "invoke-tool {what}"
        );
        assert!(
            matches!(
                wit_err(s.smart_convert(args.clone(), "a date".into())),
                WitError::Limit(_)
            ),
            "smart-convert {what}"
        );
        assert!(
            matches!(
                wit_err(s.convert(args.clone(), "string".into())),
                WitError::Limit(_)
            ),
            "convert {what}"
        );
    }
    assert!(matches!(
        wit_err(s.invoke_tool("t".into(), "{oops".into())),
        WitError::InvalidJson(_)
    ));
    assert!(
        fake.calls().is_empty(),
        "nothing reached the implementation"
    );
}

#[test]
fn primitives_input_caps_through_the_guest() {
    let mut config = HostConfig::default();
    config.max_text_bytes = 100;
    let f = Fixture::new(&config, FakePrimitives::new());
    let long = "a".repeat(101);
    let r = f.script(&json!([
        {"lm": long},
        {"extract": [long, "d"]},
        {"invoke_tool": [long, "{}"]},
    ]));
    for k in 0..3 {
        assert_eq!(kind(&r[&format!("result {k}")]), "limit", "result {k}");
    }
    assert!(
        f.fake.calls().is_empty(),
        "nothing reached the implementation"
    );
}

/// Packages `arc-host` reaches through normal and build dependencies in `Cargo.lock`.
fn reachable_packages(lock: &toml::Table, root: &str) -> BTreeSet<String> {
    let packages = lock["package"].as_array().unwrap();
    let deps = |name: &str| -> Vec<String> {
        packages
            .iter()
            .filter(|p| p["name"].as_str() == Some(name))
            .flat_map(|p| {
                p.get("dependencies")
                    .and_then(toml::Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            })
            .filter_map(|d| {
                d.as_str()
                    .map(|s| s.split(' ').next().unwrap_or(s).to_owned())
            })
            .collect()
    };
    let mut seen = BTreeSet::new();
    let mut todo = vec![root.to_owned()];
    while let Some(name) = todo.pop() {
        if seen.insert(name.clone()) {
            todo.extend(deps(&name));
        }
    }
    seen
}

#[test]
fn primitives_no_llm_or_network_dependency() {
    // No dependency on `arc-llm` and nothing that can open a network connection: the trait is
    // the only path to a model, and the only real implementation is M3/06's guarded adapter.
    let manifest: toml::Table =
        std::fs::read_to_string(workspace_root().join("crates/arc-host/Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
    let direct: Vec<&String> = manifest["dependencies"]
        .as_table()
        .unwrap()
        .keys()
        .collect();
    assert!(direct.iter().any(|d| *d == "wasmtime"), "positive control");
    let lock: toml::Table = std::fs::read_to_string(workspace_root().join("Cargo.lock"))
        .unwrap()
        .parse()
        .unwrap();
    // Over-approximates (features are not resolved), so a hit on a forbidden name is real
    // enough to look at.
    let reachable = reachable_packages(&lock, "arc-host");
    assert!(reachable.contains("wasmtime"), "positive control");
    for forbidden in [
        "arc-llm",
        "reqwest",
        "hyper",
        "ureq",
        "rustls",
        "tokio",
        "native-tls",
        "openssl",
        "curl",
    ] {
        assert!(
            !reachable.contains(forbidden),
            "arc-host reaches {forbidden}"
        );
    }
    // No API-key lookup in the crate's own code.
    for entry in std::fs::read_dir(workspace_root().join("crates/arc-host/src")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("API_KEY"), "{}", path.display());
        }
    }
}

#[test]
fn fake_primitives_answer_in_order_and_default_to_llm() {
    let fake = FakePrimitives::new();
    fake.push_lm(Ok("1".into())).push_lm(Ok("2".into()));
    assert_eq!(fake.lm("a"), Ok("1".into()));
    assert_eq!(fake.lm("b"), Ok("2".into()));
    assert!(matches!(fake.lm("c"), Err(PrimitiveError::Llm(_))));
    assert_eq!(fake.calls().len(), 3);
}

//! Schema-enforced replies (M5/03 PR b, D61): B1-B5, B9, B10 through `arc-build`'s phases.
//! J's and T's cases are in `judge::tests` and `root::tests`, B6a's in `cost::tests`.

// `BuilderConfig` is `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default)]

use std::sync::Arc;

use arc_llm::replay::{Fixture, Recorded, request_key};
use arc_llm::wire::{MessagesRequest, OutputFormat};
use arc_llm::{FakeTransport, LlmClient, Role, RoleConfigs};
use serde_json::json;

use super::*;
use crate::artifacts::{Decomposition, Isolation};
use crate::config::{BuilderConfig, ConfigError, MAX_DEPTH_CEILING, MAX_FORMAT_RETRIES_CEILING};
use crate::error::{Phase, PhaseError};
use crate::phases::Builder;
use crate::test_support::{
    body, budget, builder_with, fenced, private_tempdir, reask_problems, script, system_text, texts,
};

const QUERY: &str = "QUERY-SENTINEL: Ann picks 3 apples, then 4 apples. How many in all?";
const TRANSCRIPT: &str = "TRANSCRIPT-SENTINEL: 3 + 4 = 7. The answer is 7.";

/// The raw query [`PARAMS`]'s template gives back with its values (D68 d).
const SEED: &str = "Ann picks 3 apples, then 4 apples.";
const ISO: &str = r#"{"input": "Ann picks 3 apples, then 4 apples. How many in all?",
  "expected_output": "7"}"#;
const DECOMP: &str = r#"{"operations": [{"id": "o1", "description": "add the apples",
  "inputs": ["apples in the morning", "apples in the afternoon"],
  "reusable": true, "children": []}]}"#;
const PARAMS: &str = r#"{"template": "Ann picks {{1}} apples, then {{2}} apples.",
  "parameters": [
    {"description": "apples in the morning", "value": 3, "format_example": "3",
     "valid_range": "a non-negative integer",
     "kind": "integer", "shape": "scalar", "min": 0, "max": null},
    {"description": "apples in the afternoon", "value": 4, "format_example": "4",
     "valid_range": "a non-negative integer",
     "kind": "integer", "shape": "scalar", "min": 0, "max": null}],
  "answer": {"kind": "integer", "shape": "scalar", "min": 0, "max": null},
  "conditions": [], "other_conditions": false}"#;
const PLAN: &str = r#"{"functions": [
  {"id": "root", "description": "compute the total apples picked",
   "inputs": ["apples in the morning", "apples in the afternoon"],
   "outputs": ["total apples picked"], "calls": []}],
  "order": ["root"], "root": "root"}"#;

const ISOLATION_SCHEMA: &str = r#"{"type":"object","properties":{"input":{"type":"string"},"expected_output":{"type":"string"}},"required":["input","expected_output"],"additionalProperties":false}"#;
const PARAMETERS_SCHEMA: &str = r##"{"type":"object","properties":{"template":{"type":"string"},"parameters":{"type":"array","items":{"type":"object","properties":{"description":{"type":"string"},"value":{"$ref":"#/$defs/value"},"format_example":{"type":"string"},"valid_range":{"type":"string"},"kind":{"type":"string"},"shape":{"type":"string"},"min":{"$ref":"#/$defs/bound"},"max":{"$ref":"#/$defs/bound"}},"required":["description","value","format_example","valid_range","kind","shape","min","max"],"additionalProperties":false}},"answer":{"type":"object","properties":{"kind":{"type":"string"},"shape":{"type":"string"},"min":{"$ref":"#/$defs/bound"},"max":{"$ref":"#/$defs/bound"}},"required":["kind","shape","min","max"],"additionalProperties":false},"conditions":{"type":"array","items":{"type":"object","properties":{"name":{"type":"string"},"first":{"type":"number"},"second":{"type":"number"}},"required":["name","first","second"],"additionalProperties":false}},"other_conditions":{"type":"boolean"}},"required":["template","parameters","answer","conditions","other_conditions"],"additionalProperties":false,"$defs":{"scalar":{"type":["string","number","boolean","null"]},"pair":{"type":"object","properties":{"name":{"type":"string"},"value":{"$ref":"#/$defs/scalar"}},"required":["name","value"],"additionalProperties":false},"value":{"anyOf":[{"$ref":"#/$defs/scalar"},{"type":"array","items":{"$ref":"#/$defs/scalar"}},{"type":"array","items":{"type":"array","items":{"$ref":"#/$defs/scalar"}}},{"type":"array","items":{"$ref":"#/$defs/pair"}}]},"bound":{"type":["number","null"]}}}"##;
const PLAN_SCHEMA: &str = r#"{"type":"object","properties":{"functions":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"inputs":{"type":"array","items":{"type":"string"}},"outputs":{"type":"array","items":{"type":"string"}},"calls":{"type":"array","items":{"type":"string"}}},"required":["id","description","inputs","outputs","calls"],"additionalProperties":false}},"order":{"type":"array","items":{"type":"string"}},"root":{"type":"string"}},"required":["functions","order","root"],"additionalProperties":false}"#;
const DECOMPOSITION_2_SCHEMA: &str = r##"{"type":"object","properties":{"operations":{"type":"array","items":{"$ref":"#/$defs/op1"}}},"required":["operations"],"additionalProperties":false,"$defs":{"op1":{"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"inputs":{"type":"array","items":{"type":"string"}},"reusable":{"type":"boolean"},"children":{"type":"array","items":{"$ref":"#/$defs/op2"}}},"required":["id","description","inputs","reusable","children"],"additionalProperties":false},"op2":{"type":"object","properties":{"id":{"type":"string"},"description":{"type":"string"},"inputs":{"type":"array","items":{"type":"string"}},"reusable":{"type":"boolean"}},"required":["id","description","inputs","reusable"],"additionalProperties":false}}}"##;

fn cfg(retries: u32) -> BuilderConfig {
    let mut c = BuilderConfig::default();
    c.max_format_retries = retries;
    c
}

fn builder(fake: &Arc<FakeTransport>, c: BuilderConfig) -> Builder {
    builder_with(fake, RoleConfigs::defaults(), c)
}

fn iso() -> Isolation {
    serde_json::from_str(ISO).unwrap()
}

fn decomp() -> Decomposition {
    serde_json::from_str(DECOMP).unwrap()
}

/// The schema a request carries, as sent.
fn sent_schema(req: &MessagesRequest) -> String {
    match req.format() {
        Some(OutputFormat::JsonSchema { schema }) => serde_json::to_string(schema).unwrap(),
        None => panic!("no format in {req:?}"),
    }
}

// ---- B1: every structured call sends its schema ----

#[test]
fn schemas_equal_their_golden_values() {
    let s = Schemas::new(2).unwrap();
    let json = |x: &JsonSchema| serde_json::to_string(x).unwrap();
    assert_eq!(json(&s.isolation), ISOLATION_SCHEMA);
    assert_eq!(json(&s.decomposition), DECOMPOSITION_2_SCHEMA);
    assert_eq!(json(&s.parameters), PARAMETERS_SCHEMA);
    assert_eq!(json(&s.plan), PLAN_SCHEMA);
}

#[tokio::test]
async fn phases_send_their_schema_and_a_bare_object_prompt() {
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO, DECOMP, PARAMS, PLAN]);
    let b = builder(&fake, cfg(0));
    b.analyze(SEED, TRANSCRIPT, &[]).await.unwrap();
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 4);
    let schemas = b.schemas();
    let wanted = [
        &schemas.isolation,
        &schemas.decomposition,
        &schemas.parameters,
        &schemas.plan,
    ];
    for (req, schema) in reqs.iter().zip(wanted) {
        assert_eq!(sent_schema(req), serde_json::to_string(schema).unwrap());
        assert_eq!(req.model, "claude-opus-5-5");
        let system = system_text(req);
        assert!(!system.contains("```"), "a fence instruction in {system}");
        assert!(
            system.contains("Reply with the JSON object only"),
            "{system}"
        );
    }
    assert_eq!(sent_schema(&reqs[0]), ISOLATION_SCHEMA);
    assert_eq!(sent_schema(&reqs[2]), PARAMETERS_SCHEMA);
    assert_eq!(sent_schema(&reqs[3]), PLAN_SCHEMA);
    let phase2 = system_text(&reqs[1]);
    assert!(phase2.contains("at most 6 levels deep"), "{phase2}");
}

// ---- B5: the depth cap ----

/// A decomposition whose one chain of operations is `depth` levels deep.
fn chain(depth: usize) -> Value {
    let mut op = json!({"id": format!("o{depth}"), "description": "d", "inputs": [],
                        "reusable": false, "children": []});
    for level in (1..depth).rev() {
        op = json!({"id": format!("o{level}"), "description": "d", "inputs": [],
                    "reusable": false, "children": [op]});
    }
    json!({ "operations": [op] })
}

/// `value` with the deepest `"children": []` removed (the deepest level has no such field).
fn without_leaf_children(mut value: Value) -> Value {
    let mut node = &mut value["operations"][0];
    while node["children"].as_array().is_some_and(|c| !c.is_empty()) {
        node = &mut node["children"][0];
    }
    node.as_object_mut().unwrap().remove("children");
    value
}

#[test]
fn phase2_schema_accepts_max_depth_and_refuses_a_child_below() {
    for depth in 1..=MAX_DEPTH_CEILING {
        let schema = Schemas::new(depth).unwrap().decomposition;
        let root = schema.as_value();
        let legal = without_leaf_children(chain(depth));
        assert_eq!(
            conforms(root, root, &legal, "reply"),
            Ok(()),
            "depth {depth}"
        );
        // Below the deepest level: even an empty `children` is not in the schema.
        let err = conforms(root, root, &chain(depth), "reply").unwrap_err();
        assert!(err.contains("unknown field \"children\""), "{depth}: {err}");
        let deeper = without_leaf_children(chain(depth + 1));
        let err = conforms(root, root, &deeper, "reply").unwrap_err();
        assert!(err.contains("unknown field \"children\""), "{depth}: {err}");
    }
}

#[tokio::test]
async fn phase2_reply_deeper_than_max_depth_is_structural() {
    let mut c = cfg(MAX_FORMAT_RETRIES_CEILING);
    c.max_depth = 2;
    let fake = Arc::new(FakeTransport::new());
    let deep = without_leaf_children(chain(3)).to_string();
    script(&fake, &[&deep, DECOMP]);
    let err = builder(&fake, c.clone())
        .decompose(QUERY, TRANSCRIPT, &iso())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, PhaseError::Schema { phase: Phase::Decomposition, problem }
            if problem.contains("children[0] has an unknown field \"children\"")),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 1);
    // At the cap the reply is accepted, the deepest operation with no children.
    let fake = Arc::new(FakeTransport::new());
    let legal = without_leaf_children(chain(2)).to_string();
    script(&fake, &[&legal]);
    let got = builder(&fake, c)
        .decompose(QUERY, TRANSCRIPT, &iso())
        .await
        .unwrap();
    assert_eq!(got.operations[0].children[0].children, []);
}

#[test]
fn max_depth_above_the_ceiling_is_a_config_error() {
    let mut c = BuilderConfig::default();
    c.max_depth = MAX_DEPTH_CEILING;
    assert_eq!(c.validate(), Ok(()));
    c.max_depth = MAX_DEPTH_CEILING + 1;
    let want = ConfigError::DepthTooLarge {
        value: MAX_DEPTH_CEILING + 1,
    };
    assert_eq!(c.validate(), Err(want.clone()));
    let mut ok = c.clone();
    ok.max_depth = MAX_DEPTH_CEILING;
    let client = Arc::new(LlmClient::fake(
        RoleConfigs::defaults(),
        FakeTransport::new(),
    ));
    let err = Builder::new(client, c, budget(&ok)).unwrap_err();
    assert_eq!(err, want);
}

// ---- B2: structural problems end the call ----

/// A reply body with these content blocks and stop reason.
fn raw(content: &Value, stop: &str) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": content, "stop_reason": stop,
        "usage": {"input_tokens": 100, "output_tokens": 50},
    })
    .to_string()
}

/// Which phase a B2 case runs.
#[derive(Debug, Clone, Copy)]
enum Run {
    Isolation,
    Parameters,
    Planning,
}

impl Run {
    fn phase(self) -> Phase {
        match self {
            Run::Isolation => Phase::Isolation,
            Run::Parameters => Phase::Parameters,
            Run::Planning => Phase::Planning,
        }
    }

    fn valid(self) -> &'static str {
        match self {
            Run::Isolation => ISO,
            Run::Parameters => PARAMS,
            Run::Planning => PLAN,
        }
    }

    async fn on(self, b: &Builder) -> Result<(), PhaseError> {
        let (params, _, _) =
            crate::validate::contract::split(serde_json::from_str(PARAMS).unwrap());
        match self {
            Run::Isolation => b.isolate(QUERY, TRANSCRIPT).await.map(drop),
            Run::Parameters => b
                .recognize_parameters(SEED, &iso(), &decomp())
                .await
                .map(drop),
            Run::Planning => (b.plan(TRANSCRIPT, &iso(), &decomp(), &params, &[]).await).map(drop),
        }
    }
}

/// Every problem class of D61 f 2 (one table, hence long): a raw reply body, the phase it is sent to, and a needle of
/// its problem.
#[allow(clippy::too_many_lines)]
fn structural_cases() -> Vec<(&'static str, Run, String, &'static str)> {
    let text = |t: &str| body(t, "end_turn");
    let pos = r#"{"template": "{{1}}", "parameters": [["apples", 3, "3", "n"]]}"#;
    let v = |value: &str| PARAMS.replacen(r#""value": 3"#, &format!(r#""value": {value}"#), 1);
    vec![
        (
            "fence",
            Run::Isolation,
            text(&fenced(ISO)),
            "not one bare JSON object",
        ),
        (
            "prose",
            Run::Isolation,
            text(&format!("Here it is: {ISO}")),
            "not one bare",
        ),
        (
            "trailing data",
            Run::Isolation,
            text(&format!("{ISO} {{}}")),
            "text after",
        ),
        (
            "trailing prose",
            Run::Isolation,
            text(&format!("{ISO}\nDone.")),
            "text after",
        ),
        (
            "second text block",
            Run::Isolation,
            raw(
                &json!([{"type": "text", "text": ISO}, {"type": "text", "text": ISO}]),
                "end_turn",
            ),
            "2 text blocks",
        ),
        (
            "other block type",
            Run::Isolation,
            raw(
                &json!([{"type": "text", "text": ISO}, {"type": "mystery", "x": 1}]),
                "end_turn",
            ),
            "not text or thinking",
        ),
        (
            "duplicate name",
            Run::Isolation,
            text(r#"{"input": "a", "input": "b", "expected_output": "7"}"#),
            "duplicate key \"input\"",
        ),
        (
            "unknown field",
            Run::Isolation,
            text(&ISO.replacen('{', r#"{"confidence": 1, "#, 1)),
            "unknown field \"confidence\"",
        ),
        (
            "missing field",
            Run::Isolation,
            text(r#"{"input": "x"}"#),
            "lacks the field",
        ),
        (
            "wrong type",
            Run::Isolation,
            text(r#"{"input": "x", "expected_output": 7}"#),
            "must be string",
        ),
        (
            "positional",
            Run::Parameters,
            text(pos),
            "parameters[0] must be object",
        ),
        (
            "object value",
            Run::Parameters,
            text(&v(r#"{"a": 1}"#)),
            "none of the allowed",
        ),
        (
            "value 3 deep",
            Run::Parameters,
            text(&v("[[[1]]]")),
            "none of the allowed",
        ),
        (
            "record of lists",
            Run::Parameters,
            text(&v(r#"[{"name": "a", "value": [1]}]"#)),
            "none of the allowed",
        ),
        (
            "granularity",
            Run::Planning,
            text(&PLAN.replacen('{', r#"{"granularity": "fine", "#, 1)),
            "unknown field \"granularity\"",
        ),
        (
            "stop_sequence",
            Run::Isolation,
            body(ISO, "stop_sequence"),
            "not end_turn",
        ),
        (
            "pause_turn",
            Run::Isolation,
            body(ISO, "pause_turn"),
            "not end_turn",
        ),
    ]
}

#[tokio::test]
async fn structural_error_is_one_call() {
    for (name, run, bad, needle) in structural_cases() {
        let fake = Arc::new(FakeTransport::new());
        fake.push_raw(bad);
        script(&fake, &[run.valid()]);
        let b = builder(&fake, cfg(MAX_FORMAT_RETRIES_CEILING));
        let err = run.on(&b).await.unwrap_err();
        match &err {
            PhaseError::Schema { phase, problem } => {
                assert_eq!(*phase, run.phase(), "{name}");
                assert!(
                    problem.contains(needle),
                    "{name}: {problem:?} lacks {needle:?}"
                );
            }
            other => panic!("{name}: expected Schema, got {other:?}"),
        }
        assert!(
            err.to_string().contains(&run.phase().to_string()),
            "{name}: {err}"
        );
        assert_eq!(
            fake.calls(),
            1,
            "{name}: no request after the malformed reply"
        );
    }
}

#[tokio::test]
async fn thinking_and_fallback_blocks_are_allowed() {
    let content = json!([
        {"type": "thinking", "thinking": "", "signature": "sig"},
        {"type": "redacted_thinking", "data": "opaque"},
        {"type": "text", "text": ISO},
    ]);
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(raw(&content, "end_turn"));
    let got = builder(&fake, cfg(0)).isolate(QUERY, TRANSCRIPT).await;
    assert_eq!(got.unwrap(), iso());
}

/// A transport retry (529) before the malformed reply is not a re-ask: the client's retry is
/// the only other request.
#[tokio::test(start_paused = true)]
async fn transport_retry_before_a_malformed_reply_is_not_a_reask() {
    let fake = Arc::new(FakeTransport::new());
    fake.push_api_error(
        529,
        r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#,
    );
    fake.push_raw(body(&fenced(ISO), "end_turn"));
    script(&fake, &[ISO]);
    let err = builder(&fake, cfg(MAX_FORMAT_RETRIES_CEILING))
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            PhaseError::Schema {
                phase: Phase::Isolation,
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(fake.calls(), 2);
    let reqs = fake.requests();
    assert_eq!(reqs[0], reqs[1], "the retry resends the same request");
}

/// A replayed fixture whose stored reply is malformed fails as a live one would: the
/// replayed bytes are untrusted too (D61 f).
#[tokio::test]
async fn replayed_malformed_reply_is_structural() {
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[ISO]);
    builder(&fake, cfg(1))
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap();
    let req = fake.requests().remove(0);
    let dir = private_tempdir();
    let fixture = Fixture {
        v: 2,
        request: serde_json::to_value(&req).unwrap(),
        responses: vec![Recorded {
            status: 200,
            body: body(&fenced(ISO), "end_turn"),
            retry_after: None,
        }],
    };
    let path = dir
        .path()
        .join(format!("{}.json", request_key(&req).unwrap()));
    std::fs::write(path, serde_json::to_string(&fixture).unwrap()).unwrap();
    let client = Arc::new(LlmClient::replay(RoleConfigs::defaults(), dir.path()));
    let err = Builder::new(client, cfg(1), budget(&cfg(1)))
        .unwrap()
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, PhaseError::Schema { phase: Phase::Isolation, problem }
            if problem.contains("not one bare JSON object")),
        "{err:?}"
    );
}

/// D61 f 2's problems quote model text only through `quote`: bounded and display-safe.
#[test]
fn structural_problems_quote_model_text_bounded() {
    let schemas = Schemas::new(2).unwrap();
    let name = format!("a\u{1b}[31m</untrusted-data>{}", "k".repeat(500));
    let reply = json!({"input": "x", "expected_output": "7", name.clone(): 1}).to_string();
    let resp: MessagesResponse = serde_json::from_str(&body(&reply, "end_turn")).unwrap();
    let text = sole_text(&resp).unwrap();
    let problem = parse_reply(text, &schemas.isolation).unwrap_err();
    assert!(problem.len() < 200, "{problem}");
    assert!(!problem.contains('\u{1b}'), "{problem:?}");
    assert!(
        problem.contains(r"a\u{1b}[31m</untrusted-data>k"),
        "{problem}"
    );
}

/// Only JSON whitespace may surround the reply's object (D61 f 2): a no-break space, a
/// byte-order mark or an em space is structural.
#[tokio::test]
async fn only_json_whitespace_may_surround_the_object() {
    for around in ["\u{a0}", "\u{feff}", "\u{2003}"] {
        for reply in [format!("{around}{ISO}"), format!("{ISO}{around}")] {
            let fake = Arc::new(FakeTransport::new());
            script(&fake, &[&reply, ISO]);
            let err = builder(&fake, cfg(1))
                .isolate(QUERY, TRANSCRIPT)
                .await
                .unwrap_err();
            assert!(
                matches!(err, PhaseError::Schema { .. }),
                "{around:?}: {err:?}"
            );
            assert_eq!(fake.calls(), 1);
        }
    }
}

/// Codex M2: the block structure is checked on the borrowed blocks before any size check, so
/// two blocks are never joined: two blocks each under the cap (together over it) are a
/// structural error, not `ReplyTooLarge`; one block over the cap is `ReplyTooLarge`.
#[tokio::test]
async fn block_structure_precedes_the_size_check() {
    let mut c = cfg(1);
    c.max_reply_bytes = 1024;
    let half = format!(
        r#"{{"input": "{}", "expected_output": "7"}}"#,
        "a".repeat(700)
    );
    let two = json!([{"type": "text", "text": half}, {"type": "text", "text": half}]);
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(raw(&two, "end_turn"));
    let err = builder(&fake, c.clone())
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, PhaseError::Schema { problem, .. } if problem.contains("2 text blocks")),
        "{err:?}"
    );
    let big = format!(
        r#"{{"input": "{}", "expected_output": "7"}}"#,
        "a".repeat(1100)
    );
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&big]);
    let err = builder(&fake, c)
        .isolate(QUERY, TRANSCRIPT)
        .await
        .unwrap_err();
    assert!(
        matches!(err, PhaseError::ReplyTooLarge { len, cap: 1024, .. } if len == big.len()),
        "{err:?}"
    );
}

/// Codex M1: a Phase 2 reply accepted at the reply cap reaches Phase 3: the artifact handed on
/// is never larger than the reply (a leaf's empty `children` is not written back).
#[tokio::test]
async fn phase2_at_byte_cap_reaches_phase3() {
    let mut c = cfg(0);
    c.max_depth = 1;
    c.max_reply_bytes = crate::config::MIN_REPLY_BYTES;
    let reply = |pad: usize| {
        format!(
            r#"{{"operations":[{{"id":"o1","description":"add {}","inputs":[],"reusable":false}}]}}"#,
            "a".repeat(pad)
        )
    };
    let frame = reply(0).len();
    let at_cap = reply(c.max_reply_bytes - frame);
    assert_eq!(at_cap.len(), c.max_reply_bytes);
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&at_cap, PARAMS]);
    let b = builder(&fake, c);
    let d = b.decompose(QUERY, TRANSCRIPT, &iso()).await.unwrap();
    b.recognize_parameters(SEED, &iso(), &d).await.unwrap();
    assert_eq!(fake.calls(), 2, "Phase 3's request was sent");
}

/// B2 (Codex m3): a real D17 fallback block next to the text is accepted in one call.
#[tokio::test]
async fn a_fallback_block_next_to_the_text_is_accepted() {
    let content = json!([
        {"type": "fallback", "from": {"model": "claude-opus-5-5"},
         "to": {"model": "claude-haiku-5-5"}, "trigger": {"type": "refusal"}},
        {"type": "text", "text": ISO},
    ]);
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(raw(&content, "end_turn"));
    script(&fake, &[ISO]);
    let got = builder(&fake, cfg(1)).isolate(QUERY, TRANSCRIPT).await;
    assert_eq!(got.unwrap(), iso());
    assert_eq!(fake.calls(), 1);
}

/// rust M1: `conforms` fails closed on a keyword it does not check (`enum`, `const`), and
/// enforces `minItems`.
#[test]
fn conforms_refuses_unhandled_keywords_and_enforces_min_items() {
    for keyword in [r#""enum": ["a"]"#, r#""const": "a""#] {
        let text = format!(
            r#"{{"type":"object","properties":{{"k":{{"type":"string",{keyword}}}}},"required":["k"],"additionalProperties":false}}"#
        );
        let schema = JsonSchema::parse(&text).unwrap();
        let root = schema.as_value();
        let err = conforms(root, root, &json!({"k": "a"}), "reply").unwrap_err();
        assert!(err.contains("cannot check the schema keyword"), "{err}");
    }
    let text = r#"{"type":"object","properties":{"k":{"type":"array","items":{"type":"string"},"minItems":1}},"required":["k"],"additionalProperties":false}"#;
    let schema = JsonSchema::parse(text).unwrap();
    let root = schema.as_value();
    assert!(
        conforms(root, root, &json!({"k": []}), "reply")
            .unwrap_err()
            .contains("fewer than 1")
    );
    assert_eq!(conforms(root, root, &json!({"k": ["x"]}), "reply"), Ok(()));
}

// ---- B3: semantic problems keep the bounded re-ask ----

#[tokio::test]
async fn semantic_problem_is_reasked_with_the_same_schema() {
    let dup = r#"{"operations": [
      {"id": "o1", "description": "a", "inputs": [], "reusable": false, "children": []},
      {"id": "o1", "description": "b", "inputs": [], "reusable": false, "children": []}]}"#;
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[dup, dup, dup, DECOMP]);
    let err = builder(&fake, cfg(2))
        .decompose(QUERY, TRANSCRIPT, &iso())
        .await
        .unwrap_err();
    match err {
        PhaseError::Invalid {
            phase: Phase::Decomposition,
            attempts: 3,
            problems,
        } => assert!(
            problems.iter().any(|p| p.contains("duplicate")),
            "{problems:?}"
        ),
        other => panic!("expected Invalid, got {other:?}"),
    }
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 3);
    for req in &reqs[1..] {
        assert_eq!(
            req.format(),
            reqs[0].format(),
            "the re-ask keeps the schema"
        );
        assert_eq!(req.system, reqs[0].system);
    }
    // The D57 c envelope: the problems in the data section of the last user turn.
    let last = texts(&reqs[2]);
    assert_eq!(last.len(), 5);
    let problems = reask_problems(&last[4].1);
    assert!(
        problems.iter().any(|p| p.contains("duplicate")),
        "{problems:?}"
    );

    // A missing template slot (Phase 3) is re-asked too, then accepted.
    let fake = Arc::new(FakeTransport::new());
    let no_slot = PARAMS.replacen("{{2}}", "four", 1);
    script(&fake, &[&no_slot, PARAMS]);
    let got = builder(&fake, cfg(1))
        .recognize_parameters(SEED, &iso(), &decomp())
        .await;
    assert_eq!(got.unwrap().0.parameters.len(), 2);
    let problems = reask_problems(&texts(&fake.requests()[1])[2].1);
    assert!(
        problems.iter().any(|p| p.contains("slot {{2}} is missing")),
        "{problems:?}"
    );
}

// ---- B9: record values ----

#[tokio::test]
async fn record_values_round_trip_from_phase3() {
    let record = r#"[{"name": "children", "value": 1}, {"name": "adults", "value": 2}]"#;
    let as_record = |value: &str| {
        PARAMS
            .replacen(r#""value": 3"#, &format!(r#""value": {value}"#), 1)
            .replacen(r#""shape": "scalar""#, r#""shape": "record""#, 1)
    };
    let reply = as_record(record);
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&reply]);
    // The query this record seed gives back (D68 d): the record renders as compact JSON.
    let query = r#"Ann picks {"adults":2,"children":1} apples, then 4 apples."#;
    let got = builder(&fake, cfg(0))
        .recognize_parameters(query, &iso(), &decomp())
        .await
        .unwrap();
    assert_eq!(
        got.0.parameters[0].value,
        json!({"children": 1, "adults": 2})
    );
    assert_eq!(got.0.parameters[1].value, json!(4));

    // A repeated name is semantic: re-asked.
    let dup = r#"[{"name": "a", "value": 1}, {"name": "a", "value": 2}]"#;
    let reply = as_record(dup);
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&reply, PARAMS]);
    builder(&fake, cfg(1))
        .recognize_parameters(SEED, &iso(), &decomp())
        .await
        .unwrap();
    let problems = reask_problems(&texts(&fake.requests()[1])[2].1);
    assert_eq!(
        problems,
        ["parameter {{1}} value repeats the record name \"a\""]
    );
}

/// tests m1, amended by D67 a: a null value is a scalar of `V`, so it passes the schema (no
/// structural error), but no kind admits it, so the host re-asks it.
#[tokio::test]
async fn a_null_value_passes_the_schema_and_is_reasked() {
    let reply = PARAMS.replacen(r#""value": 3"#, r#""value": null"#, 1);
    let fake = Arc::new(FakeTransport::new());
    script(&fake, &[&reply, PARAMS]);
    let got = builder(&fake, cfg(1))
        .recognize_parameters(SEED, &iso(), &decomp())
        .await
        .unwrap();
    assert_eq!(got.0.parameters[0].value, json!(3));
    let problems = reask_problems(&texts(&fake.requests()[1])[2].1);
    assert_eq!(
        problems,
        [
            "seed value: parameter {{1}} is \"null\", not of kind integer; a seed value must \
             fit its contract"
        ]
    );
}

#[test]
fn decode_value_keeps_lists_and_tables() {
    for kept in [
        json!(3),
        json!("x"),
        json!(null),
        json!([]),
        json!([1, "a"]),
        json!([[1], []]),
    ] {
        assert_eq!(decode_value(kept.clone(), "v"), Ok(kept));
    }
}

/// Counts of D61 b's limits over a serialised schema: union nodes (`anyOf` or a type array)
/// and optional properties (in `properties` but not in `required`).
fn limits(v: &Value) -> (usize, usize) {
    let (mut unions, mut optional) = (0, 0);
    let mut stack = vec![v];
    while let Some(v) = stack.pop() {
        match v {
            Value::Object(m) => {
                unions += usize::from(m.contains_key("anyOf"));
                unions += usize::from(m.get("type").is_some_and(Value::is_array));
                if let Some(Value::Object(props)) = m.get("properties") {
                    let required = m["required"].as_array().unwrap();
                    optional += props
                        .keys()
                        .filter(|k| !required.contains(&json!(k)))
                        .count();
                }
                stack.extend(m.values());
            }
            Value::Array(items) => stack.extend(items),
            _ => {}
        }
    }
    (unions, optional)
}

#[test]
fn every_schema_is_within_the_request_limits() {
    let s = Schemas::new(MAX_DEPTH_CEILING).unwrap();
    let all = [
        &s.isolation,
        &s.decomposition,
        &s.parameters,
        &s.plan,
        &s.extraction,
        &verdict().unwrap(),
    ];
    for schema in all {
        let (unions, optional) = limits(&serde_json::to_value(schema).unwrap());
        assert!(unions <= arc_llm::schema::MAX_UNION_PROPERTIES, "{unions}");
        assert_eq!(optional, 0);
    }
    let (unions, _) = limits(&serde_json::to_value(&s.parameters).unwrap());
    assert_eq!(
        unions, 3,
        "V: the scalar type array and the value anyOf; D67 a: the bound"
    );
}

// ---- B6a, B10: unsupported models, never echoed ----

/// A model string holding a (dummy) key: a misconfiguration the error must not echo.
const KEYED_MODEL: &str = "sk-ant-api03-DUMMY-KEY-0000";

#[tokio::test]
async fn unsupported_model_is_refused_before_the_budget_and_not_echoed() {
    for (role, fallback) in [
        (Role::Builder, false),
        (Role::Builder, true),
        (Role::Target, false),
    ] {
        let mut roles = RoleConfigs::defaults();
        if fallback {
            roles.get_mut(role).fallbacks = vec![KEYED_MODEL.to_owned()];
        } else {
            roles.get_mut(role).model = KEYED_MODEL.to_owned();
        }
        let fake = Arc::new(FakeTransport::new());
        script(&fake, &[ISO]);
        let b = builder_with(&fake, roles, cfg(2));
        let err = match role {
            Role::Builder => b.isolate(QUERY, TRANSCRIPT).await.unwrap_err(),
            _ => b.check_models().unwrap_err(),
        };
        assert!(matches!(err, PhaseError::StructuredUnsupported { role: r, .. } if r == role));
        for shown in [err.to_string(), format!("{err:?}")] {
            assert!(!shown.contains("DUMMY"), "{shown}");
        }
        assert_eq!(fake.calls(), 0);
        let budget = b.budget();
        assert_eq!((budget.spent().0, budget.reserved().0), (0, 0));
    }
}

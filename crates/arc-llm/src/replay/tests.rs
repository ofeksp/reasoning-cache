use super::*;
use crate::fake::FakeTransport;
use crate::wire::{Message, SystemBlock};
use crate::{Role, RoleConfig};
use pollster::block_on;
use std::collections::BTreeSet;
use std::time::Duration;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/replay");

fn t_request(text: &str) -> MessagesRequest {
    RoleConfig::default_for(Role::Target)
        .request(vec![], vec![Message::user(text)])
        .unwrap()
}

fn ok_body(text: &str) -> String {
    format!(
        r#"{{"id":"msg_1","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{{"type":"text","text":"{text}"}}],"stop_reason":"end_turn","usage":{{"input_tokens":3,"output_tokens":2}}}}"#
    )
}

fn api_429() -> TransportError {
    TransportError::Api {
        status: 429,
        error_type: "rate_limit_error".into(),
        message: "slow down".into(),
        request_id: Some("req_1".into()),
        retry_after: Some(Duration::from_secs(7)),
    }
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    v.sort();
    v
}

/// Golden canonical form: if this changes, every recorded fixture's key changes.
const GOLDEN_JSON: &str = r#"{"max_tokens":2048,"messages":[{"content":[{"text":"hi","type":"text"}],"role":"user"}],"model":"claude-haiku-5-5","output_config":{"effort":"low"},"thinking":{"display":"omitted","type":"adaptive"}}"#;
/// `shasum -a 256` of `GOLDEN_JSON`, computed outside Rust.
const GOLDEN_KEY: &str = "411c3ee1854a3422b0d3411df7788bf0facb07562aefccc27b369a4119df7f0f";

#[test]
fn key_is_order_independent_and_change_sensitive() {
    // `preserve_order` must be off (D6): maps serialise sorted whatever the input order.
    let a: Value = serde_json::from_str(r#"{"b":1,"a":{"d":2,"c":3}}"#).unwrap();
    let b: Value = serde_json::from_str(r#"{"a":{"c":3,"d":2},"b":1}"#).unwrap();
    assert_eq!(a.to_string(), r#"{"a":{"c":3,"d":2},"b":1}"#);
    assert_eq!(key_of(&a), key_of(&b));

    // Golden key: struct field order and skipped `None` fields do not reach the key.
    let req = t_request("hi");
    assert_eq!(serde_json::to_value(&req).unwrap().to_string(), GOLDEN_JSON);
    let key = request_key(&req).unwrap();
    assert_eq!(key, GOLDEN_KEY);
    assert_eq!(key.len(), 64);
    assert!(
        key.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    let from_golden: Value = serde_json::from_str(GOLDEN_JSON).unwrap();
    assert_eq!(key_of(&from_golden), key);

    // Any field change → a different key.
    let mut changed = Vec::new();
    changed.push(t_request("hi!"));
    let mut r = req.clone();
    r.model = "claude-haiku-5".into();
    changed.push(r);
    let mut cfg = RoleConfig::default_for(Role::Target);
    cfg.max_tokens = std::num::NonZeroU32::new(2049).unwrap();
    changed.push(cfg.request(vec![], vec![Message::user("hi")]).unwrap());
    let cfg = RoleConfig::default_for(Role::Target);
    changed.push(
        cfg.request(vec![SystemBlock::text("")], vec![Message::user("hi")])
            .unwrap(),
    );
    let mut keys: BTreeSet<_> = changed.iter().map(|r| request_key(r).unwrap()).collect();
    assert_eq!(keys.len(), changed.len());
    assert!(keys.insert(key), "every change must alter the key");
}

#[test]
fn replays_success_and_error() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("hello")).push_error(api_429());
    let rec = RecordingTransport::new(fake, dir.path(), vec![]);
    let (ok_req, err_req) = (t_request("ok"), t_request("limited"));
    let recorded_ok = block_on(rec.send(&ok_req)).unwrap();
    assert_eq!(block_on(rec.send(&err_req)), Err(api_429()));
    assert_eq!(files_in(dir.path()).len(), 2);

    let replay = ReplayTransport::new(dir.path());
    assert!(!replay.is_paid());
    // The raw body comes back byte for byte.
    assert_eq!(block_on(replay.send(&ok_req)).unwrap(), recorded_ok);
    assert_eq!(recorded_ok.body, ok_body("hello"));
    // A recorded 429 is an API error again; headers (retry-after) are never stored.
    let Err(TransportError::Api {
        status,
        error_type,
        message,
        request_id,
        retry_after,
    }) = block_on(replay.send(&err_req))
    else {
        panic!("expected an API error");
    };
    assert_eq!(status, 429);
    assert_eq!(error_type, "rate_limit_error");
    assert_eq!(message, "slow down");
    assert_eq!(request_id.as_deref(), Some("req_1"));
    assert_eq!(retry_after, None);
}

#[test]
fn replay_rejects_a_fixture_whose_request_differs() {
    let dir = tempfile::tempdir().unwrap();
    let req = t_request("x");
    let key = request_key(&req).unwrap();
    let other = serde_json::to_value(t_request("y")).unwrap();
    let fx = Fixture {
        v: FIXTURE_VERSION,
        request: other,
        status: 200,
        body: ok_body("x"),
    };
    fs::write(
        dir.path().join(format!("{key}.json")),
        serde_json::to_string(&fx).unwrap(),
    )
    .unwrap();
    let err = block_on(ReplayTransport::new(dir.path()).send(&req)).unwrap_err();
    assert!(
        matches!(&err, TransportError::Io(m) if m.contains("does not match")),
        "{err:?}"
    );
}

#[test]
fn miss_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let replay = ReplayTransport::new(dir.path());
    assert!(!replay.is_paid());
    let req = t_request("never recorded");
    let err = block_on(replay.send(&req)).unwrap_err();
    let key = request_key(&req).unwrap();
    assert_eq!(err, TransportError::ReplayMiss { key: key.clone() });
    let msg = err.to_string();
    assert!(msg.contains(&key) && msg.contains("ARC_RECORD=1"), "{msg}");
    assert_eq!(files_in(dir.path()), Vec::<PathBuf>::new());
}

#[test]
fn recording_refuses_secrets() {
    let secret = "s3cr3t-value-42";
    let cases: [(&str, String); 4] = [
        ("prefix in body", ok_body("key sk-ant-api03-abc")),
        ("header name in body", ok_body("X-Api-Key: abc")),
        ("given secret in body", ok_body(secret)),
        ("given secret in request", ok_body("fine")),
    ];
    for (name, body) in cases {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeTransport::new();
        fake.push_raw(body);
        let rec = RecordingTransport::new(fake, dir.path(), vec![SecretString::from(secret)]);
        let text = if name.ends_with("request") {
            format!("my key is {secret}")
        } else {
            "q".to_owned()
        };
        let err = block_on(rec.send(&t_request(&text))).unwrap_err();
        assert_eq!(
            err,
            TransportError::Io("refusing to write fixture: secret detected".into()),
            "{name}"
        );
        assert!(files_in(dir.path()).is_empty(), "{name}: wrote a file");
        // The fake's Debug lists the requests it saw, so check only when none held the secret.
        if !name.ends_with("request") {
            assert!(!format!("{rec:?}").contains(secret), "{name}: Debug leaks");
        }
    }
}

#[test]
fn recording_passes_through_unrecordable_errors_and_is_paid_like_inner() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeTransport::new();
    let net = TransportError::Network {
        message: "dns".into(),
        sent: false,
    };
    fake.push_error(net.clone());
    let rec = RecordingTransport::new(fake, dir.path(), vec![]);
    assert!(!rec.is_paid());
    assert_eq!(block_on(rec.send(&t_request("n"))), Err(net));
    assert_eq!(files_in(dir.path()), Vec::<PathBuf>::new());
    assert!(RecordingTransport::new(FakeTransport::paid_for_test(), dir.path(), vec![]).is_paid());
}

#[test]
fn recording_overwrites_atomically_and_leaves_no_temp_files() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("one")).push_raw(ok_body("two"));
    let rec = RecordingTransport::new(fake, dir.path().join("nested"), vec![]);
    let req = t_request("same");
    block_on(rec.send(&req)).unwrap();
    block_on(rec.send(&req)).unwrap();
    let files = files_in(&dir.path().join("nested"));
    let key = request_key(&req).unwrap();
    assert_eq!(
        files,
        [dir.path().join("nested").join(format!("{key}.json"))]
    );
    let replayed = block_on(ReplayTransport::new(dir.path().join("nested")).send(&req));
    assert_eq!(replayed.unwrap().body, ok_body("two"));
}

/// Every key anywhere in `v` (lower-cased), recursing into a JSON-string `body` too.
fn all_keys(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                out.insert(k.to_ascii_lowercase());
                all_keys(v, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|v| all_keys(v, out)),
        _ => {}
    }
}

fn assert_no_headers(text: &str, what: &str) {
    let v: Value = serde_json::from_str(text).unwrap();
    let top: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(top, ["body", "request", "status", "v"], "{what}");
    let mut keys = BTreeSet::new();
    all_keys(&v, &mut keys);
    if let Ok(body) = serde_json::from_str::<Value>(v["body"].as_str().unwrap()) {
        all_keys(&body, &mut keys);
    }
    for k in &keys {
        assert!(
            !(k.contains("header")
                || k.contains("api-key")
                || k.contains("authorization")
                || k.starts_with("anthropic-")
                || k == "retry-after"),
            "{what}: header-like key {k:?}"
        );
    }
}

#[test]
fn fixtures_have_no_headers() {
    let mut n = 0;
    for path in files_in(Path::new(FIXTURES)) {
        assert_no_headers(
            &fs::read_to_string(&path).unwrap(),
            &path.display().to_string(),
        );
        n += 1;
    }
    assert!(n >= 5, "expected the hand-written fixtures");

    // A freshly recorded fixture (success and error) has the same four keys only.
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("a")).push_error(api_429());
    let rec = RecordingTransport::new(fake, dir.path(), vec![]);
    block_on(rec.send(&t_request("a"))).unwrap();
    block_on(rec.send(&t_request("b"))).unwrap_err();
    for path in files_in(dir.path()) {
        assert_no_headers(&fs::read_to_string(&path).unwrap(), "recorded");
    }

    // A fixture that smuggles headers in does not load.
    let bad = r#"{"v":1,"request":{},"status":200,"body":"{}","headers":{"x":"y"}}"#;
    assert!(serde_json::from_str::<Fixture>(bad).is_err());
}

#[test]
fn fixture_keys_match_filenames() {
    let paths = files_in(Path::new(FIXTURES));
    assert!(paths.len() >= 5);
    for path in paths {
        let fx: Fixture = serde_json::from_str(&fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(fx.v, FIXTURE_VERSION);
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            format!("{}.json", fx.key()),
            "fixture {} was edited without renaming",
            path.display()
        );
    }
}

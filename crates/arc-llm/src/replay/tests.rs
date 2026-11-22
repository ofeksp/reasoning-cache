use super::*;
use crate::fake::FakeTransport;
use crate::wire::{CacheTtl, Effort, Message, SystemBlock, ThinkingDisplay};
use crate::{Role, RoleConfig};
use pollster::block_on;
use std::collections::BTreeSet;
use std::time::Duration;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/replay");
const SECRET: &str = "test-secret-value-42";

fn t_request(text: &str) -> MessagesRequest {
    RoleConfig::default_for(Role::Target)
        .request(vec![], vec![Message::user(text)])
        .unwrap()
}

/// A 2xx body whose text block is `text`, JSON-escaped as the API would send it.
fn ok_body(text: &str) -> String {
    json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn", "usage": {"input_tokens": 3, "output_tokens": 2},
    })
    .to_string()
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

fn recorder(fake: FakeTransport, dir: &Path) -> RecordingTransport<FakeTransport> {
    recorder_with(fake, dir, SECRET)
}

fn recorder_with(
    fake: FakeTransport,
    dir: &Path,
    secret: &str,
) -> RecordingTransport<FakeTransport> {
    RecordingTransport::new(fake, dir, vec![SecretString::from(secret)]).unwrap()
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    v.sort();
    v
}

fn write_fixture(dir: &Path, key: &str, fx: &Fixture) {
    fs::write(fixture_path(dir, key), serde_json::to_string(fx).unwrap()).unwrap();
}

/// Golden canonical form: if this changes, every recorded fixture's key changes.
const GOLDEN_JSON: &str = r#"{"max_tokens":2048,"messages":[{"content":[{"text":"hi","type":"text"}],"role":"user"}],"model":"claude-haiku-5-5","output_config":{"effort":"low"},"thinking":{"display":"omitted","type":"adaptive"}}"#;
/// `shasum -a 256` of `GOLDEN_JSON`, computed outside Rust.
const GOLDEN_KEY: &str = "411c3ee1854a3422b0d3411df7788bf0facb07562aefccc27b369a4119df7f0f";

#[test]
fn serde_json_sorts_maps() {
    // D6 guard: `preserve_order` must stay off workspace-wide, or every key changes.
    assert_eq!(
        serde_json::to_string(&json!({"b": 1, "a": 2})).unwrap(),
        r#"{"a":2,"b":1}"#
    );
}

#[test]
fn key_is_order_independent_and_change_sensitive() {
    let a: Value = serde_json::from_str(r#"{"b":1,"a":{"d":2,"c":3}}"#).unwrap();
    let b: Value = serde_json::from_str(r#"{"a":{"c":3,"d":2},"b":1}"#).unwrap();
    assert_eq!(a.to_string(), r#"{"a":{"c":3,"d":2},"b":1}"#);
    assert_eq!(key_of(&a), key_of(&b));

    // Golden key: struct field order and skipped `None` fields do not reach the key.
    let req = t_request("hi");
    assert_eq!(serde_json::to_value(&req).unwrap().to_string(), GOLDEN_JSON);
    let key = request_key(&req).unwrap();
    assert_eq!(key, GOLDEN_KEY);
    let from_golden: Value = serde_json::from_str(GOLDEN_JSON).unwrap();
    assert_eq!(key_of(&from_golden), key);

    // Any field change → a different key.
    let hi = || vec![Message::user("hi")];
    let base = || RoleConfig::default_for(Role::Target);
    let mut changed = vec![t_request("hi!")];
    let mut r = req.clone();
    r.model = "claude-haiku-5".into();
    changed.push(r);
    let mut cfg = base();
    cfg.max_tokens = std::num::NonZeroU32::new(2049).unwrap();
    changed.push(cfg.request(vec![], hi()).unwrap());
    changed.push(base().request(vec![SystemBlock::text("")], hi()).unwrap());
    for ttl in [CacheTtl::FiveMinutes, CacheTtl::OneHour] {
        let mut cfg = base();
        cfg.cache_ttl = Some(ttl);
        changed.push(cfg.request(vec![], hi()).unwrap());
    }
    let mut cfg = base();
    cfg.thinking_display = ThinkingDisplay::Summarized;
    changed.push(cfg.request(vec![], hi()).unwrap());
    let mut cfg = base();
    cfg.effort = Effort::Medium;
    changed.push(cfg.request(vec![], hi()).unwrap());
    let mut keys: BTreeSet<_> = changed.iter().map(|r| request_key(r).unwrap()).collect();
    assert_eq!(keys.len(), changed.len());
    assert!(keys.insert(key), "every change must alter the key");
}

#[test]
fn replays_success_and_error() {
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("hello")).push_error(api_429());
    let rec = recorder(fake, dir.path());
    let (ok_req, err_req) = (t_request("ok"), t_request("limited"));
    let recorded_ok = block_on(rec.send(&ok_req)).unwrap();
    assert_eq!(block_on(rec.send(&err_req)), Err(api_429()));
    assert_eq!(rec.take_record_errors(), []);
    assert_eq!(files_in(dir.path()).len(), 2);

    // The stored error body has exactly the documented keys; nothing about retry.
    let text = fs::read_to_string(fixture_path(dir.path(), &request_key(&err_req).unwrap()));
    let fx: Fixture = serde_json::from_str(&text.unwrap()).unwrap();
    assert_eq!(fx.status, 429);
    let body: Value = serde_json::from_str(&fx.body).unwrap();
    let keys: Vec<_> = body.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["error", "request_id", "type"]);
    assert!(!fx.body.to_ascii_lowercase().contains("retry"));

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
fn replay_looks_up_when_polled() {
    let dir = crate::test_util::private_tempdir();
    let replay = ReplayTransport::new(dir.path());
    let req = t_request("late");
    let fut = replay.send(&req);
    let key = request_key(&req).unwrap();
    let fx = Fixture {
        v: FIXTURE_VERSION,
        request: serde_json::to_value(&req).unwrap(),
        status: 200,
        body: ok_body("late"),
    };
    write_fixture(dir.path(), &key, &fx);
    assert_eq!(block_on(fut).unwrap().body, ok_body("late"));
}

#[test]
fn replay_rejects_bad_fixtures() {
    let dir = crate::test_util::private_tempdir();
    let replay = ReplayTransport::new(dir.path());
    let io_containing = |req: &MessagesRequest, needle: &str| {
        let err = block_on(replay.send(req)).unwrap_err();
        assert!(
            matches!(&err, TransportError::Io(m) if m.contains(needle)),
            "{needle}: {err:?}"
        );
    };
    let good = |req: &MessagesRequest, status: u16| Fixture {
        v: FIXTURE_VERSION,
        request: serde_json::to_value(req).unwrap(),
        status,
        body: ok_body("x"),
    };

    // Stored request differs from the incoming one.
    let req = t_request("mismatch");
    let mut fx = good(&req, 200);
    fx.request = serde_json::to_value(t_request("other")).unwrap();
    write_fixture(dir.path(), &request_key(&req).unwrap(), &fx);
    io_containing(&req, "does not match");

    // Unknown version.
    let req = t_request("v2");
    let mut fx = good(&req, 200);
    fx.v = 2;
    write_fixture(dir.path(), &request_key(&req).unwrap(), &fx);
    io_containing(&req, "version 2");

    // Corrupt JSON is Io, not a miss.
    let req = t_request("corrupt");
    fs::write(fixture_path(dir.path(), &request_key(&req).unwrap()), "{").unwrap();
    io_containing(&req, "EOF");

    // A directory where the file should be is Io, not a miss.
    let req = t_request("dir");
    fs::create_dir(fixture_path(dir.path(), &request_key(&req).unwrap())).unwrap();
    io_containing(&req, &request_key(&req).unwrap());

    // A status outside 200..=299 never replays as success.
    for status in [199, 300] {
        let req = t_request(&format!("status {status}"));
        write_fixture(dir.path(), &request_key(&req).unwrap(), &good(&req, status));
        let got = block_on(replay.send(&req));
        assert!(got.is_err(), "status {status} replayed as {got:?}");
    }
}

#[test]
fn miss_is_an_error() {
    let dir = crate::test_util::private_tempdir();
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
fn recording_requires_a_secret() {
    let dir = crate::test_util::private_tempdir();
    for secrets in [vec![], vec![SecretString::from("")]] {
        let got = RecordingTransport::new(FakeTransport::new(), dir.path(), secrets);
        assert_eq!(got.err(), Some(RecordError::NoSecrets));
    }
    let got = RecordingTransport::new(
        FakeTransport::new(),
        dir.path(),
        vec![SecretString::from("k"), SecretString::from("")],
    );
    assert_eq!(got.err(), Some(RecordError::NoSecrets));
}

#[test]
fn recording_refuses_secrets() {
    let quote = "has\"quote-secret";
    let newline = "line1\nline2-secret";
    // (case, configured secret, request text, 2xx body)
    let cases = [
        (
            "prefix in body",
            SECRET,
            "q",
            ok_body("key sk-ant-api03-abc"),
        ),
        (
            "escaped prefix in body",
            SECRET,
            "q",
            ok_body("key sk-ant-api03-abc").replace("sk-ant-", "sk\\u002dant-"),
        ),
        (
            "header name in body",
            SECRET,
            "q",
            ok_body("X-Api-Key: abc"),
        ),
        ("secret in body", SECRET, "q", ok_body(SECRET)),
        (
            "secret in raw non-JSON body",
            SECRET,
            "q",
            format!("oops {SECRET}"),
        ),
        (
            "secret in request",
            SECRET,
            &format!("my key is {SECRET}"),
            ok_body("fine"),
        ),
        (
            "secret with a quote",
            quote,
            "q",
            ok_body(&format!("k={quote}")),
        ),
        (
            "secret with a newline",
            newline,
            "q",
            ok_body(&format!("k={newline}")),
        ),
    ];
    for (name, secret, text, body) in cases {
        let dir = crate::test_util::private_tempdir();
        let fake = FakeTransport::new();
        fake.push_raw(body.clone());
        let rec = recorder_with(fake, dir.path(), secret);
        let req = t_request(text);
        // The paid reply is returned unchanged; only the write is refused.
        assert_eq!(block_on(rec.send(&req)).unwrap().body, body, "{name}");
        assert_eq!(
            files_in(dir.path()),
            Vec::<PathBuf>::new(),
            "{name}: wrote a file"
        );
        let key = request_key(&req).unwrap();
        assert_eq!(
            rec.take_record_errors(),
            [RecordError::SecretDetected { key }],
            "{name}"
        );
        assert_eq!(rec.take_record_errors(), [], "{name}: take drains");
        // The fake's Debug lists the requests it saw, so check only when none held the secret.
        if name != "secret in request" {
            assert!(!format!("{rec:?}").contains(secret), "{name}: Debug leaks");
        }
    }
}

#[test]
fn recording_returns_a_401_unchanged() {
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_api_error(
        401,
        r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"},"request_id":"req_2"}"#,
    );
    let rec = recorder(fake, dir.path());
    let err = block_on(rec.send(&t_request("auth"))).unwrap_err();
    assert!(
        matches!(&err, TransportError::Api { status: 401, error_type, .. } if error_type == "authentication_error"),
        "{err:?}"
    );
    // Its body names the header, so it is not written.
    assert_eq!(files_in(dir.path()), Vec::<PathBuf>::new());
    assert_eq!(rec.take_record_errors().len(), 1);
}

#[test]
fn recording_passes_through_unrecordable_errors_and_is_paid_like_inner() {
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    let net = TransportError::Network {
        message: "dns".into(),
        sent: false,
    };
    fake.push_error(net.clone());
    let rec = recorder(fake, dir.path());
    assert!(!rec.is_paid());
    assert_eq!(block_on(rec.send(&t_request("n"))), Err(net));
    assert_eq!(files_in(dir.path()), Vec::<PathBuf>::new());
    assert_eq!(rec.take_record_errors(), []);
    assert!(recorder(FakeTransport::paid_for_test(), dir.path()).is_paid());
}

#[test]
fn recording_overwrites_atomically_and_leaves_no_temp_files() {
    let dir = crate::test_util::private_tempdir();
    let nested = dir.path().join("nested");
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("one")).push_raw(ok_body("two"));
    let rec = recorder(fake, &nested);
    let req = t_request("same");
    block_on(rec.send(&req)).unwrap();
    block_on(rec.send(&req)).unwrap();
    let key = request_key(&req).unwrap();
    assert_eq!(files_in(&nested), [fixture_path(&nested, &key)]);
    let replayed = block_on(ReplayTransport::new(&nested).send(&req));
    assert_eq!(replayed.unwrap().body, ok_body("two"));
}

#[test]
fn failed_persist_is_a_record_error_and_cleans_up() {
    let dir = crate::test_util::private_tempdir();
    let req = t_request("blocked");
    let key = request_key(&req).unwrap();
    // A directory at the target path makes the rename fail.
    let target = fixture_path(dir.path(), &key);
    fs::create_dir(&target).unwrap();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("paid for"));
    let rec = recorder(fake, dir.path());
    assert_eq!(block_on(rec.send(&req)).unwrap().body, ok_body("paid for"));
    let errors = rec.take_record_errors();
    assert!(
        matches!(errors.as_slice(), [RecordError::Io { key: k, .. }] if *k == key),
        "{errors:?}"
    );
    assert_eq!(files_in(dir.path()), [target], "temp file left behind");
}

/// Every key anywhere in `v` (lower-cased).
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
                || k.contains("retry")
                || k.starts_with("anthropic-")),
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
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("a")).push_error(api_429());
    let rec = recorder(fake, dir.path());
    block_on(rec.send(&t_request("a"))).unwrap();
    block_on(rec.send(&t_request("b"))).unwrap_err();
    assert_eq!(files_in(dir.path()).len(), 2);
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

/// Round-2 security cases: escaped or split text the plain scan cannot see.
#[test]
fn recording_refuses_hidden_secrets() {
    const KEY: &str = "sk-ant-api03-SECRETVALUE";
    // A backslash, built at runtime so no tooling unescapes the JSON escapes below.
    let bs = char::from(0x5c_u8);
    // `KEY` with every `-` written as a JSON `u002d` escape.
    let enc = KEY.replace('-', &format!("{bs}u002d"));
    assert!(!enc.contains('-'));
    let two_blocks = |a: &str, b: &str| {
        json!({"id": "m", "type": "message", "role": "assistant", "model": "x",
            "content": [{"type": "text", "text": a}, {"type": "text", "text": b}],
            "stop_reason": "end_turn", "usage": {"input_tokens": 1, "output_tokens": 1}})
        .to_string()
    };
    let doubly = json!({ "k": format!(r#"{{"k":"{enc}"}}"#) }).to_string();
    // (case, body, refused as unscannable rather than as a detected secret)
    let cases = [
        (
            "nested JSON text block",
            ok_body(&format!(r#"{{"k":"{KEY}"}}"#)),
            false,
        ),
        (
            "nested JSON, escaped",
            ok_body(&format!(r#"{{"k":"{enc}"}}"#)),
            false,
        ),
        ("doubly nested JSON, escaped", ok_body(&doubly), false),
        (
            "lone surrogate",
            format!(r#"{{"a":"{bs}ud800","k":"{enc}"}}"#),
            true,
        ),
        ("trailing junk", format!(r#"{{"k":"{enc}"}} x"#), true),
        (
            "split across blocks",
            two_blocks("sk-a", "nt-api03-SECRETVALUE"),
            false,
        ),
    ];
    for (name, body, unscannable) in cases {
        let dir = crate::test_util::private_tempdir();
        let fake = FakeTransport::new();
        fake.push_raw(body.clone());
        let rec = recorder_with(fake, dir.path(), KEY);
        let req = t_request("q");
        assert_eq!(block_on(rec.send(&req)).unwrap().body, body, "{name}");
        assert_eq!(
            files_in(dir.path()),
            Vec::<PathBuf>::new(),
            "{name}: wrote a file"
        );
        let key = request_key(&req).unwrap();
        let expected = if unscannable {
            RecordError::Unscannable { key }
        } else {
            RecordError::SecretDetected { key }
        };
        assert_eq!(rec.take_record_errors(), [expected], "{name}");
    }

    // An unparseable body without a backslash is still recorded verbatim.
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_raw("upstream said: not json");
    let rec = recorder(fake, dir.path());
    block_on(rec.send(&t_request("plain"))).unwrap();
    assert_eq!(rec.take_record_errors(), []);
    assert_eq!(files_in(dir.path()).len(), 1);
}

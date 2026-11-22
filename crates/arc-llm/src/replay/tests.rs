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

/// A version-2 fixture for `req` with one response.
fn fixture(req: &MessagesRequest, status: u16, body: String) -> Fixture {
    Fixture {
        v: FIXTURE_VERSION,
        request: serde_json::to_value(req).unwrap(),
        responses: vec![Recorded { status, body }],
    }
}

/// The fixture recorded for `req` in `dir`.
fn read_fixture(dir: &Path, req: &MessagesRequest) -> Fixture {
    let text = fs::read_to_string(fixture_path(dir, &request_key(req).unwrap())).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// The bodies of `fx`'s responses.
fn bodies(fx: &Fixture) -> Vec<String> {
    fx.responses.iter().map(|r| r.body.clone()).collect()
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
    let fx = read_fixture(dir.path(), &err_req);
    assert_eq!(fx.v, 2);
    let [Recorded { status, body: text }] = fx.responses.as_slice() else {
        panic!("{fx:?}");
    };
    assert_eq!(*status, 429);
    let body: Value = serde_json::from_str(text).unwrap();
    let keys: Vec<_> = body.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["error", "request_id", "type"]);
    assert!(!text.to_ascii_lowercase().contains("retry"));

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
    write_fixture(dir.path(), &key, &fixture(&req, 200, ok_body("late")));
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
    let good = |req: &MessagesRequest, status: u16| fixture(req, status, ok_body("x"));

    // Stored request differs from the incoming one.
    let req = t_request("mismatch");
    let mut fx = good(&req, 200);
    fx.request = serde_json::to_value(t_request("other")).unwrap();
    write_fixture(dir.path(), &request_key(&req).unwrap(), &fx);
    io_containing(&req, "does not match");

    // Unknown version.
    let req = t_request("v3");
    let mut fx = good(&req, 200);
    fx.v = 3;
    write_fixture(dir.path(), &request_key(&req).unwrap(), &fx);
    io_containing(&req, "version 3");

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

/// M2-triage M8: the n-th exchange of a key is its n-th response, on record and on replay.
#[test]
fn repeated_request_records_and_replays_in_order() {
    let dir = crate::test_util::private_tempdir();
    let nested = dir.path().join("nested");
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("one"))
        .push_raw(ok_body("other"))
        .push_raw(ok_body("two"));
    let rec = recorder(fake, &nested);
    let (req, other) = (t_request("same"), t_request("other"));
    block_on(rec.send(&req)).unwrap();
    block_on(rec.send(&other)).unwrap();
    block_on(rec.send(&req)).unwrap();
    assert_eq!(rec.take_record_errors(), []);
    // Atomic writes: one file per key, no temp files left.
    let key = request_key(&req).unwrap();
    let mut expected = vec![
        fixture_path(&nested, &key),
        fixture_path(&nested, &request_key(&other).unwrap()),
    ];
    expected.sort();
    assert_eq!(files_in(&nested), expected);
    let fx = read_fixture(&nested, &req);
    assert_eq!(bodies(&fx), [ok_body("one"), ok_body("two")]);

    let replay = ReplayTransport::new(&nested);
    assert_eq!(block_on(replay.send(&req)).unwrap().body, ok_body("one"));
    // Clones share the order; other keys keep their own.
    let clone = replay.clone();
    assert_eq!(block_on(clone.send(&other)).unwrap().body, ok_body("other"));
    assert_eq!(block_on(clone.send(&req)).unwrap().body, ok_body("two"));
    // Past the last response: an error naming the key and the count, never a repeat.
    let err = block_on(replay.send(&req)).unwrap_err();
    assert!(
        matches!(&err, TransportError::Io(m) if m.contains(&key) && m.contains("2 recorded")),
        "{err:?}"
    );
    // A fresh transport starts from the first response again.
    let again = block_on(ReplayTransport::new(&nested).send(&req));
    assert_eq!(again.unwrap().body, ok_body("one"));
}

#[test]
fn new_session_replaces_old_responses() {
    let dir = crate::test_util::private_tempdir();
    let req = t_request("sessions");
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("one")).push_raw(ok_body("two"));
    let first = recorder(fake, dir.path());
    block_on(first.send(&req)).unwrap();
    block_on(first.send(&req)).unwrap();
    assert_eq!(bodies(&read_fixture(dir.path(), &req)).len(), 2);

    // A new recorder is a new session: its responses replace the old ones.
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("three"));
    let second = recorder(fake, dir.path());
    block_on(second.send(&req)).unwrap();
    assert_eq!(second.take_record_errors(), []);
    assert_eq!(bodies(&read_fixture(dir.path(), &req)), [ok_body("three")]);
    let replay = ReplayTransport::new(dir.path());
    assert_eq!(block_on(replay.send(&req)).unwrap().body, ok_body("three"));
    assert!(block_on(replay.send(&req)).is_err());
}

#[test]
fn legacy_single_response_fixture_loads() {
    let dir = crate::test_util::private_tempdir();
    let replay = ReplayTransport::new(dir.path());
    let req = t_request("legacy");
    let key = request_key(&req).unwrap();
    let v1 = json!({
        "v": 1, "request": serde_json::to_value(&req).unwrap(),
        "status": 200, "body": ok_body("old"),
    });
    fs::write(fixture_path(dir.path(), &key), v1.to_string()).unwrap();
    assert_eq!(block_on(replay.send(&req)).unwrap().body, ok_body("old"));
    let err = block_on(replay.send(&req)).unwrap_err();
    assert!(
        matches!(&err, TransportError::Io(m) if m.contains("1 recorded")),
        "{err:?}"
    );

    // Mixed shapes do not load: v1 with `responses`, v2 with `status`/`body`, v1 without them.
    let request = serde_json::to_value(&req).unwrap();
    let r = json!([{"status": 200, "body": "{}"}]);
    for bad in [
        json!({"v": 1, "request": request, "status": 200, "body": "{}", "responses": r}),
        json!({"v": 2, "request": request, "status": 200, "body": "{}", "responses": r}),
        json!({"v": 2, "request": request, "status": 200, "body": "{}"}),
        json!({"v": 1, "request": request, "responses": r}),
        json!({"v": 1, "request": request, "status": 200}),
    ] {
        assert!(
            serde_json::from_value::<Fixture>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn empty_response_list_is_refused() {
    let dir = crate::test_util::private_tempdir();
    let replay = ReplayTransport::new(dir.path());
    let req = t_request("empty");
    let request = serde_json::to_value(&req).unwrap();
    let text = json!({"v": 2, "request": request, "responses": []}).to_string();
    // It fails to load, not just to answer.
    assert!(serde_json::from_str::<Fixture>(&text).is_err());
    fs::write(fixture_path(dir.path(), &request_key(&req).unwrap()), text).unwrap();
    let err = block_on(replay.send(&req)).unwrap_err();
    assert!(
        matches!(&err, TransportError::Io(m) if m.contains("malformed version 2")),
        "{err:?}"
    );
}

#[cfg(unix)]
#[test]
fn fifo_fixture_does_not_block() {
    let dir = crate::test_util::private_tempdir();
    let req = t_request("fifo");
    let path = fixture_path(dir.path(), &request_key(&req).unwrap());
    let made = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    let replay = ReplayTransport::new(dir.path());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(block_on(replay.send(&req)));
    });
    let got = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("a FIFO fixture must not block");
    assert!(
        matches!(&got, Err(TransportError::Io(m)) if m.contains("regular file")),
        "{got:?}"
    );
}

#[test]
fn oversize_fixture_is_refused() {
    let dir = crate::test_util::private_tempdir();
    let req = t_request("huge");
    let path = fixture_path(dir.path(), &request_key(&req).unwrap());
    // Sparse: refused from its size alone, without reading it.
    let file = File::create(&path).unwrap();
    file.set_len(u64::try_from(MAX_FIXTURE_BYTES).unwrap() + 1)
        .unwrap();
    let got = block_on(ReplayTransport::new(dir.path()).send(&req));
    assert!(
        matches!(&got, Err(TransportError::Io(m)) if m.contains("larger than")),
        "{got:?}"
    );
    // At the cap exactly, it is read (and here fails to parse, as zeros).
    file.set_len(u64::try_from(MAX_FIXTURE_BYTES).unwrap())
        .unwrap();
    let got = block_on(ReplayTransport::new(dir.path()).send(&req));
    assert!(
        matches!(&got, Err(TransportError::Io(m)) if !m.contains("larger than")),
        "{got:?}"
    );
    // The cap allows a maximal response body escaped twice over, plus the request (D50 c).
    const { assert!(MAX_FIXTURE_BYTES >= 2 * crate::http::MAX_BODY) };
}

#[test]
fn oversized_session_is_not_written() {
    let dir = crate::test_util::private_tempdir();
    let req = t_request("grows");
    let fake = FakeTransport::new();
    let big = ok_body(&"x".repeat(4096));
    fake.push_raw(ok_body("one")).push_raw(big.clone());
    let latch = Arc::new(Latch::default());
    let rec = recorder(fake, dir.path()).with_latch(Arc::clone(&latch));
    let rec = rec.with_max_fixture_bytes(4096);
    block_on(rec.send(&req)).unwrap();
    // The paid reply is still returned; only the write is refused.
    assert_eq!(block_on(rec.send(&req)).unwrap().body, big);
    let key = request_key(&req).unwrap();
    let errors = rec.take_record_errors();
    assert!(
        matches!(errors.as_slice(), [RecordError::TooLarge { key: k, .. }] if *k == key),
        "{errors:?}"
    );
    assert!(latch.get().is_some(), "a refused write latches the run");
    // The earlier response stays on disk and replays.
    assert_eq!(bodies(&read_fixture(dir.path(), &req)), [ok_body("one")]);
}

/// After a response of a key could not be written, later ones are not stored out of order.
#[test]
fn later_response_after_a_failed_one_is_not_written() {
    let dir = crate::test_util::private_tempdir();
    let req = t_request("gap");
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("one"))
        .push_raw(ok_body(SECRET))
        .push_raw(ok_body("three"));
    let rec = recorder(fake, dir.path());
    for _ in 0..3 {
        block_on(rec.send(&req)).unwrap();
    }
    let errors = rec.take_record_errors();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(matches!(errors[0], RecordError::SecretDetected { .. }));
    assert_eq!(bodies(&read_fixture(dir.path(), &req)), [ok_body("one")]);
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
    let responses: Vec<Value> = if v["v"] == 1 {
        assert_eq!(top, ["body", "request", "status", "v"], "{what}");
        vec![v.clone()]
    } else {
        assert_eq!(top, ["request", "responses", "v"], "{what}");
        v["responses"].as_array().unwrap().clone()
    };
    let mut keys = BTreeSet::new();
    all_keys(&v, &mut keys);
    for r in &responses {
        let fields: Vec<_> = r.as_object().unwrap().keys().cloned().collect();
        assert!(fields.contains(&"body".to_owned()), "{what}");
        if let Ok(body) = serde_json::from_str::<Value>(r["body"].as_str().unwrap()) {
            all_keys(&body, &mut keys);
        }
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

    // A freshly recorded fixture (success and error) has the version-2 keys only.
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
    let bad = r#"{"v":2,"request":{},"responses":[{"status":200,"body":"{}","headers":{}}]}"#;
    assert!(serde_json::from_str::<Fixture>(bad).is_err());
}

#[test]
fn fixture_keys_match_filenames() {
    let paths = files_in(Path::new(FIXTURES));
    assert!(paths.len() >= 5);
    for path in paths {
        let fx: Fixture = serde_json::from_str(&fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        // The committed fixtures stay version 1 (never re-recorded here) and load as one
        // response each.
        assert_eq!(fx.v, 1);
        assert_eq!(fx.responses.len(), 1);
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

/// Records `body` for one request with `secret`; returns the record errors, whether a file
/// was written and whether the run latched.
fn record_one(body: &str, secret: &str) -> (Vec<RecordError>, bool, bool) {
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_raw(body.to_owned());
    let latch = Arc::new(Latch::default());
    let rec = recorder_with(fake, dir.path(), secret).with_latch(Arc::clone(&latch));
    assert_eq!(block_on(rec.send(&t_request("q"))).unwrap().body, body);
    let written = !files_in(dir.path()).is_empty();
    (rec.take_record_errors(), written, latch.get().is_some())
}

/// M2-triage M6: a duplicate member must not hide a JSON-escaped secret (earlier or later
/// duplicate, top level or inside a text block's embedded JSON).
#[test]
fn duplicate_member_hides_no_escaped_secret() {
    let bs = char::from(0x5c_u8);
    // `SECRET` with every `-` as a JSON `u002d` escape: the literal scans cannot see it.
    let enc = SECRET.replace('-', &format!("{bs}u002d"));
    assert!(!enc.contains(SECRET));
    let earlier = format!(r#"{{"x":"{enc}","x":"ok"}}"#);
    let later = format!(r#"{{"x":"ok","x":"{enc}"}}"#);
    let deep = format!(r#"{{"a":[{{"b":{{"x":"{enc}","x":"ok"}}}}]}}"#);
    for (name, body) in [
        ("top level, earlier", earlier.clone()),
        ("top level, later", later),
        ("deep", deep.clone()),
        ("nested in a text block", ok_body(&earlier)),
        ("deep in a text block", ok_body(&deep)),
    ] {
        let (errors, written, latched) = record_one(&body, SECRET);
        assert!(!written, "{name}: wrote a file");
        assert!(
            matches!(errors.as_slice(), [RecordError::SecretDetected { .. }]),
            "{name}: {errors:?}"
        );
        assert!(latched, "{name}: not latched");
    }
}

/// M2-triage M7's quadratic shape: a text block holding nested JSON whose array items
/// inherit a long field name. It is scanned in linear work (or refused), never quadratic.
#[test]
fn scan_work_is_bounded() {
    let field = "f".repeat(16 * 1024);
    let items = vec!["a"; 16 * 1024];
    let nested = json!({ field: items }).to_string();
    let body = ok_body(&nested);
    assert!(body.len() > 64 * 1024, "{}", body.len());
    let limit = scan_limit(body.len() + 1024);

    // Linear: the work stays within the bound (old code: ~16 KiB copied per item).
    let mut scan = Scan::new(limit);
    scan.text(&body, 0).unwrap();
    assert!(!scan.over, "work {} > {limit}", scan.work);
    assert!(scan.work <= 8 * body.len(), "work {}", scan.work);
    // Memory is bounded by the same count.
    let held = scan.all.len()
        + scan
            .by_field
            .iter()
            .map(|(k, v)| k.len() + v.len())
            .sum::<usize>();
    assert!(held <= scan.work, "held {held} > work {}", scan.work);

    // Over the bound: refused, before allocating past it.
    let mut tight = Scan::new(scan.work - 1);
    assert!(tight.text(&body, 0).is_err());
    assert!(tight.over);
    assert!(tight.work < scan.work);

    // Through the recorder: written, and so is a normal reply of similar size.
    let (errors, written, _) = record_one(&body, SECRET);
    assert_eq!(errors, [], "quadratic shape");
    assert!(written);
    let normal = ok_body(&"plain words ".repeat(6 * 1024));
    let (errors, written, _) = record_one(&normal, SECRET);
    assert_eq!(errors, [], "normal reply");
    assert!(written);
}

/// A body whose scan exceeds the bound is `Unscannable`: nothing written, reply returned,
/// run latched.
#[test]
fn over_budget_scan_is_unscannable() {
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    let body = ok_body("some ordinary text");
    fake.push_raw(body.clone());
    let latch = Arc::new(Latch::default());
    let rec = recorder(fake, dir.path())
        .with_latch(Arc::clone(&latch))
        .with_scan_limit(16);
    let req = t_request("q");
    assert_eq!(block_on(rec.send(&req)).unwrap().body, body);
    let key = request_key(&req).unwrap();
    assert_eq!(rec.take_record_errors(), [RecordError::Unscannable { key }]);
    assert_eq!(files_in(dir.path()), Vec::<PathBuf>::new());
    assert!(latch.get().is_some());
}

/// Split-key detection keeps its semantics: array items (which inherit the array's field)
/// and same-named fields are concatenated, even with other text between them.
#[test]
fn split_key_across_array_items_is_caught() {
    // No forbidden `sk-ant-` prefix, so only the split check can see it.
    let target = "do-not-store-this-text";
    let (a, b) = target.split_at(5);
    let array = json!({"k": [a, {"pad": "zz"}, b]}).to_string();
    let fields = json!([{"t": a, "u": "zz"}, {"t": b}]).to_string();
    for (name, body) in [
        ("array items", array.clone()),
        ("array items in a text block", ok_body(&array)),
        ("same-named fields", fields.clone()),
        ("same-named fields in a text block", ok_body(&fields)),
    ] {
        let (errors, written, _) = record_one(&body, target);
        assert!(!written, "{name}");
        assert!(
            matches!(errors.as_slice(), [RecordError::SecretDetected { .. }]),
            "{name}: {errors:?}"
        );
    }
}

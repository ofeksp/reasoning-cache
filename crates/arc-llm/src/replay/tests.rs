use super::*;
use crate::fake::FakeTransport;
use crate::scan::may_contain;
use crate::wire::{CacheTtl, Effort, Message, SystemBlock, ThinkingDisplay};
use crate::{Role, RoleConfig};
use pollster::block_on;
use std::collections::BTreeSet;
use std::time::Duration;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/replay");
pub(crate) const SECRET: &str = "test-secret-value-42";

fn t_request(text: &str) -> MessagesRequest {
    RoleConfig::default_for(Role::Target)
        .request(vec![], vec![Message::user(text)])
        .unwrap()
}

/// A 2xx body whose text block is `text`, JSON-escaped as the API would send it.
pub(crate) fn ok_body(text: &str) -> String {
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
        responses: vec![Recorded {
            status,
            body,
            retry_after: None,
        }],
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
    let [
        Recorded {
            status,
            body: text,
            retry_after,
        },
    ] = fx.responses.as_slice()
    else {
        panic!("{fx:?}");
    };
    assert_eq!(*status, 429);
    assert_eq!(*retry_after, Some(7), "retry-after is kept");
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
    // The recorded retry-after replays too (D50 a), so the client retries as it did.
    assert_eq!(retry_after, Some(Duration::from_secs(7)));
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
    let mut v3 = serde_json::to_value(good(&req, 200)).unwrap();
    v3["v"] = json!(3);
    fs::write(
        fixture_path(dir.path(), &request_key(&req).unwrap()),
        v3.to_string(),
    )
    .unwrap();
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
    // E1 (M4/16): names the key and the missing file, and no longer tells every reader to
    // re-record live.
    assert!(
        msg.contains(&key) && msg.contains(&format!("{key}.json")),
        "{msg}"
    );
    assert!(msg.contains("matches no recorded fixture"), "{msg}");
    assert!(!msg.contains("ARC_RECORD=1"), "{msg}");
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
    // At the cap exactly, it is read (checked on a small cap, to keep the test cheap).
    let text = serde_json::to_string(&fixture(&req, 200, ok_body("x"))).unwrap();
    fs::write(&path, &text).unwrap();
    assert!(super::read_fixture(&path, text.len()).is_ok());
    let err = super::read_fixture(&path, text.len() - 1).unwrap_err();
    assert!(err.to_string().contains("larger than"), "{err}");
    // The documented cap: a maximal body escaped twice over, plus 32 MiB (D50 c).
    assert_eq!(
        MAX_FIXTURE_BYTES,
        2 * crate::http::MAX_BODY + 32 * 1024 * 1024
    );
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
                || (k.contains("retry") && k != "retry_after_secs")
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
        // Round 1 (security addendum): the first block starts with a JSON value the nested
        // scan decodes; its strings must not split the field's concatenation.
        (
            "split across blocks, after a quoted word",
            two_blocks(r#""w" sk-a"#, "nt-api03-SECRETVALUE"),
            false,
        ),
        (
            "split across blocks, after an array",
            two_blocks(r#"["w"] sk-a"#, "nt-api03-SECRETVALUE"),
            false,
        ),
    ];
    for (name, body, unscannable) in cases {
        if !unscannable {
            assert!(may_contain(&body, KEY), "{name}: kept body");
        }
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
pub(crate) fn record_one(body: &str, secret: &str) -> (Vec<RecordError>, bool, bool) {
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

// ---- PR #95 round 1 ----

/// `SECRET` with every `-` as a JSON `u002d` escape.
pub(crate) fn escaped_secret() -> String {
    SECRET.replace('-', &format!("{}u002d", char::from(0x5c_u8)))
}

/// Codex 1: JSON nested past serde's reader limit (128) must not end the scan silently
/// before a later member that holds an escaped secret, in a fixture or a kept body.
#[test]
fn deep_embedded_json_is_unscannable() {
    let enc = escaped_secret();
    let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    let nested = format!(r#"{{"a":{},"k":"{enc}"}}"#, deep(150));
    for (name, body) in [
        ("embedded in a text block", ok_body(&nested)),
        ("top level", nested.clone()),
    ] {
        let (errors, written, latched) = record_one(&body, SECRET);
        assert!(!written, "{name}");
        assert!(
            matches!(errors.as_slice(), [RecordError::Unscannable { .. }]),
            "{name}: {errors:?}"
        );
        assert!(latched, "{name}");
        assert!(may_contain(&body, SECRET), "{name}: kept body");
    }
    // Shallower than the scan's limit (100) is scanned and written.
    let shallow = format!(r#"{{"a":{},"k":"fine"}}"#, deep(90));
    let (errors, written, _) = record_one(&ok_body(&shallow), SECRET);
    assert_eq!(errors, []);
    assert!(written);
    assert!(!may_contain(&ok_body(&shallow), SECRET));
}

/// Codex m5: a request nested deeper than replay can read is refused, not written.
#[test]
fn request_too_deep_to_replay_is_not_written() {
    let request = |depth: usize| {
        let mut v = json!("leaf");
        for _ in 0..depth {
            v = Value::Array(vec![v]);
        }
        let mut r = t_request("deep");
        r.messages.push(Message {
            role: crate::wire::MessageRole::Assistant,
            content: vec![crate::wire::InputBlock::Raw(
                crate::wire::ContentBlock::Unknown(json!({"type": "x", "v": v})),
            )],
        });
        r
    };
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("deep")).push_raw(ok_body("ok"));
    let rec = recorder(fake, dir.path());
    block_on(rec.send(&request(130))).unwrap();
    assert!(
        matches!(
            rec.take_record_errors().as_slice(),
            [RecordError::Unscannable { .. }]
        ),
        "deep request"
    );
    assert_eq!(files_in(dir.path()), Vec::<PathBuf>::new());
    // A request well inside the limit is written and replays.
    let ok = request(90);
    block_on(rec.send(&ok)).unwrap();
    assert_eq!(rec.take_record_errors(), []);
    let replayed = block_on(ReplayTransport::new(dir.path()).send(&ok)).unwrap();
    assert_eq!(replayed.body, ok_body("ok"));
}

/// rust m3: when a session's first response for a key cannot be written, an older
/// session's fixture for it is removed, so replay misses instead of serving it.
#[test]
fn failed_first_write_removes_the_older_fixture() {
    let dir = crate::test_util::private_tempdir();
    let req = t_request("stale");
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("old"));
    block_on(recorder(fake, dir.path()).send(&req)).unwrap();
    assert_eq!(files_in(dir.path()).len(), 1);
    let fake = FakeTransport::new();
    fake.push_raw(ok_body(SECRET));
    let rec = recorder(fake, dir.path());
    block_on(rec.send(&req)).unwrap();
    assert!(matches!(
        rec.take_record_errors().as_slice(),
        [RecordError::SecretDetected { .. }]
    ));
    assert_eq!(files_in(dir.path()), Vec::<PathBuf>::new());
    let got = block_on(ReplayTransport::new(dir.path()).send(&req));
    assert!(
        matches!(got, Err(TransportError::ReplayMiss { .. })),
        "{got:?}"
    );
}

/// rust m4: a loaded version-1 fixture serialises as version 2 and reads back the same.
#[test]
fn committed_v1_fixtures_round_trip_as_v2() {
    for path in files_in(Path::new(FIXTURES)) {
        let fx: Fixture = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(fx.v, 1);
        let text = serde_json::to_string(&fx).unwrap();
        let back: Fixture = serde_json::from_str(&text).unwrap();
        assert_eq!(back.v, FIXTURE_VERSION);
        assert_eq!(
            (&back.request, &back.responses),
            (&fx.request, &fx.responses)
        );
    }
}

/// Codex m3: explicit nulls and positional (array) objects do not load.
#[test]
fn fixture_shapes_are_strict() {
    let request = serde_json::to_value(t_request("strict")).unwrap();
    let ok = json!({"status": 200, "body": "{}"});
    assert!(
        serde_json::from_value::<Fixture>(json!({"v": 2, "request": request, "responses": [ok]}))
            .is_ok()
    );
    for bad in [
        json!({"v": 2, "request": request, "status": null, "responses": [ok]}),
        json!({"v": 2, "request": request, "body": null, "responses": [ok]}),
        json!({"v": 2, "request": request, "responses": [[200, "{}"]]}),
        json!({"v": 2, "request": request, "responses": [{"status": 200, "body": "{}", "retry_after_secs": null}]}),
        json!({"v": 2, "request": request, "responses": null}),
        json!([2, request, [ok]]),
        json!({"v": 1, "request": request, "status": 200, "body": "{}", "responses": null}),
        json!({"v": 1, "request": request, "status": null, "body": "{}"}),
    ] {
        let text = bad.to_string();
        assert!(serde_json::from_str::<Fixture>(&text).is_err(), "{text}");
    }
}

/// tests m1: a fixture replaced on disk mid-session by a version-1 file with the same
/// request and count is not appended to.
#[test]
fn read_back_refuses_a_v1_fixture() {
    let dir = crate::test_util::private_tempdir();
    let req = t_request("swap");
    let path = fixture_path(dir.path(), &request_key(&req).unwrap());
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("one")).push_raw(ok_body("two"));
    let rec = recorder(fake, dir.path());
    block_on(rec.send(&req)).unwrap();
    let v1 = json!({"v": 1, "request": serde_json::to_value(&req).unwrap(),
                    "status": 200, "body": ok_body("foreign")})
    .to_string();
    fs::write(&path, &v1).unwrap();
    block_on(rec.send(&req)).unwrap();
    let errors = rec.take_record_errors();
    assert!(
        matches!(errors.as_slice(), [RecordError::Io { message, .. }] if message.contains("changed on disk")),
        "{errors:?}"
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        v1,
        "foreign fixture appended to"
    );
}

/// tests m1: a version-2 fixture with the right count but another request is not
/// appended to.
#[test]
fn read_back_refuses_a_foreign_request() {
    let dir = crate::test_util::private_tempdir();
    let req = t_request("swap2");
    let path = fixture_path(dir.path(), &request_key(&req).unwrap());
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("one")).push_raw(ok_body("two"));
    let rec = recorder(fake, dir.path());
    block_on(rec.send(&req)).unwrap();
    let foreign = serde_json::to_string(&fixture(&t_request("other"), 200, ok_body("f"))).unwrap();
    fs::write(&path, &foreign).unwrap();
    block_on(rec.send(&req)).unwrap();
    let errors = rec.take_record_errors();
    assert!(
        matches!(errors.as_slice(), [RecordError::Io { message, .. }] if message.contains("changed on disk")),
        "{errors:?}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), foreign);
}

/// tests m2: a fixture exactly at the cap is written (replay reads it too).
#[test]
fn fixture_exactly_at_cap_is_written() {
    let req = t_request("exact");
    let probe = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("x"));
    block_on(recorder(fake, probe.path()).send(&req)).unwrap();
    let len = fs::metadata(fixture_path(probe.path(), &request_key(&req).unwrap()))
        .unwrap()
        .len();
    let len = usize::try_from(len).unwrap();
    for (cap, ok) in [(len, true), (len - 1, false)] {
        let dir = crate::test_util::private_tempdir();
        let fake = FakeTransport::new();
        fake.push_raw(ok_body("x"));
        let rec = recorder(fake, dir.path()).with_max_fixture_bytes(cap);
        block_on(rec.send(&req)).unwrap();
        let errors = rec.take_record_errors();
        assert_eq!(errors.is_empty(), ok, "cap {cap}: {errors:?}");
        assert_eq!(files_in(dir.path()).len(), usize::from(ok), "cap {cap}");
    }
}

/// tests m5: JSON embedded many levels deep in a reply is still recorded (the scan stops
/// decoding at `MAX_NESTED_JSON`).
#[test]
fn deep_string_embedded_json_is_still_recorded() {
    let mut s = json!({"t": "x".repeat(200_000)}).to_string();
    for _ in 0..12 {
        s = json!({ "t": s }).to_string();
    }
    let (errors, written, _) = record_one(&ok_body(&s), SECRET);
    assert_eq!(errors, [], "deep nesting");
    assert!(written);
}

// ---- PR #95 round 2 ----

/// Kills the `NotFound` guard in `remove_stale`: when the older fixture cannot be removed,
/// the error says so.
#[cfg(unix)]
#[test]
fn unremovable_older_fixture_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::test_util::private_tempdir();
    let req = t_request("stuck");
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("old"));
    block_on(recorder(fake, dir.path()).send(&req)).unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body(SECRET));
    let latch = Arc::new(Latch::default());
    let rec = recorder(fake, dir.path()).with_latch(Arc::clone(&latch));
    block_on(rec.send(&req)).unwrap();
    let errors = rec.take_record_errors();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        matches!(errors.as_slice(), [RecordError::Io { message, .. }] if message.contains("could not be removed")),
        "{errors:?}"
    );
    assert!(latch.get().is_some());
}

/// Kills the nested-depth `<` to `<=` mutant: the worst-case shape one level deeper than
/// the scan decodes is still recorded.
#[test]
fn worst_case_shape_six_levels_is_recorded() {
    let mut body = "x".repeat(200 * 1024);
    for _ in 0..6 {
        body = json!({ body: "" }).to_string();
    }
    let (errors, written, _) = record_one(&body, SECRET);
    assert_eq!(errors, []);
    assert!(written);
}

/// A 2xx response carrying `retry_after_secs` does not load (only errors have one).
#[test]
fn success_with_retry_after_is_refused() {
    let request = serde_json::to_value(t_request("r")).unwrap();
    let bad = json!({"v": 2, "request": request,
        "responses": [{"status": 200, "body": "{}", "retry_after_secs": 1}]});
    assert!(serde_json::from_value::<Fixture>(bad).is_err());
    let ok = json!({"v": 2, "request": request,
        "responses": [{"status": 429, "body": "{}", "retry_after_secs": 1}]});
    assert!(serde_json::from_value::<Fixture>(ok).is_ok());
}

// ---- PR #95 round 3 ----

// ---- quality/08: the reconstructed-text view (D50 b, d) ----

/// The two halves of the key a split hides (no marker in either half alone).
pub(crate) const HALVES: [&str; 2] = ["sk-a", "nt-api03-SECRETVALUE"];

/// The whole key the halves form, as the live client would hold it.
pub(crate) fn split_key() -> String {
    HALVES.concat()
}

/// A 2xx body whose `content` is `content` (keys sorted, so `content` comes first).
pub(crate) fn blocks_body(content: &Value) -> String {
    json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
        "content": content,
        "stop_reason": "end_turn", "usage": {"input_tokens": 3, "output_tokens": 2},
    })
    .to_string()
}

/// `[text half 1, between, text half 2]`.
pub(crate) fn split_around(between: &Value) -> String {
    blocks_body(&json!([
        {"type": "text", "text": HALVES[0]},
        between,
        {"type": "text", "text": HALVES[1]},
    ]))
}

/// What `MessagesResponse::text()` rebuilds from a body that decodes.
pub(crate) fn reader_text(body: &str) -> Option<String> {
    let reply = RawReply {
        body: body.to_owned(),
    };
    crate::wire::decode_response(&reply).ok().map(|r| r.text())
}

/// The recorder refuses `body` (`SecretDetected`, nothing written, latched) and the live
/// redactor would replace it.
fn assert_split_refused(name: &str, body: &str, key: &str) {
    let (errors, written, latched) = record_one(body, SECRET);
    assert!(!written, "{name}: written");
    assert!(
        matches!(errors.as_slice(), [RecordError::SecretDetected { .. }]),
        "{name}: {errors:?}"
    );
    assert!(latched, "{name}: not latched");
    assert!(may_contain(body, key), "{name}: kept body not redacted");
}

/// PR #117 security round 2: an unknown block with a nested `text` member between two
/// text blocks no longer hides the key `text()` rebuilds.
#[test]
fn split_secret_around_unknown_block_nested_text_is_refused() {
    let body = split_around(&json!({"type": "mystery", "data": {"text": "w"}}));
    assert_eq!(reader_text(&body), Some(split_key()));
    assert_split_refused("unknown block", &body, &split_key());
}

/// The same with a realistic unknown block: a tool result holding its own text block.
#[test]
fn split_secret_around_unknown_tool_result_block_is_refused() {
    let between = json!({"type": "server_tool_result", "content": [{"type": "text", "text": "w"}]});
    let body = split_around(&between);
    assert_eq!(reader_text(&body), Some(split_key()));
    assert_split_refused("tool result", &body, &split_key());
}

/// A known non-text block (it decodes) with an extra nested `text` member.
#[test]
fn split_secret_around_known_block_extra_text_is_refused() {
    let between =
        json!({"type": "thinking", "thinking": "", "signature": "s", "meta": {"text": "w"}});
    let body = split_around(&between);
    assert_eq!(reader_text(&body), Some(split_key()));
    assert_split_refused("known block", &body, &split_key());
}

/// A body whose full decode fails still gets the view: a later known block with bad
/// fields, or a duplicate key.
#[test]
fn split_secret_in_partly_decodable_body_is_refused() {
    let bad = blocks_body(&json!([
        {"type": "text", "text": HALVES[0]},
        {"type": "mystery", "data": {"text": "w"}},
        {"type": "text", "text": HALVES[1]},
        {"type": "text", "text": 5},
    ]));
    assert_eq!(reader_text(&bad), None);
    assert_split_refused("bad later block", &bad, &split_key());
    let dup = split_around(&json!({"type": "mystery", "data": {"text": "w"}})).replacen(
        r#""id":"msg_1""#,
        r#""id":"msg_1","id":"msg_2""#,
        1,
    );
    assert_eq!(reader_text(&dup), None);
    assert_split_refused("duplicate key", &dup, &split_key());
}

/// The rebuilt text gets the views of any decoded string: JSON decoded, so an escaped key
/// split across two text blocks is caught as it is inside one.
#[test]
fn escaped_split_secret_across_text_blocks_is_refused() {
    let bs = char::from(0x5c_u8);
    let body = blocks_body(&json!([
        {"type": "text", "text": format!(r#"{{"k":"sk{bs}u002d"#)},
        {"type": "text", "text": r#"ant-api03-X"}"#},
    ]));
    assert_split_refused("escaped split", &body, "sk-ant-api03-X");
}

/// The thinking view, separate from the text one.
#[test]
fn split_secret_across_thinking_blocks_is_refused() {
    let body = blocks_body(&json!([
        {"type": "thinking", "thinking": HALVES[0], "signature": "s"},
        {"type": "mystery", "data": {"thinking": "w"}},
        {"type": "thinking", "thinking": HALVES[1], "signature": "s"},
    ]));
    assert_split_refused("thinking", &body, &split_key());
}

/// No false refusal: unknown blocks, thinking blocks and several text blocks without a
/// marker still record, and the kept body is not redacted.
#[test]
fn ordinary_reply_with_unknown_blocks_still_records() {
    let body = blocks_body(&json!([
        {"type": "thinking", "thinking": "let me see", "signature": "s"},
        {"type": "text", "text": "Here is the answer: "},
        {"type": "server_tool_result", "content": [{"type": "text", "text": "w"}]},
        {"type": "mystery", "data": {"text": "x", "thinking": "y"}},
        {"type": "text", "text": "42, as {\"k\": \"v\"} shows. C:\\dir"},
        {"type": "redacted_thinking", "data": "abc"},
    ]));
    let (errors, written, _) = record_one(&body, SECRET);
    assert_eq!(errors, []);
    assert!(written);
    assert!(!may_contain(&body, &split_key()));
    assert!(!may_contain(&body, SECRET));
}

/// The rebuilt view is charged: a scan limit between the fixture's cost without the view
/// and its cost with it is `Unscannable`; the cost with it records.
#[test]
fn over_budget_rebuilt_view_is_unscannable() {
    // Pinned: the whole fixture's scan work with the view, and what the view adds.
    const WITH_VIEW: usize = 1_473;
    const VIEW: usize = 35;
    let body = blocks_body(&json!([
        {"type": "text", "text": "ordinary words, "},
        {"type": "text", "text": "more ordinary words"},
    ]));
    let work = crate::scan::tests::body_work;
    assert_eq!(work(&body, true) - work(&body, false), VIEW, "view cost");
    let run = |limit: usize| {
        let dir = crate::test_util::private_tempdir();
        let fake = FakeTransport::new();
        fake.push_raw(body.clone());
        let rec = recorder(fake, dir.path()).with_scan_limit(limit);
        let req = t_request("q");
        assert_eq!(block_on(rec.send(&req)).unwrap().body, body);
        (rec.take_record_errors(), files_in(dir.path()).len())
    };
    assert_eq!(run(WITH_VIEW), (vec![], 1), "with the view");
    let key = request_key(&t_request("q")).unwrap();
    for limit in [WITH_VIEW - 1, WITH_VIEW - VIEW / 2, WITH_VIEW - VIEW] {
        let unscannable = vec![RecordError::Unscannable { key: key.clone() }];
        assert_eq!(run(limit), (unscannable, 0), "limit {limit}");
    }
}

// ---- PR #123 round 1 ----

/// A 2xx body whose content array is the raw JSON `content`, members exactly as written
/// (`json!` sorts keys and drops repeated ones).
pub(crate) fn raw_body(content: &str) -> String {
    String::from(r#"{"id":"msg_1","type":"message","role":"assistant","model":"m","content":["#)
        + content
        + r#"],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":2}}"#
}

/// The block `{"type": ty, member: s}` as raw JSON.
pub(crate) fn raw_block(ty: &str, member: &str, s: &str) -> String {
    let s = serde_json::to_string(s).unwrap();
    String::from(r#"{"type":""#) + ty + r#"",""# + member + r#"":"# + &s + "}"
}

/// Security round 1 major, Codex 1: repeated members follow the reader (last wins), so a
/// decoy `text` or `type` member cannot split the key `text()` returns.
#[test]
fn duplicate_block_text_matches_reader_and_refuses_recording() {
    let [a, b] = HALVES;
    let first = raw_block("text", "text", a);
    let dup_text = format!(r#"{{"type":"text","text":"w","text":"{b}"}}"#);
    let dup_type = r#"{"type":"text","type":"mystery","text":"w"}"#;
    for (name, content) in [
        ("repeated text", [first.as_str(), &dup_text].join(",")),
        (
            "repeated type",
            [first.as_str(), dup_type, &raw_block("text", "text", b)].join(","),
        ),
    ] {
        let body = raw_body(&content);
        assert_eq!(reader_text(&body), Some(split_key()), "{name}");
        assert_split_refused(name, &body, &split_key());
    }
}

/// The same in the thinking view.
#[test]
fn duplicate_thinking_members_follow_the_reader() {
    let [a, b] = HALVES;
    let first = raw_block("thinking", "thinking", a);
    let dup = format!(r#"{{"type":"thinking","thinking":"w","thinking":"{b}","signature":"s"}}"#);
    assert_split_refused("thinking", &raw_body(&[first, dup].join(",")), &split_key());
}

/// Codex 2: the rebuilt views must not append into the per-field concatenations, where
/// their strings would sit between halves found across responses.
#[test]
fn rebuilt_scan_preserves_cross_response_field_secret() {
    let secret = "LEFTRIGHT";
    let one = raw_body(
        &[
            raw_block("text", "text", r#"{"p":"."}"#),
            raw_block("mystery", "data", r#"{"p":"LEFT"}"#),
        ]
        .join(","),
    );
    let two = raw_body(&raw_block("text", "text", r#"{"p":"RIGHT"}"#));
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_raw(one.clone()).push_raw(two);
    let rec = recorder_with(fake, dir.path(), secret);
    let req = t_request("q");
    block_on(rec.send(&req)).unwrap();
    assert_eq!(rec.take_record_errors(), []);
    block_on(rec.send(&req)).unwrap();
    let key = request_key(&req).unwrap();
    assert_eq!(
        rec.take_record_errors(),
        [RecordError::SecretDetected { key }]
    );
    assert_eq!(bodies(&read_fixture(dir.path(), &req)), [one]);
}

/// Codex 5: a non-2xx body in a fixture (read back from disk) whose split key is visible
/// only in its rebuilt text refuses the next write.
#[test]
fn non_2xx_body_split_secret_is_refused() {
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_raw(ok_body("one")).push_raw(ok_body("two"));
    let rec = recorder(fake, dir.path());
    let req = t_request("q");
    block_on(rec.send(&req)).unwrap();
    assert_eq!(rec.take_record_errors(), []);
    let path = fixture_path(dir.path(), &request_key(&req).unwrap());
    let mut fx: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let split = split_around(&json!({"type": "mystery", "data": {"text": "w"}}));
    fx["responses"][0] = json!({"status": 500, "body": split});
    fs::write(&path, fx.to_string()).unwrap();
    block_on(rec.send(&req)).unwrap();
    let key = request_key(&req).unwrap();
    assert_eq!(
        rec.take_record_errors(),
        [RecordError::SecretDetected { key }]
    );
    assert_eq!(bodies(&read_fixture(dir.path(), &req)), [split]);
}

/// Tests minor 4: a key only the JSON decode of the rebuilt text reveals (two levels of
/// JSON, then the unescaped copy of the inner string).
#[test]
fn doubly_nested_split_needs_the_json_view() {
    let bs = char::from(0x5c_u8);
    let inner = json!({"j": format!("sk{bs}u002dant-api03-X")}).to_string();
    let outer = json!({ "k": inner }).to_string();
    let (t1, t2) = outer.split_at(outer.find("ant-api03").unwrap());
    let body = blocks_body(&json!([{"type": "text", "text": t1}, {"type": "text", "text": t2}]));
    assert_split_refused("doubly nested", &body, "sk-ant-api03-X");
}

// ---- PR #123 round 2 ----

/// `rebuilt` (a text that holds `HALVES` joined) split across two text blocks before
/// `api03`.
fn split_in_two_text_blocks(rebuilt: &str) -> String {
    let (t1, t2) = rebuilt.split_at(rebuilt.find("api03").unwrap());
    raw_body(&[raw_block("text", "text", t1), raw_block("text", "text", t2)].join(","))
}

/// Tests major, security minor 1: a repeated member whose last value is not a string
/// drops the earlier decoy, as the reader does (`thinking: null` decodes to `None`).
#[test]
fn non_string_last_member_drops_the_decoy() {
    let [a, b] = HALVES;
    let sig = |s: String| s.replace('}', r#","signature":"s"}"#);
    let t = |s| sig(raw_block("thinking", "thinking", s));
    let mid = r#"{"type":"thinking","thinking":"w","thinking":null,"signature":"s"}"#;
    let body = raw_body(&[t(a), mid.to_owned(), t(b)].join(","));
    let reply = RawReply { body: body.clone() };
    let thinking: String = crate::wire::decode_response(&reply)
        .unwrap()
        .content
        .iter()
        .filter_map(|c| match c {
            crate::wire::ContentBlock::Thinking { thinking, .. } => thinking.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(thinking, split_key());
    assert_split_refused("thinking null", &body, &split_key());
    let mid = r#"{"type":"text","text":"w","text":null}"#;
    let body = raw_body(
        &[
            raw_block("text", "text", a),
            mid.to_owned(),
            raw_block("text", "text", b),
        ]
        .join(","),
    );
    assert_split_refused("text null", &body, &split_key());
}

/// Security minor 2: the rebuilt views concatenate across the bodies of a fixture, as
/// the other views do: a key split across responses, one half also split across blocks.
#[test]
fn rebuilt_views_join_across_responses() {
    let one = raw_body(
        &[
            raw_block("text", "text", r#"{"p":"#),
            raw_block("text", "text", r#""sk-a"}"#),
        ]
        .join(","),
    );
    let two = raw_body(&raw_block(
        "text",
        "text",
        r#"{"p":"nt-api03-SECRETVALUE"}"#,
    ));
    let dir = crate::test_util::private_tempdir();
    let fake = FakeTransport::new();
    fake.push_raw(one.clone()).push_raw(two);
    let rec = recorder(fake, dir.path());
    let req = t_request("q");
    block_on(rec.send(&req)).unwrap();
    assert_eq!(rec.take_record_errors(), []);
    block_on(rec.send(&req)).unwrap();
    let key = request_key(&req).unwrap();
    assert_eq!(
        rec.take_record_errors(),
        [RecordError::SecretDetected { key }]
    );
    assert_eq!(bodies(&read_fixture(dir.path(), &req)), [one]);
}

/// Tests minor: each view of the rebuilt text is needed. All-strings: a value then the
/// next key.
#[test]
fn rebuilt_view_all_strings() {
    let body = split_in_two_text_blocks(r#"{"a":"sk-a","nt-api03-SECRETVALUE":1}"#);
    assert_split_refused("all", &body, &split_key());
}

/// Per field: one field's values at depth 2, then depth 1.
#[test]
fn rebuilt_view_per_field() {
    let inner = serde_json::to_string(r#"{"k":"sk-a","p":"pad"}"#).unwrap();
    let body = split_in_two_text_blocks(&format!(r#"{{"k":[{inner},"nt-api03-SECRETVALUE"]}}"#));
    assert_split_refused("by field", &body, &split_key());
}

/// Per level: both halves at depth 2, in two nested strings.
#[test]
fn rebuilt_view_per_level() {
    let one = serde_json::to_string(r#"{"k":"sk-a"}"#).unwrap();
    let two = serde_json::to_string(r#"{"k":"nt-api03-SECRETVALUE"}"#).unwrap();
    let body = split_in_two_text_blocks(&format!(r#"{{"k":[{one},{two}]}}"#));
    assert_split_refused("by level", &body, &split_key());
}

// M5/03 (D61): structured outputs.
use crate::{JsonSchema, SchemaValue};

/// A format changes the key, and so do a different schema and the same properties in another
/// order (the order reaches the canonical key through `required`, which the schema check
/// binds to property order). A request without a format keeps its key: the committed S
/// fixture's file name is still its key, and it still replays.
#[test]
fn key_depends_on_format() {
    let cfg = RoleConfig::default_for(Role::Judge);
    let msgs = || vec![Message::user("judge")];
    let pass = || ("pass", SchemaValue::boolean());
    let critiques = || ("critiques", SchemaValue::array(SchemaValue::string()));
    let structured = |schema: SchemaValue| {
        cfg.structured_request(vec![], msgs(), &JsonSchema::new(schema).unwrap())
            .unwrap()
    };
    let plain = cfg.request(vec![], msgs()).unwrap();
    let a = structured(SchemaValue::object([pass(), critiques()]));
    let other = structured(SchemaValue::object([pass()]));
    let reordered = structured(SchemaValue::object([critiques(), pass()]));
    let keys: Vec<String> = [&plain, &a, &other, &reordered]
        .iter()
        .map(|r| request_key(r).unwrap())
        .collect();
    let distinct: BTreeSet<_> = keys.iter().collect();
    assert_eq!(distinct.len(), 4, "{keys:?}");
    // Building the same schema again gives the same key.
    let again = structured(SchemaValue::object([pass(), critiques()]));
    assert_eq!(request_key(&again).unwrap(), keys[1]);

    // A recorded structured fixture replays for its own request, and the reordered request
    // misses it.
    let dir = crate::test_util::private_tempdir();
    write_fixture(dir.path(), &keys[1], &fixture(&a, 200, ok_body("{}")));
    let replay = ReplayTransport::new(dir.path());
    assert_eq!(block_on(replay.send(&a)).unwrap().body, ok_body("{}"));
    assert!(matches!(
        block_on(replay.send(&reordered)),
        Err(TransportError::ReplayMiss { .. })
    ));

    // Unformatted keys are unchanged: the committed fixture is found under its file name.
    let s = RoleConfig::default_for(Role::Source)
        .request(
            vec![SystemBlock::text("You are a careful problem solver.")],
            vec![Message::user("What is 17 * 23? End with 'Answer: <n>'.")],
        )
        .unwrap();
    assert_eq!(
        request_key(&s).unwrap(),
        "666781037d84916d99620daa06d72c3690b94253cea493a7a65c6c35feb09daa"
    );
    assert!(block_on(ReplayTransport::new(FIXTURES).send(&s)).is_ok());
    assert_eq!(request_key(&t_request("hi")).unwrap(), GOLDEN_KEY);
}

/// D61 h (review round 1): schemas that differ only in `$defs` member order, or in keyword
/// order inside one node, mean the same thing, and they share a replay key (and a fixture).
/// Property order, which steers what the model writes, still changes the key.
#[test]
fn semantically_identical_schemas_share_a_key() {
    let cfg = RoleConfig::default_for(Role::Judge);
    let key = |text: &str| {
        let schema = JsonSchema::parse(text).unwrap();
        let req = cfg
            .structured_request(vec![], vec![Message::user("q")], &schema)
            .unwrap();
        (
            serde_json::to_string(&req).unwrap(),
            request_key(&req).unwrap(),
        )
    };
    let root = r##""type":"object","properties":{"a":{"$ref":"#/$defs/x"},"b":{"$ref":"#/$defs/y"}},"required":["a","b"],"additionalProperties":false"##;
    let (bytes_xy, key_xy) = key(&format!(
        r#"{{{root},"$defs":{{"x":{{"type":"string"}},"y":{{"type":"number"}}}}}}"#
    ));
    let (bytes_yx, key_yx) = key(&format!(
        r#"{{{root},"$defs":{{"y":{{"type":"number"}},"x":{{"type":"string"}}}}}}"#
    ));
    assert_ne!(bytes_xy, bytes_yx);
    assert_eq!(key_xy, key_yx, "$defs order is not part of the key");
    let (_, keyword_order) = key(
        r##"{"additionalProperties":false,"required":["a","b"],"type":"object","properties":{"a":{"$ref":"#/$defs/x"},"b":{"$ref":"#/$defs/y"}},"$defs":{"x":{"type":"string"},"y":{"type":"number"}}}"##,
    );
    assert_eq!(
        keyword_order, key_xy,
        "keyword order is not part of the key"
    );
    let (_, property_order) = key(
        r##"{"type":"object","properties":{"b":{"$ref":"#/$defs/y"},"a":{"$ref":"#/$defs/x"}},"required":["b","a"],"additionalProperties":false,"$defs":{"x":{"type":"string"},"y":{"type":"number"}}}"##,
    );
    assert_ne!(property_order, key_xy, "property order is part of the key");
}

use super::*;
use crate::RecordingTransport;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Never a real key: the tests check that this exact text never leaks.
const SENTINEL: &str = "SENTINEL-KEY-do-not-leak-4f2a";

fn key() -> SecretString {
    SecretString::from(SENTINEL)
}

fn req() -> MessagesRequest {
    crate::RoleConfig::default_for(crate::Role::Target)
        .request(vec![], vec![crate::wire::Message::user("hi")])
        .unwrap()
}

/// A one-shot raw HTTP server on 127.0.0.1: reads one whole request, writes `response`
/// verbatim and closes the connection. Returns its base URL.
pub(crate) fn raw_server(response: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = conn.read(&mut chunk).unwrap();
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf).to_ascii_lowercase();
            if let Some(end) = text.find("\r\n\r\n") {
                let len: usize = text[..end]
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .map_or(0, |v| v.trim().parse().unwrap());
                if buf.len() >= end + 4 + len {
                    break;
                }
            }
            assert!(n > 0, "client closed early");
        }
        conn.write_all(&response).unwrap();
    });
    format!("http://127.0.0.1:{port}")
}

/// A port with no listener.
pub(crate) fn dead_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn setup_err(base: &str) -> SetupError {
    match HttpTransport::new(base, key(), DEFAULT_TIMEOUT) {
        Err(e) => e,
        Ok(t) => panic!("{base}: expected a setup error, got {t:?}"),
    }
}

#[test]
fn insecure_base_url_rejected() {
    for base in [
        "http://example.com",
        "http://api.anthropic.com",
        "http://127.0.0.1.example.com",
        "http://localhost.evil.com",
        "http://localhost@evil.com",
        "http://0.0.0.0",
        "http://10.0.0.1:8080",
        "ftp://localhost",
        "https://user@api.anthropic.com",
        "https://:pw@api.anthropic.com",
        "not a url",
    ] {
        let e = setup_err(base);
        assert!(matches!(e, SetupError::BadBaseUrl { .. }), "{base}: {e:?}");
        assert!(e.to_string().contains(BASE_URL_ENV), "{e}");
    }
    for (base, url) in [
        (
            "https://api.anthropic.com",
            "https://api.anthropic.com/v1/messages",
        ),
        (
            "https://proxy.test/anthropic",
            "https://proxy.test/anthropic/v1/messages",
        ),
        ("http://127.0.0.1:9999", "http://127.0.0.1:9999/v1/messages"),
        ("http://127.0.0.2", "http://127.0.0.2/v1/messages"),
        ("http://[::1]:9", "http://[::1]:9/v1/messages"),
        ("HTTP://LOCALHOST:1/", "http://localhost:1/v1/messages"),
    ] {
        let t = HttpTransport::new(base, key(), DEFAULT_TIMEOUT).unwrap();
        assert_eq!(t.url.as_str(), url);
        assert!(t.is_paid());
    }
}

#[test]
fn base_url_errors_show_only_scheme_and_host() {
    for base in [
        "https://user:hunter2-secret@api.anthropic.com/x",
        "http://evil.example/hunter2-secret?k=hunter2-secret",
    ] {
        let e = setup_err(base);
        let text = format!("{e} {e:?}");
        assert!(!text.contains("hunter2-secret"), "{text}");
    }
    let e = setup_err("http://evil.example/path");
    assert!(e.to_string().contains("http://evil.example"), "{e}");
}

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
}

#[test]
fn from_env_reads_key_base_and_timeout() {
    for vars in [&[][..], &[(API_KEY_ENV, "  ")]] {
        let e = HttpTransport::from_env(env(vars)).unwrap_err();
        assert_eq!(e, SetupError::MissingKey, "blank counts as unset");
    }

    let t = HttpTransport::from_env(env(&[(API_KEY_ENV, SENTINEL)])).unwrap();
    assert_eq!(t.url.as_str(), "https://api.anthropic.com/v1/messages");
    assert_eq!(t.key().expose_secret(), SENTINEL);
    assert_eq!(t.timeout, Duration::from_secs(600));
    assert_eq!(t.max_body, 32 * 1024 * 1024);

    let bad = env(&[
        (API_KEY_ENV, SENTINEL),
        (BASE_URL_ENV, "http://example.com"),
    ]);
    assert!(HttpTransport::from_env(bad).is_err());
    for timeout in ["0", "1.5", "soon"] {
        let vars = env(&[(API_KEY_ENV, SENTINEL), (TIMEOUT_ENV, timeout)]);
        let e = HttpTransport::from_env(vars).unwrap_err();
        assert!(matches!(e, SetupError::BadTimeout { .. }), "{e:?}");
    }
    let vars = env(&[(API_KEY_ENV, SENTINEL), (TIMEOUT_ENV, "30")]);
    assert_eq!(
        HttpTransport::from_env(vars).unwrap().timeout,
        Duration::from_secs(30)
    );
}

#[test]
fn key_never_in_debug_or_errors() {
    let t = HttpTransport::new("http://127.0.0.1:1", key(), DEFAULT_TIMEOUT).unwrap();
    assert!(t.key_header().is_sensitive());
    let debug = format!("{t:?}");
    assert!(debug.contains("[redacted]"), "{debug}");
    assert!(!debug.contains(SENTINEL), "{debug}");

    let dir = crate::test_util::private_tempdir();
    let rec = RecordingTransport::new(t, dir.path(), vec![key()]).unwrap();
    let debug = format!("{rec:?} {rec:#?}");
    assert!(debug.contains("HttpTransport"), "{debug}");
    assert!(!debug.contains(SENTINEL), "{debug}");

    // A key that cannot be a header value is rejected without echoing it.
    let bad = SecretString::from(format!("{SENTINEL}\n"));
    let err = HttpTransport::new("https://api.anthropic.com", bad, DEFAULT_TIMEOUT).unwrap_err();
    assert_eq!(err, SetupError::InvalidKey);
    assert!(!format!("{err} {err:?}").contains(SENTINEL));
}

#[tokio::test]
async fn connect_failure_is_not_sent_and_hides_the_key() {
    let base = format!("http://127.0.0.1:{}", dead_port());
    let t = HttpTransport::new(&base, key(), DEFAULT_TIMEOUT).unwrap();
    let err = t.send(&req()).await.unwrap_err();
    assert!(
        matches!(err, TransportError::Network { sent: false, .. }),
        "{err:?}"
    );
    assert!(!format!("{err} {err:?}").contains(SENTINEL));
}

#[tokio::test]
async fn gateway_error_without_json_counts_as_sent() {
    let gateway_json = r#"{"type":"gateway_error","error":{"type":"x","message":"y"}}"#;
    for (status, body) in [
        (502, "<html>bad gateway</html>"),
        (504, "<html>bad gateway</html>"),
        (500, gateway_json),
        (
            500,
            r#"{"type":"gateway_error","type":"error","error":{"type":"api_error","message":"m"}}"#,
        ),
        (
            500,
            r#"{"type":"error","error":"oops","error":{"type":"api_error","message":"m"}}"#,
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .mount(&server)
            .await;
        let t = HttpTransport::new(&server.uri(), key(), DEFAULT_TIMEOUT).unwrap();
        let err = t.send(&req()).await.unwrap_err();
        assert_eq!(
            err,
            TransportError::Network {
                message: format!("HTTP {status} with non-API body"),
                sent: true,
            }
        );
    }
}

#[tokio::test]
async fn oversized_bodies_are_cut_off() {
    // Declared length over the 32 MiB cap: refused before reading.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; MAX_BODY + 1]))
        .mount(&server)
        .await;
    let t = HttpTransport::new(&server.uri(), key(), DEFAULT_TIMEOUT).unwrap();
    let err = t.send(&req()).await.unwrap_err();
    assert!(
        matches!(&err, TransportError::Network { sent: true, message } if message.contains("larger than")),
        "{err:?}"
    );

    // Chunked (no length): stopped while reading.
    let mut resp = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n".to_vec();
    for _ in 0..3 {
        resp.extend_from_slice(b"200\r\n");
        resp.extend_from_slice(&[b'x'; 0x200]);
        resp.extend_from_slice(b"\r\n");
    }
    resp.extend_from_slice(b"0\r\n\r\n");
    let mut t = HttpTransport::new(&raw_server(resp), key(), DEFAULT_TIMEOUT).unwrap();
    t.max_body = 1024;
    let err = t.send(&req()).await.unwrap_err();
    assert!(
        matches!(&err, TransportError::Network { sent: true, message } if message.contains("larger than 1024")),
        "{err:?}"
    );
}

#[tokio::test]
async fn truncated_body_counts_as_sent() {
    let resp = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 1000\r\n\r\n{\"id\":".to_vec();
    let t = HttpTransport::new(&raw_server(resp), key(), DEFAULT_TIMEOUT).unwrap();
    let err = t.send(&req()).await.unwrap_err();
    assert!(
        matches!(err, TransportError::Network { sent: true, .. }),
        "{err:?}"
    );
}

#[test]
fn lookalike_hosts_rejected() {
    for host in [
        "xlocalhost",
        "foo-localhost:80",
        "[0:0:0:0:0:0:0:0]",
        "[::]",
    ] {
        let base = format!("http://{host}");
        let e = setup_err(&base);
        assert!(matches!(e, SetupError::BadBaseUrl { .. }), "{base}: {e:?}");
    }
}

#[tokio::test]
async fn proxy_from_environment_is_ignored() {
    // reqwest adds `HTTP_PROXY` / `ALL_PROXY` as proxies on the builder; setting the env var
    // here would need `unsafe` (`set_var`, denied) and leak into parallel tests, so the
    // proxy is injected on the builder instead. `no_proxy` must drop it.
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let target = raw_server(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n\r\n".to_vec());
    let builder = Client::builder().proxy(reqwest::Proxy::all(&proxy_url).unwrap());
    let t = HttpTransport::with_builder(&target, key(), Duration::from_secs(2), builder).unwrap();
    let err = t.send(&req()).await.unwrap_err();
    assert!(
        matches!(&err, TransportError::Network { message, .. } if message == "HTTP 400 with non-API body"),
        "the request did not reach the target: {err:?}"
    );
    assert!(proxy.accept().is_err(), "the request went to the proxy");
}

#[tokio::test]
async fn body_cap_boundaries() {
    const MAX: usize = 1024;
    // Content-length path.
    for (len, ok) in [(MAX, true), (MAX + 1, false)] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; len]))
            .mount(&server)
            .await;
        let mut t = HttpTransport::new(&server.uri(), key(), DEFAULT_TIMEOUT).unwrap();
        t.max_body = MAX;
        let got = t.send(&req()).await;
        assert_eq!(got.is_ok(), ok, "content-length {len}: {got:?}");
        if let Ok(raw) = got {
            assert_eq!(raw.body.len(), MAX);
        }
    }
    // Chunked path (no length): two chunks so the running total is what is checked.
    for (len, ok) in [(MAX, true), (MAX + 1, false)] {
        let mut resp = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n".to_vec();
        for part in [MAX / 2, len - MAX / 2] {
            resp.extend_from_slice(format!("{part:x}\r\n").as_bytes());
            resp.extend_from_slice(&vec![b'x'; part]);
            resp.extend_from_slice(b"\r\n");
        }
        resp.extend_from_slice(b"0\r\n\r\n");
        let mut t = HttpTransport::new(&raw_server(resp), key(), DEFAULT_TIMEOUT).unwrap();
        t.max_body = MAX;
        let got = t.send(&req()).await;
        assert_eq!(got.is_ok(), ok, "chunked {len}: {got:?}");
    }
}

#[tokio::test]
async fn redirect_counts_as_sent_and_errors_hide_the_path() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(303).insert_header("location", "https://example.com/"))
        .mount(&server)
        .await;
    let base = format!("{}/acct-segment-77", server.uri());
    let t = HttpTransport::new(&base, key(), DEFAULT_TIMEOUT).unwrap();
    let err = t.send(&req()).await.unwrap_err();
    assert_eq!(
        err,
        TransportError::Network {
            message: "HTTP 303 redirect (not followed)".into(),
            sent: true,
        }
    );
    assert!(!format!("{t:?}").contains("acct-segment-77"), "{t:?}");

    let dead = format!("http://127.0.0.1:{}/acct-segment-77", dead_port());
    let t = HttpTransport::new(&dead, key(), DEFAULT_TIMEOUT).unwrap();
    let err = t.send(&req()).await.unwrap_err();
    let text = format!("{err} {err:?}");
    assert!(!text.contains("acct-segment-77"), "{text}");
    assert!(text.contains("http://127.0.0.1:"), "{text}");
}

/// security m1: a key the server would trim (or an empty one) is refused at setup, so the
/// redaction always looks for exactly the key that is sent (D50 d).
#[test]
fn padded_or_empty_key_is_refused() {
    for bad in [
        format!(" {SENTINEL}"),
        format!("{SENTINEL} "),
        format!("{SENTINEL}\t"),
        String::new(),
    ] {
        let got = HttpTransport::new(
            "https://api.anthropic.com",
            SecretString::from(bad),
            DEFAULT_TIMEOUT,
        );
        assert_eq!(got.err(), Some(SetupError::InvalidKey));
    }
    assert!(HttpTransport::new("https://api.anthropic.com", key(), DEFAULT_TIMEOUT).is_ok());
}

/// A3: a 2xx reply that is valid JSON except one invalid UTF-8 byte inside a text string.
/// Returns the bad body and the same body without that byte (valid UTF-8).
pub(crate) fn non_utf8_reply() -> (Vec<u8>, String) {
    let body = |text: &[u8]| {
        let mut b = br#"{"id":"msg_test","type":"message","role":"assistant","model":"claude-haiku-5-5","content":[{"type":"text","text":""#.to_vec();
        b.extend_from_slice(text);
        b.extend_from_slice(
            br#""}],"stop_reason":"end_turn","usage":{"input_tokens":120,"output_tokens":30}}"#,
        );
        b
    };
    let valid = String::from_utf8(body(b"4")).unwrap();
    (body(b"4\xff"), valid)
}

/// A3: a 2xx body that is not UTF-8 is a failure after sending (never decoded lossily);
/// the error carries no body bytes, and a recorder writes nothing for it. A valid body is
/// returned and recorded unchanged.
#[tokio::test]
async fn non_utf8_success_body_is_a_sent_failure_and_not_recorded() {
    let (bad, valid) = non_utf8_reply();
    for (status, body, ok) in [
        (200, bad.clone(), false),
        (201, bad, false),
        (200, valid.clone().into_bytes(), true),
    ] {
        let server = MockServer::start().await;
        let tpl = ResponseTemplate::new(status).set_body_raw(body, "application/json");
        Mock::given(method("POST"))
            .respond_with(tpl)
            .mount(&server)
            .await;
        let dir = crate::test_util::private_tempdir();
        let t = HttpTransport::new(&server.uri(), key(), DEFAULT_TIMEOUT).unwrap();
        let rec = RecordingTransport::new(t, dir.path(), vec![key()]).unwrap();
        let out = rec.send(&req()).await;
        assert_eq!(rec.take_record_errors(), [], "{status}");
        let written = std::fs::read_dir(dir.path()).unwrap().count();
        if ok {
            assert_eq!(out.unwrap().body, valid);
            assert_eq!(written, 1);
        } else {
            assert_eq!(
                out.unwrap_err(),
                TransportError::Network {
                    message: format!("HTTP {status} body is not UTF-8"),
                    sent: true,
                }
            );
            assert_eq!(written, 0, "{status}: nothing recorded");
        }
    }
}

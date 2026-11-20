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

    let dir = tempfile::tempdir().unwrap();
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
    for status in [502, 504] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(status).set_body_string("<html>bad gateway</html>"))
            .mount(&server)
            .await;
        let t = HttpTransport::new(&server.uri(), key(), DEFAULT_TIMEOUT).unwrap();
        let err = t.send(&req()).await.unwrap_err();
        assert_eq!(
            err,
            TransportError::Network {
                message: format!("HTTP {status} with non-JSON body"),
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

use super::*;
use crate::RecordingTransport;

/// Never a real key: the tests check that this exact text never leaks.
const SENTINEL: &str = "SENTINEL-KEY-do-not-leak-4f2a";

fn key() -> SecretString {
    SecretString::from(SENTINEL)
}

fn setup_err(base: &str) -> String {
    match HttpTransport::new(base, key(), DEFAULT_TIMEOUT) {
        Err(LlmError::Setup(msg)) => msg,
        other => panic!("{base}: expected a setup error, got {other:?}"),
    }
}

#[test]
fn insecure_base_url_rejected() {
    for base in [
        "http://example.com",
        "http://api.anthropic.com",
        "http://127.0.0.1.example.com",
        "http://10.0.0.1:8080",
        "ftp://localhost",
        "https://user:pass@api.anthropic.com",
        "not a url",
    ] {
        let msg = setup_err(base);
        assert!(msg.contains(BASE_URL_ENV), "{msg}");
        assert!(!msg.contains(SENTINEL), "{msg}");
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
        ("http://localhost:1/", "http://localhost:1/v1/messages"),
    ] {
        let t = HttpTransport::new(base, key(), DEFAULT_TIMEOUT).unwrap();
        assert_eq!(t.url.as_str(), url);
        assert!(t.is_paid());
    }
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
    let Err(LlmError::Setup(msg)) = HttpTransport::from_env(env(&[])) else {
        panic!("no key must fail");
    };
    assert!(msg.contains(API_KEY_ENV), "{msg}");

    let t = HttpTransport::from_env(env(&[(API_KEY_ENV, SENTINEL)])).unwrap();
    assert_eq!(t.url.as_str(), "https://api.anthropic.com/v1/messages");
    assert_eq!(t.key().expose_secret(), SENTINEL);

    let bad = env(&[
        (API_KEY_ENV, SENTINEL),
        (BASE_URL_ENV, "http://example.com"),
    ]);
    assert!(HttpTransport::from_env(bad).is_err());
    for timeout in ["0", "1.5", "soon"] {
        let vars = env(&[(API_KEY_ENV, SENTINEL), (TIMEOUT_ENV, timeout)]);
        let Err(LlmError::Setup(msg)) = HttpTransport::from_env(vars) else {
            panic!("timeout {timeout} must fail");
        };
        assert!(
            msg.contains(TIMEOUT_ENV) && !msg.contains(SENTINEL),
            "{msg}"
        );
    }
    let vars = env(&[(API_KEY_ENV, SENTINEL), (TIMEOUT_ENV, "30")]);
    assert!(HttpTransport::from_env(vars).is_ok());
}

#[test]
fn key_never_in_debug_or_errors() {
    let t = HttpTransport::new("http://127.0.0.1:1", key(), DEFAULT_TIMEOUT).unwrap();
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
    let Err(err) = HttpTransport::new("https://api.anthropic.com", bad, DEFAULT_TIMEOUT) else {
        panic!("a newline in the key must fail");
    };
    assert!(!format!("{err} {err:?}").contains(SENTINEL));
}

#[tokio::test]
async fn connect_failure_is_not_sent_and_hides_the_key() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let t =
        HttpTransport::new(&format!("http://127.0.0.1:{port}"), key(), DEFAULT_TIMEOUT).unwrap();
    let req = crate::RoleConfig::default_for(crate::Role::Target)
        .request(vec![], vec![crate::wire::Message::user("hi")])
        .unwrap();
    let err = t.send(&req).await.unwrap_err();
    assert!(
        matches!(err, TransportError::Network { sent: false, .. }),
        "{err:?}"
    );
    assert!(!format!("{err} {err:?}").contains(SENTINEL));
}

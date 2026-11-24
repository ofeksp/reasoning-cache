//! The committed replay fixtures of `arc build`'s one-function build (`tests/fixtures/build`),
//! which `e2e_build_cli` replays through the binary. The ignored generator below writes them
//! through the recorder; the writer is tested on a tiny synthetic set (no guest build).

use std::num::NonZeroU32;

use arc_llm::replay::ReplayTransport;
use arc_llm::wire::{Message, MessagesRequest};
use arc_llm::{RecordingTransport, Transport as _};
use secrecy::SecretString;

use super::*;

const ROOT_RS: &str = include_str!("../../../tests/data/root.rs");

/// The recorder needs a non-empty secret to refuse; no request or reply carries this one.
const SENTINEL: &str = "arc-cli-fixture-sentinel-not-a-key";

/// Absolute-path prefixes that only a machine-specific path would put in a fixture.
const MACHINE_PREFIXES: [&str; 5] = ["/Users/", "/home/", "/private/", "/tmp/", "/var/"];

fn committed_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/build")
}

/// What a fixture must not contain: the workspace path, the temp dir, `HOME`, `CARGO_HOME` and
/// [`MACHINE_PREFIXES`].
fn machine_values() -> Vec<String> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
    let paths = [
        workspace.map(Path::to_path_buf),
        Some(std::env::temp_dir()),
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::var_os("CARGO_HOME").map(PathBuf::from),
    ];
    let mut values: Vec<String> = MACHINE_PREFIXES.map(str::to_owned).into();
    values.extend(
        paths
            .into_iter()
            .flatten()
            .map(|p| p.display().to_string())
            // `/` (or nothing) would refuse every fixture.
            .filter(|p| p.len() > 1),
    );
    values
}

/// Writes the replay fixtures of `exchanges` (each request with the raw reply body it got)
/// into `target`, replacing the directory as a whole: the recorder writes into a fresh sibling
/// directory, which replaces `target` only if every exchange was recorded and no fixture holds
/// a [`machine_values`] value.
async fn write_fixtures(
    target: &Path,
    exchanges: Vec<(MessagesRequest, String)>,
) -> Result<(), String> {
    let parent = target.parent().ok_or("the target has no parent")?;
    let fresh = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
    let inner = FakeTransport::new();
    for (_, body) in &exchanges {
        inner.push_raw(body.clone());
    }
    let recorder = RecordingTransport::new(inner, fresh.path(), vec![SecretString::from(SENTINEL)])
        .map_err(|e| e.to_string())?;
    for (request, _) in &exchanges {
        recorder.send(request).await.map_err(|e| e.to_string())?;
    }
    let errors = recorder.take_record_errors();
    if !errors.is_empty() {
        let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
        return Err(format!("not recorded: {}", errors.join("; ")));
    }
    let machine = machine_values();
    for entry in std::fs::read_dir(fresh.path()).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        if let Some(value) = machine.iter().find(|v| text.contains(v.as_str())) {
            return Err(format!(
                "{} holds the machine-specific value {value:?}",
                path.display()
            ));
        }
    }
    match std::fs::remove_dir_all(target) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    std::fs::rename(fresh.keep(), target).map_err(|e| e.to_string())
}

/// Regenerates the committed fixtures after a request change (a prompt, a role default, the
/// guest source), which makes the `e2e_build_cli` replay tests fail with a replay miss:
/// `cargo nextest run -p arc-cli --lib --run-ignored only -E 'test(=build::tests::fixtures::regenerate_the_committed_build_fixtures)'`.
/// It runs the scripted one-function build of `tests/data/root.rs` as the binary does
/// (`execute`, so `build_env`), then records its requests and the scripted replies.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "regenerates committed fixtures: run by hand after a request change (see its doc)"]
async fn regenerate_the_committed_build_fixtures() {
    let replies = script(ROOT_RS, None);
    let (fake, _, result) = build_with(&build_args(false), &replies).await;
    result.unwrap_or_else(|e| panic!("the scripted build failed: {e}"));
    assert_eq!(
        fake.calls(),
        replies.len(),
        "every scripted reply is consumed"
    );
    let exchanges = fake
        .requests()
        .into_iter()
        .zip(replies.iter().map(|r| reply(r)))
        .collect();
    write_fixtures(&committed_dir(), exchanges).await.unwrap();
}

fn request(text: &str) -> MessagesRequest {
    MessagesRequest {
        model: "claude-opus-5-5".to_owned(),
        max_tokens: NonZeroU32::MIN,
        messages: vec![Message::user(text)],
        system: None,
        thinking: None,
        output_config: None,
        cache_control: None,
        fallbacks: None,
    }
}

/// A target holding one stale file, in a private temp dir.
fn stale_target(dir: &Path) -> PathBuf {
    let target = dir.join("fixtures");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("stale.json"), "{}").unwrap();
    target
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// The written directory replaces the target whole (the stale file is gone) and replays each
/// request's replies in order, a repeated request getting one per send.
#[tokio::test]
async fn the_writer_replaces_the_target_with_replayable_fixtures() {
    let dir = private_tempdir();
    let target = stale_target(dir.path());
    let exchanges = vec![
        (request("one"), reply("first")),
        (request("two"), reply("second")),
        (request("one"), reply("third")),
    ];
    write_fixtures(&target, exchanges).await.unwrap();
    assert_eq!(names(&target).len(), 2, "{:?}", names(&target));
    assert!(!target.join("stale.json").exists());
    let replay = ReplayTransport::new(&target);
    for (text, body) in [("one", "first"), ("two", "second"), ("one", "third")] {
        assert_eq!(replay.lookup(&request(text)).unwrap().body, reply(body));
    }
    assert_eq!(
        names(dir.path()),
        ["fixtures"],
        "no fresh directory left behind"
    );
}

/// A record error (here a reply the recorder refuses as a secret) fails the writer and leaves
/// the target as it was.
#[tokio::test]
async fn a_record_error_fails_the_writer() {
    let dir = private_tempdir();
    let target = stale_target(dir.path());
    let exchanges = vec![(request("one"), reply(&format!("leaked {SENTINEL}")))];
    let e = write_fixtures(&target, exchanges).await.unwrap_err();
    assert!(e.contains("secret detected"), "{e}");
    assert_eq!(names(&target), ["stale.json"]);
}

/// A fixture holding the temp dir, `HOME`, or an absolute-path prefix is refused, and the
/// target is left as it was.
#[tokio::test]
async fn a_machine_specific_value_is_refused() {
    let dir = private_tempdir();
    let target = stale_target(dir.path());
    let temp = std::env::temp_dir().display().to_string();
    let home = std::env::var("HOME").unwrap();
    for text in [
        format!("built in {temp}"),
        format!("built in {home}"),
        "see /Users/someone/x".to_owned(),
        "see /home/someone/x".to_owned(),
        "see /tmp/x".to_owned(),
    ] {
        let e = write_fixtures(&target, vec![(request(&text), reply("ok"))])
            .await
            .unwrap_err();
        assert!(
            e.contains("holds the machine-specific value"),
            "{text}: {e}"
        );
        assert_eq!(names(&target), ["stale.json"], "{text}");
    }
}

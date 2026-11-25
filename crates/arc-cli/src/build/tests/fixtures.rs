//! The committed replay fixtures of `arc build`'s one-function build (`tests/fixtures/build`),
//! which `e2e_build_cli` replays through the binary. The ignored generator below writes the LLM
//! fixtures through the recorder; the writer is tested on a tiny synthetic set (no guest build).
//! Their `embeddings/` records (D63 e) are written by `arc build --embedder gemma
//! --record-embeddings` with the real weights (`tests/regenerate_embeddings.rs`'s ignored
//! `b9_regenerate_with_real_weights`, which says how).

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

/// The committed LLM fixtures: every entry of [`committed_dir`] but the `embeddings/` records
/// (any other directory fails here).
fn committed_fixture_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(committed_dir()).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == embedder::EMBEDDINGS_DIR {
            assert!(entry.file_type().unwrap().is_dir());
            continue;
        }
        assert!(
            entry.file_type().unwrap().is_file(),
            "{}",
            entry.path().display()
        );
        files.push(entry.path());
    }
    files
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

/// Every string in `value` (object keys included), and inside each string that is itself a
/// JSON object or array (a reply body, a scripted reply's text), its strings too: so a value
/// is seen however many times it was escaped.
fn decoded_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            if let Ok(inner @ (Value::Object(_) | Value::Array(_))) = serde_json::from_str(s) {
                decoded_strings(&inner, out);
            }
            out.push(s.clone());
        }
        Value::Array(items) => items.iter().for_each(|v| decoded_strings(v, out)),
        Value::Object(map) => {
            for (k, v) in map {
                out.push(k.clone());
                decoded_strings(v, out);
            }
        }
        _ => {}
    }
}

/// Writes the replay fixtures of `exchanges` (each request with the raw reply body it got)
/// into `target`, replacing the directory as a whole: the recorder writes into a fresh sibling
/// directory, which replaces `target` only if every exchange was recorded and no decoded string
/// of any fixture holds one of `machine` ([`machine_values`]). The old directory is moved
/// aside first and put back if the new one cannot be moved in.
async fn write_fixtures(
    target: &Path,
    exchanges: Vec<(MessagesRequest, String)>,
    machine: &[String],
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
    for entry in std::fs::read_dir(fresh.path()).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let fixture: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let mut strings = Vec::new();
        decoded_strings(&fixture, &mut strings);
        let found = machine
            .iter()
            .find(|v| strings.iter().any(|s| s.contains(v.as_str())));
        if let Some(value) = found {
            return Err(format!(
                "{} holds the machine-specific value {value:?}",
                path.display()
            ));
        }
    }
    // Removed with the old directory in it when this returns.
    let backup = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
    let old = backup.path().join("old");
    let had_target = match std::fs::rename(target, &old) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.to_string()),
    };
    // `fresh` keeps owning its path until the rename succeeds, so a failure removes it.
    std::fs::rename(fresh.path(), target).map_err(|e| {
        if had_target {
            let _ = std::fs::rename(&old, target);
        }
        e.to_string()
    })
}

/// Regenerates the committed LLM fixtures after a request change (a prompt, a role default, the
/// guest source), which makes the `e2e_build_cli` replay tests fail with a replay miss:
/// `cargo nextest run -p arc-cli --lib --run-ignored only -E 'test(=build::tests::fixtures::regenerate_the_committed_build_fixtures)'`.
/// It runs the scripted one-function build of `tests/data/root.rs` as the binary does
/// (`execute`, so `build_env`, here with a test embedder: no committed request depends on the
/// vectors, the reuse list being empty), then records its requests and the scripted replies.
/// It replaces the whole directory, so the `embeddings/` records must then be regenerated too
/// (M5/05 B9): with the real weights, record into an empty directory and copy it in:
///
/// ```text
/// cargo build --release -p arc-cli
/// ARC_GEMMA_DIR=<repo>/models/embeddinggemma-300m target/release/arc build \
///   --query Q --transcript T --golden G --store <fresh dir> \
///   --replay crates/arc-cli/tests/fixtures/build --embedder gemma \
///   --record-embeddings <empty dir>
/// ```
///
/// with Q, T, G holding `e2e_build_cli`'s `QUERY`, `TRANSCRIPT` and `GOLDEN`; then replace
/// `tests/fixtures/build/embeddings` with `<empty dir>`. `b9_regenerate_with_real_weights` runs
/// exactly this and compares the result with the committed records.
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
    write_fixtures(&committed_dir(), exchanges, &machine_values())
        .await
        .unwrap();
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

/// B7 (M5/03, D61 h): every committed B Phase 1-4, J and T request carries its schema
/// (`output_config.format.type == "json_schema"`) and every reply it recorded is one bare JSON
/// object; B's Phase 5 request carries no format (D61 g). A stale fixture (an unformatted
/// request, a fenced reply) fails here before `e2e_build_cli` misses it.
#[test]
fn committed_fixtures_are_structured() {
    let mut seen = std::collections::BTreeMap::<&str, usize>::new();
    for path in committed_fixture_files() {
        let fixture: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let request = &fixture["request"];
        let system = request["system"][0]["text"].as_str().unwrap();
        let format = &request["output_config"]["format"];
        let role = match system.split_whitespace().nth(2) {
            Some("B,") if system.contains("Phase 5, implementation") => "B5",
            Some("B,") => "B,",
            Some("J,") => "J,",
            Some("T,") => "T,",
            other => panic!("{}: unknown role {other:?}", path.display()),
        };
        *seen.entry(role).or_default() += 1;
        if role == "B5" {
            assert!(
                format.is_null(),
                "{}: Phase 5 sends no format",
                path.display()
            );
            continue;
        }
        assert_eq!(format["type"], "json_schema", "{}", path.display());
        assert!(format["schema"].is_object(), "{}", path.display());
        for response in fixture["responses"].as_array().unwrap() {
            let body: Value = serde_json::from_str(response["body"].as_str().unwrap()).unwrap();
            let texts: Vec<&str> = (body["content"].as_array().unwrap().iter())
                .filter(|b| b["type"] == "text")
                .map(|b| b["text"].as_str().unwrap())
                .collect();
            let [text] = texts[..] else {
                panic!("{}: {} text blocks", path.display(), texts.len());
            };
            assert!(text.trim().starts_with('{'), "{}: {text}", path.display());
            let object: serde_json::Map<String, Value> = serde_json::from_str(text).unwrap();
            // Its members are exactly the schema's (all required, D61 b): an old T reply
            // `{"parameters": {..}}` fails here.
            let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
            let mut required: Vec<&str> = (format["schema"]["required"].as_array().unwrap())
                .iter()
                .map(|k| k.as_str().unwrap())
                .collect();
            keys.sort_unstable();
            required.sort_unstable();
            assert_eq!(keys, required, "{}", path.display());
        }
    }
    // Phases 1-4, J, three T rounds, Phase 5.
    let want = [("B,", 4), ("B5", 1), ("J,", 1), ("T,", 3)];
    assert_eq!(seen, want.into_iter().collect());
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
    write_fixtures(&target, exchanges, &machine_values())
        .await
        .unwrap();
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
    let e = write_fixtures(&target, exchanges, &machine_values())
        .await
        .unwrap_err();
    assert!(e.contains("secret detected"), "{e}");
    assert_eq!(names(&target), ["stale.json"]);
}

/// A missing target is created.
#[tokio::test]
async fn the_writer_creates_a_missing_target() {
    let dir = private_tempdir();
    let target = dir.path().join("absent");
    let exchanges = vec![(request("one"), reply("first"))];
    write_fixtures(&target, exchanges, &machine_values())
        .await
        .unwrap();
    assert_eq!(names(&target).len(), 1);
}

/// A machine value is refused wherever it sits, however it is escaped: in a request, in a
/// reply body, and in the JSON a scripted reply's text holds (here a value with a `"`, which
/// JSON escapes once per level); the target is left as it was.
#[tokio::test]
async fn a_machine_specific_value_is_refused() {
    let dir = private_tempdir();
    let target = stale_target(dir.path());
    let quoted = r#"/opt/arc"ci"#.to_owned();
    let nested = json!({ "source": format!("built in {quoted}/x") }).to_string();
    let rows = [
        (request(&format!("built in {quoted}/x")), reply("ok")),
        (request("one"), reply(&format!("built in {quoted}/x"))),
        (request("one"), reply(&nested)),
    ];
    let machine = [quoted];
    for (request, body) in rows {
        let written = write_fixtures(&target, vec![(request, body.clone())], &machine).await;
        let e = written.expect_err(&body);
        assert!(
            e.contains("holds the machine-specific value"),
            "{body}: {e}"
        );
        assert_eq!(names(&target), ["stale.json"], "{body}");
    }
    for prefix in MACHINE_PREFIXES {
        let text = format!("see {prefix}x");
        let e = write_fixtures(
            &target,
            vec![(request(&text), reply("ok"))],
            &machine_values(),
        )
        .await
        .expect_err(&text);
        assert!(e.contains(&format!("{prefix:?}")), "{text}: {e}");
        assert_eq!(names(&target), ["stale.json"], "{text}");
    }
}

/// Each machine value is listed on its own, not only through a prefix that covers it on this
/// machine. `HOME` and `CARGO_HOME` count only when set and not `/`.
#[test]
fn every_machine_value_is_listed() {
    let values = machine_values();
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let mut expected = vec![
        workspace.display().to_string(),
        std::env::temp_dir().display().to_string(),
    ];
    for var in ["HOME", "CARGO_HOME"] {
        expected.extend(std::env::var(var).ok().filter(|v| v.len() > 1));
    }
    expected.extend(MACHINE_PREFIXES.map(str::to_owned));
    for value in expected {
        assert!(values.contains(&value), "{value:?} not in {values:?}");
    }
}

/// The replayed build compiles the source recorded in the committed Phase 5 reply, so that
/// source must be `tests/data/root.rs` byte for byte: an edit to `root.rs` fails here until the
/// fixtures are regenerated.
#[test]
fn the_committed_source_reply_is_root_rs() {
    let mut sources = Vec::new();
    for path in committed_fixture_files() {
        let text = std::fs::read_to_string(path).unwrap();
        let fixture: Value = serde_json::from_str(&text).unwrap();
        for response in fixture["responses"].as_array().unwrap() {
            let body: Value = serde_json::from_str(response["body"].as_str().unwrap()).unwrap();
            let reply = body["content"][0]["text"].as_str().unwrap();
            if let Ok(reply) = serde_json::from_str::<Value>(reply)
                && let Some(source) = reply.get("source")
            {
                sources.push(source.as_str().unwrap().to_owned());
            }
        }
    }
    assert_eq!(sources, [ROOT_RS]);
}

/// The required prefixes are the spec list, not whatever the constant holds; a value in an
/// object key (a scripted reply's parameter name) is refused too.
#[tokio::test]
async fn spec_prefixes_and_keys_are_refused() {
    assert_eq!(
        MACHINE_PREFIXES,
        ["/Users/", "/home/", "/private/", "/tmp/", "/var/"]
    );
    let dir = private_tempdir();
    let target = stale_target(dir.path());
    let quoted = r#"/opt/arc"ci"#.to_owned();
    let keyed = json!({ "parameters": { format!("built in {quoted}/x"): 1 } }).to_string();
    let e = write_fixtures(&target, vec![(request("one"), reply(&keyed))], &[quoted])
        .await
        .expect_err(&keyed);
    assert!(e.contains("holds the machine-specific value"), "{e}");
}

/// B1 (D63 e): the committed `embeddings/` records belong to one profile, the pinned 768-d
/// one (its marker), and hold only records, each within the record cap; the texts every
/// replayed build embeds (registration of the root and its entry points) replay from them.
#[test]
fn committed_embeddings_are_one_profile() {
    use arc_embed::{
        EmbeddingProfile, PROFILE_MARKER, RECORD_MAX_BYTES, RecordedEmbedder, record_file_name,
    };
    let dir = committed_dir().join(embedder::EMBEDDINGS_DIR);
    let profile = EmbeddingProfile::pinned_gemma(EMBEDDING_DIM).unwrap();
    let marker = std::fs::read_to_string(dir.join(PROFILE_MARKER)).unwrap();
    assert_eq!(marker, format!("{}\n", profile.id()));
    let mut records = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if name == PROFILE_MARKER {
            continue;
        }
        let stem = name
            .strip_suffix(".json")
            .unwrap_or_else(|| panic!("{name}"));
        assert!(
            stem.len() == 64
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "{name}"
        );
        let meta = entry.metadata().unwrap();
        assert!(meta.is_file() && meta.len() <= RECORD_MAX_BYTES, "{name}");
        records.push(name);
    }
    for text in [ROOT, TEMPLATE, QUERY] {
        assert!(records.contains(&record_file_name(text)), "{text}");
    }
    let replay = RecordedEmbedder::open(&dir, &profile).unwrap();
    let vectors = replay.embed(&[ROOT, TEMPLATE, QUERY]).unwrap();
    assert_eq!(vectors.len(), 3);
    assert!(vectors.iter().all(|v| v.dim() == EMBEDDING_DIM));
}

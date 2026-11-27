//! M5/05 B9 (D63 e, f): regenerating the committed embedding records of `arc build`'s replay
//! fixtures (`tests/fixtures/build/embeddings/`) with the real weights. Not an `e2e*` binary, so
//! no gate level selects its ignored test (`gate live` runs the ignored tests of `e2e*` binaries
//! only); it is run by hand (filtered: the binary's other ignored tests write the serve
//! fixtures, M5/08g G4, see them below):
//!
//! ```text
//! ARC_GEMMA_DIR=<repo>/models/embeddinggemma-300m \
//!   cargo test --release -p arc-cli --test regenerate_embeddings -- --ignored --nocapture \
//!   b9_regenerate_with_real_weights
//! ```
//!
//! It runs the complete offline command (the three input files, a fresh store, `--replay
//! <committed fixtures> --embedder gemma --record-embeddings <empty dir>`), prints where it
//! kept the new records (copy that directory over `tests/fixtures/build/embeddings` to
//! regenerate), and compares them with the committed ones: the same files and profile marker,
//! each vector within cosine 0.9999 (bit equality is not required across machines). No API
//! call: the LLM side is replayed.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic)]
// Without the real embedder only the refusing stub below is compiled.
#![cfg_attr(
    not(all(
        feature = "gemma",
        not(all(target_arch = "aarch64", target_os = "linux"))
    )),
    allow(unused)
)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use arc_embed::PROFILE_MARKER;

const QUERY: &str = "Maya picks 24 apples in the morning and 0.5 times as many in the \
                     afternoon. How many apples does she pick in total?";
const TRANSCRIPT: &str = "In the afternoon she picks 24 * 0.5 = 12 apples. In total she picks \
                          24 + 12 = 36 apples. The answer is 36.";
const GOLDEN: &str = "36";

fn real_var(name: &str, default: &str) -> PathBuf {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map_or_else(
            || PathBuf::from(std::env::var_os("HOME").unwrap()).join(default),
            PathBuf::from,
        )
}

/// The vector of a record file (D63 e: the hex of its little-endian f32 bytes).
fn record_vector(path: &Path) -> Vec<f32> {
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let bytes = hex::decode(record["vector"].as_str().unwrap()).unwrap();
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// B9 (see the module docs). Fails when this `arc` has no real embedder or the weights are not
/// there: it never passes without having regenerated anything.
#[cfg(not(all(
    feature = "gemma",
    not(all(target_arch = "aarch64", target_os = "linux"))
)))]
#[test]
#[ignore = "real weights (1.2 GB, local only): regenerates and compares the committed records"]
fn b9_regenerate_with_real_weights() {
    panic!("this arc has no real embedder (the `gemma` feature, not on aarch64 Linux)");
}

/// B9 with the real embedder.
#[cfg(all(
    feature = "gemma",
    not(all(target_arch = "aarch64", target_os = "linux"))
))]
#[test]
#[ignore = "real weights (1.2 GB, local only): regenerates and compares the committed records"]
fn b9_regenerate_with_real_weights() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let weights = std::env::var_os("ARC_GEMMA_DIR").map_or_else(
        || manifest.join("../../models/embeddinggemma-300m"),
        PathBuf::from,
    );
    // Absolute before it reaches the child, which runs in another directory.
    let weights = std::path::absolute(&weights).unwrap();
    assert!(
        weights.is_dir(),
        "no weights at {} (set ARC_GEMMA_DIR or run scripts/fetch-model.sh)",
        weights.display()
    );
    let fixtures = manifest.join("tests/fixtures/build");
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    let sandbox = builder.tempdir().unwrap();
    let (home, files) = (sandbox.path().join("home"), sandbox.path().join("files"));
    for dir in [&home, &files] {
        std::fs::create_dir(dir).unwrap();
    }
    for (name, text) in [
        ("query", QUERY),
        ("transcript", TRANSCRIPT),
        ("golden", GOLDEN),
    ] {
        std::fs::write(files.join(name), text).unwrap();
    }
    let (records, store) = (files.join("records"), files.join("store"));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_arc"));
    cmd.env_clear()
        .current_dir(&files)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("CARGO_HOME", real_var("CARGO_HOME", ".cargo"))
        .env("RUSTUP_HOME", real_var("RUSTUP_HOME", ".rustup"))
        .env("ARC_GEMMA_DIR", &weights)
        .stdin(Stdio::null())
        .arg("build");
    for name in ["query", "transcript", "golden"] {
        cmd.arg(format!("--{name}")).arg(files.join(name));
    }
    cmd.arg("--store")
        .arg(&store)
        .arg("--replay")
        .arg(&fixtures)
        .args(["--embedder", "gemma", "--record-embeddings"])
        .arg(&records);
    let start = Instant::now();
    let output = cmd.output().unwrap();
    let wall = start.elapsed();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    eprintln!("b9: wall time {:.2} s; {stderr}", wall.as_secs_f64());
    // Kept for copying (also when they differ from the committed ones): the sandbox is removed
    // when the test ends.
    let keep = std::env::temp_dir().join(format!("arc-b9-records-{}", std::process::id()));
    std::fs::rename(&records, &keep).unwrap();
    eprintln!("b9: records in {}", keep.display());

    let committed = fixtures.join("embeddings");
    assert_eq!(names(&keep), names(&committed));
    assert_eq!(
        std::fs::read(keep.join(PROFILE_MARKER)).unwrap(),
        std::fs::read(committed.join(PROFILE_MARKER)).unwrap()
    );
    for name in names(&keep) {
        if name == PROFILE_MARKER {
            continue;
        }
        let fresh = record_vector(&keep.join(&name));
        let old = record_vector(&committed.join(&name));
        let cosine = arc_embed::cosine_similarity(&fresh, &old).unwrap();
        assert!(cosine >= 0.9999, "{name}: cosine {cosine}");
    }
}

// ---- G4 (M5/08g): the serve fixtures (`tests/fixtures/serve`) ----

#[path = "support/serve.rs"]
mod serve_support;

use serve_support::{CASES, Sandbox, serve_fixtures};

/// G4's vectors without the real embedder: refuses (never passes without regenerating).
#[cfg(not(all(
    feature = "gemma",
    not(all(target_arch = "aarch64", target_os = "linux"))
)))]
#[test]
#[ignore = "real weights (1.2 GB, local only): records the serve questions' vectors"]
fn g4_record_serve_question_vectors() {
    panic!("this arc has no real embedder (the `gemma` feature, not on aarch64 Linux)");
}

/// G4 (M5/08g): the serve fixtures' `embeddings/` are the build's committed records plus one
/// per serve question, embedded here with the real weights (the serve embeds only the
/// question; the keys and the guest's texts are the build's). Run by hand (free, local):
///
/// ```text
/// ARC_GEMMA_DIR=<repo>/models/embeddinggemma-300m cargo test --release -p arc-cli \
///   --test regenerate_embeddings -- --ignored --nocapture g4_record_serve_question_vectors
/// ```
///
/// It prints each question's cosine to the two entry keys (the template and the seed query;
/// IS1 takes the best) and where it kept the records: copy that directory over
/// `tests/fixtures/serve/embeddings`, and keep the committed calibration's `min_score` between
/// the unrelated question's score and the lowest of the others. Records already committed are
/// compared (cosine 0.9999).
#[cfg(all(
    feature = "gemma",
    not(all(target_arch = "aarch64", target_os = "linux"))
))]
#[test]
#[ignore = "real weights (1.2 GB, local only): records the serve questions' vectors"]
fn g4_record_serve_question_vectors() {
    use arc_embed::{
        Embedder as _, EmbeddingProfile, GemmaConfig, GemmaEmbedder, RecordedEmbedder,
        RecordingEmbedder, record_file_name,
    };
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let weights = std::env::var_os("ARC_GEMMA_DIR").map_or_else(
        || manifest.join("../../models/embeddinggemma-300m"),
        PathBuf::from,
    );
    let weights = std::path::absolute(&weights).unwrap();
    assert!(weights.is_dir(), "no weights at {}", weights.display());
    let keep = std::env::temp_dir().join(format!("arc-g4-records-{}", std::process::id()));
    std::fs::create_dir(&keep).unwrap();
    let build = serve_support::build_fixtures().join("embeddings");
    for name in names(&build) {
        std::fs::copy(build.join(&name), keep.join(&name)).unwrap();
    }
    let model = GemmaEmbedder::from_dir(&weights, GemmaConfig::pinned().unwrap()).unwrap();
    let recorder = RecordingEmbedder::gemma(&model, &keep).unwrap();
    let questions: Vec<&str> = CASES.iter().map(|c| c.question).collect();
    recorder.embed(&questions).unwrap();
    drop(recorder);
    let profile = EmbeddingProfile::pinned_gemma(arc_embed::EMBEDDING_DIM).unwrap();
    let replay = RecordedEmbedder::open(&keep, &profile).unwrap();
    let keys = replay
        .embed(&[serve_support::TEMPLATE, serve_support::QUERY])
        .unwrap();
    for case in CASES {
        let v = replay.embed(&[case.question]).unwrap().remove(0);
        let scores: Vec<f32> = keys
            .iter()
            .map(|k| arc_embed::cosine_similarity(v.as_slice(), k.as_slice()).unwrap())
            .collect();
        eprintln!(
            "g4: {}: template {:.4}, seed {:.4}",
            case.name, scores[0], scores[1]
        );
    }
    eprintln!(
        "g4: records in {} (profile {})",
        keep.display(),
        profile.id()
    );
    let committed = serve_fixtures().join("embeddings");
    if committed.is_dir() {
        for name in names(&committed) {
            if name == PROFILE_MARKER {
                continue;
            }
            let cosine = arc_embed::cosine_similarity(
                &record_vector(&keep.join(&name)),
                &record_vector(&committed.join(&name)),
            )
            .unwrap();
            assert!(cosine >= 0.9999, "{name}: cosine {cosine}");
        }
        for case in CASES {
            let name = record_file_name(case.question);
            assert!(
                committed.join(&name).is_file(),
                "{}: no committed record",
                case.name
            );
        }
    }
}

/// The recorder needs a non-empty secret to refuse; no request or reply carries this one.
const SENTINEL: &str = "arc-cli-fixture-sentinel-not-a-key";

/// G4 (M5/08g): writes the serve's LLM fixtures (`tests/fixtures/serve/*.json`; its
/// `embeddings/` stay) after a request change, which makes `e2e_serve_cli` fail with a replay
/// miss. Free: it builds the seed cache with `arc build --replay` under a private `HOME`, opens
/// a session on it in process with a scripted client and the committed vectors and
/// calibration, serves each question with its scripted replies (asserting each is used: the
/// calls per question are what `e2e_serve_cli` then counts), and records every request with
/// its reply through the recorder:
///
/// ```text
/// cargo test -p arc-cli --test regenerate_embeddings -- --ignored --nocapture \
///   g4_write_serve_llm_fixtures
/// ```
#[test]
#[ignore = "regenerates committed fixtures: run by hand after a request change (see its doc)"]
fn g4_write_serve_llm_fixtures() {
    use arc_build::{BuilderConfig, CacheStore, EmbedderIdentity, StoreKey};
    use arc_embed::{EmbeddingProfile, RecordedEmbedder};
    use arc_llm::{FakeTransport, LlmClient, RecordingTransport, RoleConfigs, Transport as _};
    use arc_serve::{Calibration, ServeEnv, ServeSession};
    use std::sync::Arc;

    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    let profile = EmbeddingProfile::pinned_gemma(arc_embed::EMBEDDING_DIM).unwrap();
    let embedder =
        Arc::new(RecordedEmbedder::open(serve_fixtures().join("embeddings"), &profile).unwrap());
    let calibration = Calibration::parse(
        &std::fs::read(serve_support::calibration()).unwrap(),
        profile.id().as_str(),
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut exchanges = Vec::new();
    for case in CASES {
        let fake = Arc::new(FakeTransport::new());
        for reply in case.replies {
            fake.push_raw(reply.body());
        }
        let roles = RoleConfigs::resolve(|_: &str| None).unwrap();
        let env = ServeEnv {
            client: Arc::new(LlmClient::fake(roles, Arc::clone(&fake))),
            embedder: embedder.clone(),
            embedder_identity: EmbedderIdentity::of(&profile),
            host: arc_host::HostConfig::default(),
            context: arc_core::ContextConfig::default(),
            config: BuilderConfig::default(),
            calibration: calibration.clone(),
            max_serve_cost: arc_serve::MaxServeCost::default(),
            log: None,
            record_fixtures: false,
        };
        let key = StoreKey::at(&sandbox.key_path()).unwrap();
        let serving = runtime.block_on(async {
            let session = ServeSession::open(CacheStore::new(&store, key), env, |_: &str| None)
                .await
                .unwrap_or_else(|e| panic!("open: {e}"));
            session.serve(case.question).await
        });
        let served = serving
            .result
            .unwrap_or_else(|e| panic!("{}: {e}", case.name));
        eprintln!(
            "g4: {}: scores {:?}; {:?}",
            case.name, serving.trace.scores, served.outcome
        );
        assert_eq!(
            fake.calls(),
            case.replies.len(),
            "{}: every scripted reply is used",
            case.name
        );
        exchanges.extend(
            fake.requests()
                .into_iter()
                .zip(case.replies.iter().map(|r| r.body())),
        );
    }
    // Recorded into a fresh directory, then the old LLM fixtures are replaced.
    let fresh = tempfile::tempdir().unwrap();
    let inner = FakeTransport::new();
    for (_, body) in &exchanges {
        inner.push_raw(body.clone());
    }
    let recorder = RecordingTransport::new(
        inner,
        fresh.path(),
        vec![secrecy::SecretString::from(SENTINEL)],
    )
    .unwrap();
    runtime.block_on(async {
        for (request, _) in &exchanges {
            recorder.send(request).await.unwrap();
        }
    });
    let errors = recorder.take_record_errors();
    assert!(errors.is_empty(), "not recorded: {errors:?}");
    let target = serve_fixtures();
    for name in names(&target) {
        if Path::new(&name).extension().is_some_and(|e| e == "json") {
            std::fs::remove_file(target.join(name)).unwrap();
        }
    }
    for name in names(fresh.path()) {
        let text = std::fs::read_to_string(fresh.path().join(&name)).unwrap();
        for machine in ["/Users/", "/home/", "/private/", "/tmp/", "/var/"] {
            assert!(!text.contains(machine), "{name} holds {machine}");
        }
        std::fs::write(target.join(&name), text).unwrap();
    }
}

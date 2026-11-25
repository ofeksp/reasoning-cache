//! M5/05 B9 (D63 e, f): regenerating the committed embedding records of `arc build`'s replay
//! fixtures (`tests/fixtures/build/embeddings/`) with the real weights. Not an `e2e*` binary, so
//! no gate level selects its ignored test (`gate live` runs the ignored tests of `e2e*` binaries
//! only); it is run by hand:
//!
//! ```text
//! ARC_GEMMA_DIR=<repo>/models/embeddinggemma-300m \
//!   cargo test --release -p arc-cli --test regenerate_embeddings -- --ignored --nocapture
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

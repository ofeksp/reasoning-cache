use super::*;
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::Duration;

use candle_core::DType;
use serde_json::json;
use tempfile::TempDir;

use crate::embedder::ModelFileProblem;
use tiny::Spec;

/// SHA-256 of the bytes `abc` (FIPS 180-2 test vector).
const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

/// A fresh, private (0700 on Unix), unpredictably named directory, removed on drop.
pub(super) fn temp_dir() -> TempDir {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir().unwrap()
}

#[cfg(unix)]
#[test]
fn temp_dirs_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = temp_dir();
    let mode = std::fs::metadata(tmp.path()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "{mode:o}");
}

/// The full message chain of an error (the display of `Backend` is fixed).
pub(super) fn chain(e: &EmbedError) -> String {
    let mut out = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        out.push_str(": ");
        out.push_str(&s.to_string());
        src = s.source();
    }
    out
}

/// A tiny model directory and the config that pins its files.
struct TinyDir {
    tmp: TempDir,
    config: GemmaConfig,
}

impl TinyDir {
    fn path(&self) -> &Path {
        self.tmp.path()
    }

    fn load(&self) -> Result<GemmaEmbedder, EmbedError> {
        load_within_timeout(self.path(), self.config.clone())
    }

    /// Replaces `name` with `bytes` and re-pins it (so only the content is under test).
    fn replace(&mut self, name: &str, bytes: &[u8]) {
        std::fs::write(self.path().join(name), bytes).unwrap();
        self.config = self
            .config
            .clone()
            .with_sha256(name, &load::sha256_hex(bytes))
            .unwrap();
    }
}

/// The tiny model of `spec`, with `edit` applied to its files before they are written.
fn tiny_dir_with(spec: &Spec, edit: impl FnOnce(&mut BTreeMap<&'static str, Vec<u8>>)) -> TinyDir {
    let tmp = temp_dir();
    let mut files = tiny::files(spec);
    edit(&mut files);
    let config = tiny::write(tmp.path(), &files);
    TinyDir { tmp, config }
}

fn tiny_dir() -> TinyDir {
    tiny_dir_with(&Spec::default(), |_| {})
}

/// Runs `from_dir` on another thread, so a call that blocks (e.g. opening a FIFO) fails the
/// test instead of hanging it.
fn load_within_timeout(dir: &Path, config: GemmaConfig) -> Result<GemmaEmbedder, EmbedError> {
    let (tx, rx) = mpsc::channel();
    let dir = dir.to_owned();
    std::thread::spawn(move || {
        let _ = tx.send(GemmaEmbedder::from_dir(dir, config));
    });
    rx.recv_timeout(Duration::from_secs(60))
        .expect("from_dir blocked")
}

/// The file and problem of an [`EmbedError::ModelFile`].
fn file_problem(result: Result<GemmaEmbedder, EmbedError>) -> (String, ModelFileProblem) {
    match result {
        Err(EmbedError::ModelFile { file, problem }) => (file, problem),
        Err(e) => panic!("expected a ModelFile error, got {}", chain(&e)),
        Ok(_) => panic!("expected a ModelFile error, got a model"),
    }
}

/// The file and reason of an [`EmbedError::UnsupportedModel`].
fn unsupported(result: Result<GemmaEmbedder, EmbedError>) -> (String, String) {
    match result {
        Err(EmbedError::UnsupportedModel { file, reason }) => (file, reason),
        Err(e) => panic!("expected an UnsupportedModel error, got {}", chain(&e)),
        Ok(_) => panic!("expected an UnsupportedModel error, got a model"),
    }
}

fn cosine(a: &Embedding, b: &Embedding) -> f32 {
    a.dot(b).unwrap()
}

fn mkfifo(path: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}

// ---- A3, A4: loading ----

#[test]
fn tiny_model_loads_and_embeds() {
    let dir = tiny_dir();
    let e = dir.load().unwrap();
    assert_eq!(e.dim(), 768);
    assert_eq!(e.max_tokens(), Spec::default().max_positions);
    let out = e.embed(&["a b ab", "b a", ""]).unwrap();
    assert_eq!(out.len(), 3);
    for v in &out {
        assert_eq!(v.dim(), 768);
        let norm: f32 = v.as_slice().iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "{norm}");
    }
    assert!(
        cosine(&out[0], &out[1]) < 0.9999,
        "different texts embed differently"
    );
    assert_eq!(e.embed(&[]).unwrap(), Vec::<Embedding>::new());
}

#[test]
fn every_model_file_needs_a_pin() {
    let dir = tiny_dir();
    for name in MODEL_FILES {
        let mut pins = dir.config.sha256().clone();
        pins.remove(name);
        let config = pins.iter().fold(GemmaConfig::default(), |c, (f, h)| {
            c.with_sha256(f, h).unwrap()
        });
        assert_eq!(
            file_problem(load_within_timeout(dir.path(), config.clone())),
            (name.to_owned(), ModelFileProblem::MissingPin),
        );
        // Checked first, before the directory is even looked at.
        assert_eq!(
            file_problem(load_within_timeout(&dir.path().join("absent"), config)),
            (name.to_owned(), ModelFileProblem::MissingPin),
        );
    }
}

#[test]
fn a_digest_mismatch_names_the_file() {
    let dir = tiny_dir();
    for name in MODEL_FILES {
        let config = dir.config.clone().with_sha256(name, ABC_SHA256).unwrap();
        let (file, problem) = file_problem(load_within_timeout(dir.path(), config));
        assert_eq!(file, name);
        assert!(
            matches!(&problem, ModelFileProblem::DigestMismatch { expected, got }
                if expected == ABC_SHA256 && *got == dir.config.sha256()[name]),
            "{problem:?}"
        );
    }
}

#[test]
fn a_missing_model_file_is_refused() {
    for name in MODEL_FILES {
        let dir = tiny_dir();
        std::fs::remove_file(dir.path().join(name)).unwrap();
        assert_eq!(
            file_problem(dir.load()),
            (name.to_owned(), ModelFileProblem::Missing)
        );
    }
    let tmp = temp_dir();
    let missing = tmp.path().join("does-not-exist");
    let err = GemmaEmbedder::from_dir(&missing, tiny_dir().config).unwrap_err();
    assert!(chain(&err).contains("not found"), "{}", chain(&err));
    assert!(!missing.exists(), "nothing is created");
}

#[test]
fn other_entries_in_the_directory_are_refused() {
    // An unpinned regular file.
    let dir = tiny_dir();
    std::fs::write(dir.path().join("notes.txt"), b"abc").unwrap();
    assert_eq!(
        file_problem(dir.load()),
        ("notes.txt".to_owned(), ModelFileProblem::Unpinned)
    );
    // A pinned file the backend does not read.
    let config = dir
        .config
        .clone()
        .with_sha256("notes.txt", ABC_SHA256)
        .unwrap();
    assert_eq!(
        file_problem(load_within_timeout(dir.path(), config)),
        ("notes.txt".to_owned(), ModelFileProblem::UnexpectedEntry)
    );
    // A subdirectory (like the repo's `2_Dense/`).
    let dir = tiny_dir();
    std::fs::create_dir(dir.path().join("2_Dense")).unwrap();
    assert_eq!(
        file_problem(dir.load()),
        ("2_Dense".to_owned(), ModelFileProblem::UnexpectedEntry)
    );
    // A download in progress is ignored, but only as a regular file.
    let dir = tiny_dir();
    std::fs::write(dir.path().join("model.safetensors.part"), b"partial").unwrap();
    assert!(dir.load().is_ok());
    std::fs::create_dir(dir.path().join("x.part")).unwrap();
    assert_eq!(
        file_problem(dir.load()),
        ("x.part".to_owned(), ModelFileProblem::UnexpectedEntry)
    );
}

#[cfg(unix)]
#[test]
fn symlinks_are_refused() {
    // A model file that is a symlink to a file with the right bytes.
    let dir = tiny_dir();
    let outside = temp_dir();
    let real = outside.path().join("real.json");
    std::fs::rename(dir.path().join(POOLING_FILE), &real).unwrap();
    std::os::unix::fs::symlink(&real, dir.path().join(POOLING_FILE)).unwrap();
    assert_eq!(
        file_problem(dir.load()),
        (POOLING_FILE.to_owned(), ModelFileProblem::Symlink)
    );
    // A symlink under another name (even to a directory) is an unexpected entry.
    let dir = tiny_dir();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    assert_eq!(
        file_problem(dir.load()),
        ("link".to_owned(), ModelFileProblem::UnexpectedEntry)
    );
}

#[test]
fn a_model_file_that_is_a_directory_is_refused() {
    let dir = tiny_dir();
    std::fs::remove_file(dir.path().join(TOKENIZER_FILE)).unwrap();
    std::fs::create_dir(dir.path().join(TOKENIZER_FILE)).unwrap();
    assert_eq!(
        file_problem(dir.load()),
        (TOKENIZER_FILE.to_owned(), ModelFileProblem::NotRegular)
    );
}

/// A FIFO under a model file's name: a blocking open would hang forever; the non-blocking open
/// returns and the handle check refuses it (M2-triage m4). A FIFO under another name is an
/// unexpected entry.
#[cfg(unix)]
#[test]
fn a_fifo_is_refused_without_blocking() {
    let dir = tiny_dir();
    std::fs::remove_file(dir.path().join(WEIGHTS_FILE)).unwrap();
    mkfifo(&dir.path().join(WEIGHTS_FILE));
    assert_eq!(
        file_problem(dir.load()),
        (WEIGHTS_FILE.to_owned(), ModelFileProblem::NotRegular)
    );
    let dir = tiny_dir();
    mkfifo(&dir.path().join("pipe"));
    assert_eq!(
        file_problem(dir.load()),
        ("pipe".to_owned(), ModelFileProblem::UnexpectedEntry)
    );
}

#[test]
fn a_file_over_max_file_bytes_is_refused() {
    let dir = tiny_dir();
    let tokenizer_len = u64::try_from(tiny::GEMMA_LIKE.len()).unwrap();
    let biggest = MODEL_FILES
        .iter()
        .map(|f| std::fs::metadata(dir.path().join(f)).unwrap().len())
        .max()
        .unwrap();
    let config = GemmaConfig {
        max_file_bytes: biggest - 1,
        ..dir.config.clone()
    };
    let (file, problem) = file_problem(load_within_timeout(dir.path(), config));
    assert!(
        matches!(problem, ModelFileProblem::TooLarge { size, max } if size == biggest && max == biggest - 1),
        "{file}: {problem:?}"
    );
    assert!(tokenizer_len < biggest);
    // Exactly at the cap loads.
    let config = GemmaConfig {
        max_file_bytes: biggest,
        ..dir.config.clone()
    };
    assert!(load_within_timeout(dir.path(), config).is_ok());
    assert_eq!(GemmaConfig::default().max_file_bytes, 2 << 30);
}

/// File checks come before any parsing (A3, A4): a config that would be refused as unsupported
/// is never read when another file fails its check.
#[test]
fn file_checks_come_before_parsing() {
    let mut dir = tiny_dir();
    dir.replace(CONFIG_FILE, b"not json");
    assert_eq!(unsupported(dir.load()).0, CONFIG_FILE);
    std::fs::write(dir.path().join("extra"), b"x").unwrap();
    assert_eq!(
        file_problem(dir.load()),
        ("extra".to_owned(), ModelFileProblem::Unpinned)
    );
    std::fs::remove_file(dir.path().join("extra")).unwrap();
    let config = dir
        .config
        .clone()
        .with_sha256(WEIGHTS_FILE, ABC_SHA256)
        .unwrap();
    assert_eq!(
        file_problem(load_within_timeout(dir.path(), config)).0,
        WEIGHTS_FILE
    );
}

// ---- A6: checksum file ----

#[test]
fn checksum_file_is_capped() {
    let tmp = temp_dir();
    let sums = tmp.path().join("model.sha256");
    let line = format!("# {ABC_SHA256}  {TOKENIZER_FILE}\n");
    let mut text = format!("{ABC_SHA256}  {TOKENIZER_FILE}\n");
    while u64::try_from(text.len() + line.len()).unwrap() <= CHECKSUM_FILE_MAX_BYTES {
        text.push_str(&line);
    }
    std::fs::write(&sums, &text).unwrap();
    assert!(GemmaConfig::default().with_checksum_file(&sums).is_ok());
    text.push_str(&line);
    std::fs::write(&sums, &text).unwrap();
    let err = GemmaConfig::default()
        .with_checksum_file(&sums)
        .unwrap_err();
    assert!(
        matches!(&err, EmbedError::ModelFile { problem: ModelFileProblem::TooLarge { max, .. }, .. }
            if *max == CHECKSUM_FILE_MAX_BYTES),
        "{}",
        chain(&err)
    );
    assert_eq!(CHECKSUM_FILE_MAX_BYTES, 1 << 20);
}

#[cfg(unix)]
#[test]
fn checksum_file_fifo_is_refused_without_blocking() {
    let tmp = temp_dir();
    let fifo = tmp.path().join("sums");
    mkfifo(&fifo);
    let (tx, rx) = mpsc::channel();
    let path = fifo.clone();
    std::thread::spawn(move || {
        let _ = tx.send(GemmaConfig::default().with_checksum_file(path).map(|_| ()));
    });
    let err = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("with_checksum_file blocked")
        .unwrap_err();
    assert!(
        matches!(
            &err,
            EmbedError::ModelFile {
                problem: ModelFileProblem::NotRegular,
                ..
            }
        ),
        "{}",
        chain(&err)
    );
    assert!(
        GemmaConfig::default()
            .with_checksum_file(tmp.path())
            .is_err()
    );
}

#[test]
fn checksum_names_and_digests_are_validated() {
    for name in ["..", ".", "", "a/b", "..\\x", "/abs", "x/", "C:\\x"] {
        assert!(
            GemmaConfig::default()
                .with_sha256(name, ABC_SHA256)
                .is_err(),
            "{name:?}"
        );
    }
    for hex in [
        &"z".repeat(64),
        &ABC_SHA256[1..],
        "PLACEHOLDER_SHA256_FILL_IN",
    ] {
        assert!(
            GemmaConfig::default()
                .with_sha256(WEIGHTS_FILE, hex)
                .is_err(),
            "{hex}"
        );
    }
    let c = GemmaConfig::default()
        .with_sha256(WEIGHTS_FILE, &ABC_SHA256.to_uppercase())
        .unwrap();
    assert_eq!(c.sha256()[WEIGHTS_FILE], ABC_SHA256);
}

#[test]
fn checksum_file_parses_and_rejects_bad_lines() {
    let tmp = temp_dir();
    let sums = tmp.path().join("model.sha256");
    let upper = ABC_SHA256.to_uppercase();
    std::fs::write(
        &sums,
        format!("# comment\r\n\r\n{upper}  {WEIGHTS_FILE}\r\n{ABC_SHA256} *{TOKENIZER_FILE}\r\n"),
    )
    .unwrap();
    let config = GemmaConfig::default().with_checksum_file(&sums).unwrap();
    assert_eq!(config.sha256().len(), 2);
    assert_eq!(config.sha256()[WEIGHTS_FILE], ABC_SHA256);
    assert_eq!(config.sha256()[TOKENIZER_FILE], ABC_SHA256);

    for bad in [
        format!("PLACEHOLDER_FILL_IN  {WEIGHTS_FILE}\n"),
        format!("{}  {WEIGHTS_FILE}\n", &ABC_SHA256[1..]),
        format!("{}  {WEIGHTS_FILE}\n", "g".repeat(64)),
        format!("{ABC_SHA256}  ../escape.safetensors\n"),
        format!("{ABC_SHA256}  2_Dense/model.safetensors\n"),
        format!("{ABC_SHA256}  ..\\x\n"),
        format!("{ABC_SHA256}\n"),
        // The same file pinned twice (even to the same digest) is refused.
        format!("{ABC_SHA256}  {WEIGHTS_FILE}\n{ABC_SHA256}  {WEIGHTS_FILE}\n"),
        format!(
            "{ABC_SHA256}  {WEIGHTS_FILE}\n{}  *{WEIGHTS_FILE}\n",
            "0".repeat(64)
        ),
    ] {
        std::fs::write(&sums, &bad).unwrap();
        assert!(
            GemmaConfig::default().with_checksum_file(&sums).is_err(),
            "{bad}"
        );
    }
    assert!(
        GemmaConfig::default()
            .with_checksum_file(tmp.path().join("absent"))
            .is_err()
    );
}

/// The shipped pins (A5): exactly the eight model files, at the revision in Binding inputs;
/// the four LFS digests equal the Hub's.
#[test]
fn shipped_pins_cover_exactly_the_model_files() {
    let shipped =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/embeddinggemma-300m.sha256");
    let config = GemmaConfig::default().with_checksum_file(&shipped).unwrap();
    let mut names: Vec<&str> = config.sha256().keys().map(String::as_str).collect();
    names.sort_unstable();
    let mut want = MODEL_FILES.to_vec();
    want.sort_unstable();
    assert_eq!(names, want);
    for (file, lfs) in [
        (
            WEIGHTS_FILE,
            "cbf5a78393b6a033e0b8a63a57549964f7ed5c6fbeb4ba0694214f36123f2fd2",
        ),
        (
            DENSE1_WEIGHTS_FILE,
            "c327f2acb00149676ade24a75e11eb6ebbd367f9ee050267ba56829d2979f702",
        ),
        (
            DENSE2_WEIGHTS_FILE,
            "ffb6cc5162e11e2ce6bc2367e121ee3bbbc4e82e1ee26826bd7573d4948d81b8",
        ),
        (
            TOKENIZER_FILE,
            "6852f8d561078cc0cebe70ca03c5bfdd0d60a45f9d2e0e1e4cc05b68e9ec329e",
        ),
    ] {
        assert_eq!(config.sha256()[file], lfs, "{file}");
    }
    let text = std::fs::read_to_string(&shipped).unwrap();
    assert!(text.contains("57c266a740f537b4dc058e1b0cda161fd15afa75"));
}

// ---- A7: unsupported models ----

fn edited_json(v: &serde_json::Value, edit: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let mut v = v.clone();
    edit(&mut v);
    serde_json::to_vec(&v).unwrap()
}

/// A test case: a name and an edit of a JSON config.
type JsonEdit = (&'static str, Box<dyn Fn(&mut serde_json::Value)>);

#[test]
#[allow(clippy::too_many_lines)] // one table of cases per config file
fn unsupported_configs_are_refused_at_load() {
    let spec = Spec::default();
    // (case, file that must be named, substring of the reason, edit)
    #[allow(clippy::type_complexity)] // a table of named edits
    let config_cases: Vec<(&str, &str, &str, Box<dyn Fn(&mut serde_json::Value)>)> = vec![
        (
            "causal",
            CONFIG_FILE,
            "use_bidirectional_attention",
            Box::new(|v| v["use_bidirectional_attention"] = json!(false)),
        ),
        (
            "no bidirectional flag",
            CONFIG_FILE,
            "use_bidirectional_attention",
            Box::new(|v| {
                v.as_object_mut()
                    .unwrap()
                    .remove("use_bidirectional_attention");
            }),
        ),
        (
            "model type",
            CONFIG_FILE,
            "model_type",
            Box::new(|v| v["model_type"] = json!("gemma2")),
        ),
        (
            "activation",
            CONFIG_FILE,
            "hidden_activation",
            Box::new(|v| v["hidden_activation"] = json!("gelu")),
        ),
        (
            "bias",
            CONFIG_FILE,
            "attention_bias",
            Box::new(|v| v["attention_bias"] = json!(true)),
        ),
        (
            "softcap",
            CONFIG_FILE,
            "attn_logit_softcapping",
            Box::new(|v| v["attn_logit_softcapping"] = json!(50.0)),
        ),
        (
            "rope scaling",
            CONFIG_FILE,
            "rope_scaling",
            Box::new(|v| v["rope_scaling"] = json!({"rope_type": "linear", "factor": 8.0})),
        ),
        (
            "rope parameters",
            CONFIG_FILE,
            "rope_parameters",
            Box::new(|v| v["rope_parameters"] = json!({})),
        ),
        (
            "layer type",
            CONFIG_FILE,
            "layer type",
            Box::new(|v| v["layer_types"][1] = json!("chunked_attention")),
        ),
        (
            "layer count",
            CONFIG_FILE,
            "layer_types",
            Box::new(|v| v["num_hidden_layers"] = json!(2)),
        ),
        (
            "missing window",
            CONFIG_FILE,
            "sliding_window",
            Box::new(|v| {
                v.as_object_mut().unwrap().remove("sliding_window");
            }),
        ),
        (
            "zero window",
            CONFIG_FILE,
            "sliding_window",
            Box::new(|v| v["sliding_window"] = json!(0)),
        ),
        (
            "negative window",
            CONFIG_FILE,
            "sliding_window",
            Box::new(|v| v["sliding_window"] = json!(-4)),
        ),
        (
            "kv heads",
            CONFIG_FILE,
            "num_key_value_heads",
            Box::new(|v| v["num_key_value_heads"] = json!(3)),
        ),
        (
            "odd head dim",
            CONFIG_FILE,
            "head_dim",
            Box::new(|v| v["head_dim"] = json!(3)),
        ),
        (
            "zero eps",
            CONFIG_FILE,
            "rms_norm_eps",
            Box::new(|v| v["rms_norm_eps"] = json!(0.0)),
        ),
        (
            "negative eps",
            CONFIG_FILE,
            "rms_norm_eps",
            Box::new(|v| v["rms_norm_eps"] = json!(-1e-6)),
        ),
        (
            "eps zero in f32",
            CONFIG_FILE,
            "rms_norm_eps",
            Box::new(|v| v["rms_norm_eps"] = json!(1e-50)),
        ),
        (
            "eps one",
            CONFIG_FILE,
            "rms_norm_eps",
            Box::new(|v| v["rms_norm_eps"] = json!(1.0)),
        ),
        (
            "zero query scalar",
            CONFIG_FILE,
            "query_pre_attn_scalar",
            Box::new(|v| v["query_pre_attn_scalar"] = json!(0)),
        ),
        (
            "negative query scalar",
            CONFIG_FILE,
            "query_pre_attn_scalar",
            Box::new(|v| v["query_pre_attn_scalar"] = json!(-1.0)),
        ),
        (
            "zero rope base",
            CONFIG_FILE,
            "rope_theta",
            Box::new(|v| v["rope_theta"] = json!(0.0)),
        ),
        (
            "width overflow",
            CONFIG_FILE,
            "overflows",
            Box::new(|v| {
                v["num_attention_heads"] = json!(1_u64 << 40);
                v["num_key_value_heads"] = json!(1_u64 << 40);
                v["head_dim"] = json!(1_u64 << 40);
            }),
        ),
        (
            "query width overflow only",
            CONFIG_FILE,
            "overflows",
            Box::new(|v| {
                v["num_attention_heads"] = json!(1_u64 << 40);
                v["num_key_value_heads"] = json!(1);
                v["head_dim"] = json!(1_u64 << 40);
            }),
        ),
        (
            "vocab vs table",
            WEIGHTS_FILE,
            "embed_tokens",
            Box::new(|v| v["vocab_size"] = json!(17)),
        ),
        (
            "hidden vs table",
            POOLING_FILE,
            "word_embedding_dimension",
            Box::new(|v| v["hidden_size"] = json!(6)),
        ),
    ];
    for (what, want_file, want_reason, edit) in config_cases {
        let mut dir = tiny_dir();
        dir.replace(CONFIG_FILE, &edited_json(&spec.config(), |v| edit(v)));
        let (file, reason) = unsupported(dir.load());
        assert_eq!(file, want_file, "{what}: {reason}");
        assert!(reason.contains(want_reason), "{what}: {reason}");
    }
    let pooling_cases: Vec<JsonEdit> = vec![
        (
            "cls",
            Box::new(|v| v["pooling_mode_cls_token"] = json!(true)),
        ),
        (
            "max",
            Box::new(|v| v["pooling_mode_max_tokens"] = json!(true)),
        ),
        (
            "no mean",
            Box::new(|v| v["pooling_mode_mean_tokens"] = json!(false)),
        ),
        (
            "unknown mode",
            Box::new(|v| v["pooling_mode_new"] = json!(true)),
        ),
        (
            "prompt excluded",
            Box::new(|v| v["include_prompt"] = json!(false)),
        ),
        (
            "width",
            Box::new(|v| v["word_embedding_dimension"] = json!(16)),
        ),
    ];
    for (what, edit) in pooling_cases {
        let mut dir = tiny_dir();
        dir.replace(POOLING_FILE, &edited_json(&Spec::pooling(), |v| edit(v)));
        assert_eq!(unsupported(dir.load()).0, POOLING_FILE, "{what}");
    }
    let dense_cases: Vec<JsonEdit> = vec![
        ("bias", Box::new(|v| v["bias"] = json!(true))),
        (
            "activation",
            Box::new(|v| v["activation_function"] = json!("torch.nn.modules.activation.Tanh")),
        ),
    ];
    for (what, edit) in dense_cases {
        let mut dir = tiny_dir();
        dir.replace(
            DENSE1_CONFIG_FILE,
            &edited_json(&Spec::dense_config(spec.dense[0]), |v| edit(v)),
        );
        assert_eq!(unsupported(dir.load()).0, DENSE1_CONFIG_FILE, "{what}");
    }
    // Widths that do not chain: each file is named for its own mistake.
    let mut dir = tiny_dir();
    dir.replace(
        DENSE1_CONFIG_FILE,
        &serde_json::to_vec(&Spec::dense_config((12, 16))).unwrap(),
    );
    assert_eq!(unsupported(dir.load()).0, DENSE1_CONFIG_FILE);
    let mut dir = tiny_dir();
    dir.replace(
        DENSE2_CONFIG_FILE,
        &serde_json::to_vec(&Spec::dense_config((12, 768))).unwrap(),
    );
    assert_eq!(unsupported(dir.load()).0, DENSE2_CONFIG_FILE);
}

#[test]
fn unsupported_tensors_are_refused_at_load() {
    let spec = Spec::default();
    let weights = tiny::encoder_weights(&spec);
    #[allow(clippy::type_complexity)] // a table of named edits
    let cases: Vec<(&str, Box<dyn Fn(&mut BTreeMap<String, tiny::Raw>)>)> = vec![
        (
            "missing",
            Box::new(|w| {
                w.remove("layers.1.mlp.up_proj.weight");
            }),
        ),
        (
            "unexpected",
            Box::new(|w| {
                w.insert("lm_head.weight".into(), (vec![2], vec![0.0, 1.0]));
            }),
        ),
        (
            "prefixed name",
            Box::new(|w| {
                let t = w.remove("norm.weight").unwrap();
                w.insert("model.norm.weight".into(), t);
            }),
        ),
        (
            "shape",
            Box::new(|w| {
                w.insert(
                    "layers.0.self_attn.q_norm.weight".into(),
                    (vec![5], vec![0.0; 5]),
                );
            }),
        ),
    ];
    for (what, edit) in cases {
        let mut w = weights.clone();
        edit(&mut w);
        let mut dir = tiny_dir();
        dir.replace(WEIGHTS_FILE, &tiny::safetensors(&w, DType::F32));
        let (file, reason) = unsupported(dir.load());
        assert_eq!(file, WEIGHTS_FILE, "{what}: {reason}");
    }
    // float16 (and bf16) weights are refused (D21: no float16), in either file.
    for dtype in [DType::F16, DType::BF16] {
        let mut dir = tiny_dir();
        dir.replace(WEIGHTS_FILE, &tiny::safetensors(&weights, dtype));
        let (file, reason) = unsupported(dir.load());
        assert_eq!(file, WEIGHTS_FILE);
        assert!(reason.contains("only f32"), "{reason}");
        let mut dir = tiny_dir();
        dir.replace(
            DENSE2_WEIGHTS_FILE,
            &tiny::safetensors(&tiny::dense_weights(&spec, 1), dtype),
        );
        assert_eq!(unsupported(dir.load()).0, DENSE2_WEIGHTS_FILE);
    }
    // A Dense file with a bias tensor although its config says no bias.
    let mut dense = tiny::dense_weights(&spec, 0);
    dense.insert("linear.bias".into(), (vec![16], vec![0.0; 16]));
    let mut dir = tiny_dir();
    dir.replace(DENSE1_WEIGHTS_FILE, &tiny::safetensors(&dense, DType::F32));
    assert_eq!(unsupported(dir.load()).0, DENSE1_WEIGHTS_FILE);
    // Garbage safetensors.
    let mut dir = tiny_dir();
    dir.replace(WEIGHTS_FILE, b"\x08\x00\x00\x00\x00\x00\x00\x00{}garbage");
    assert_eq!(unsupported(dir.load()).0, WEIGHTS_FILE);
}

#[test]
fn a_tokenizer_larger_than_the_embedding_table_is_refused() {
    // The tiny tokenizer produces ids up to 14; a 14-row table is one short, 15 rows fit.
    for (vocab, ok) in [(14, false), (15, true)] {
        let spec = Spec {
            vocab,
            ..Spec::default()
        };
        let dir = tiny_dir_with(&spec, |_| {});
        match dir.load() {
            Ok(_) => assert!(ok, "vocab {vocab} must be refused"),
            Err(e) => {
                assert!(!ok, "vocab {vocab}: {}", chain(&e));
                assert!(
                    matches!(&e, EmbedError::UnsupportedModel { file, .. } if file == TOKENIZER_FILE),
                    "{}",
                    chain(&e)
                );
            }
        }
    }
}

// ---- A7b: the forward pass against an independent reference ----

/// The whole forward pass on the tiny model (two sliding layers around a global one, sequences
/// longer than the 3-token window, a padded batch) against the naive f64 reference, so a wrong
/// mask, window, `RoPE` base, query scale or norm fails offline.
#[test]
fn forward_pass_matches_naive_reference() {
    let spec = Spec::default();
    let dir = tiny_dir();
    let e = dir.load().unwrap();
    let model = &e.loaded.model;
    assert_eq!(model.arch().window, 3);
    // Rows of different lengths (12, 5 and 9 tokens), right-padded to 12.
    let rows: [&[u32]; 3] = [
        &[3, 0, 1, 2, 0, 12, 1, 1, 2, 0, 6, 4],
        &[3, 2, 2, 7, 4],
        &[3, 1, 0, 8, 9, 5, 2, 12, 4],
    ];
    let seq = 12;
    let mut ids = vec![10_u32; rows.len() * seq];
    let mut mask = vec![0_u8; rows.len() * seq];
    for (r, row) in rows.iter().enumerate() {
        ids[r * seq..r * seq + row.len()].copy_from_slice(row);
        mask[r * seq..r * seq + row.len()].fill(1);
    }
    let hidden = model.encode(&ids, &mask, rows.len(), seq, None).unwrap();
    let projected = model
        .pool_and_project(&hidden, &mask, rows.len(), seq)
        .unwrap()
        .to_vec2::<f32>()
        .unwrap();
    let hidden = hidden.to_vec3::<f32>().unwrap();
    for (r, row) in rows.iter().enumerate() {
        let (want_hidden, want_out) = tiny::reference(&spec, row);
        let mut worst = 0.0_f64;
        for (t, want) in want_hidden.iter().enumerate() {
            for (g, w) in hidden[r][t].iter().zip(want) {
                worst = worst.max((f64::from(*g) - w).abs());
            }
        }
        assert!(worst < 1e-4, "row {r}: hidden max abs diff {worst}");
        let got: Vec<f64> = projected[r].iter().map(|&x| f64::from(x)).collect();
        let dot: f64 = got.iter().zip(&want_out).map(|(a, b)| a * b).sum();
        let norm = |v: &[f64]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
        let cos = dot / (norm(&got) * norm(&want_out));
        assert!(cos > 0.999_999, "row {r}: cosine {cos}");
        let worst_out = got
            .iter()
            .zip(&want_out)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        assert!(
            worst_out < 1e-4,
            "row {r}: projected max abs diff {worst_out}"
        );
    }
}

// ---- A9, A10, A11: embedding behaviour ----

#[test]
fn matryoshka_truncates_then_normalises() {
    let dir = tiny_dir();
    let full = dir.load().unwrap();
    let texts = ["a b ab a", "b é a"];
    let full_out = full.embed(&texts).unwrap();
    for dim in [512, 256, 128] {
        let config = dir.config.clone().with_dim(dim).unwrap();
        let e = load_within_timeout(dir.path(), config).unwrap();
        assert_eq!(e.dim(), dim);
        for (v, f) in e.embed(&texts).unwrap().iter().zip(&full_out) {
            let prefix = Embedding::new(f.as_slice()[..dim].to_vec()).unwrap();
            assert_eq!(v.dim(), dim);
            for (a, b) in v.as_slice().iter().zip(prefix.as_slice()) {
                assert!((a - b).abs() < 1e-6, "dim {dim}: {a} vs {b}");
            }
        }
    }
}

#[test]
fn non_finite_or_zero_output_is_an_error() {
    let spec = Spec::default();
    let (inp, out) = spec.dense[1];
    let mut dir = tiny_dir();
    let zero = BTreeMap::from([(
        "linear.weight".to_owned(),
        (vec![out, inp], vec![0.0; out * inp]),
    )]);
    dir.replace(DENSE2_WEIGHTS_FILE, &tiny::safetensors(&zero, DType::F32));
    let err = dir.load().unwrap().embed(&["a b"]).unwrap_err();
    assert!(matches!(err, EmbedError::ZeroNorm), "{}", chain(&err));
    let mut nan = tiny::dense_weights(&spec, 1);
    nan.get_mut("linear.weight").unwrap().1[0] = f32::NAN;
    dir.replace(DENSE2_WEIGHTS_FILE, &tiny::safetensors(&nan, DType::F32));
    let err = dir.load().unwrap().embed(&["a b"]).unwrap_err();
    assert!(matches!(err, EmbedError::NonFinite), "{}", chain(&err));
    // A NaN only in a coordinate that Matryoshka truncation drops is still an error.
    let mut nan_tail = tiny::dense_weights(&spec, 1);
    let row = 700; // output coordinate 700 of 768; dim 128 keeps 0..128
    nan_tail.get_mut("linear.weight").unwrap().1[row * inp] = f32::NAN;
    dir.replace(
        DENSE2_WEIGHTS_FILE,
        &tiny::safetensors(&nan_tail, DType::F32),
    );
    let config = dir.config.clone().with_dim(128).unwrap();
    let e = load_within_timeout(dir.path(), config).unwrap();
    let err = e.embed(&["a b"]).unwrap_err();
    assert!(matches!(err, EmbedError::NonFinite), "{}", chain(&err));
}

#[test]
fn batching_and_padding_do_not_change_results() {
    let e = tiny_dir().load().unwrap();
    let texts = ["a", "a b ab a b a ab b a a b é", "b b", "ab ab a é b a"];
    let batched = e.embed(&texts).unwrap();
    for (text, b) in texts.iter().zip(&batched) {
        let alone = e.embed_one(text).unwrap();
        assert!(
            cosine(&alone, b) >= 0.999_99,
            "{text:?}: {}",
            cosine(&alone, b)
        );
    }
    // Same embedder, same input: bit-identical within the process.
    assert_eq!(e.embed(&texts).unwrap(), batched);
    // A small padded-token budget splits the batch; the results keep their order.
    let dir = tiny_dir();
    let config = GemmaConfig {
        max_batch_tokens: 32,
        ..dir.config.clone()
    };
    let split = load_within_timeout(dir.path(), config)
        .unwrap()
        .embed(&texts)
        .unwrap();
    for (s, b) in split.iter().zip(&batched) {
        assert!(cosine(s, b) >= 0.999_99);
    }
}

#[test]
fn long_texts_are_truncated_to_max_tokens() {
    let dir = tiny_dir();
    // Model max (32): the texts differ after token 11, so they embed differently.
    let base = "a b ".repeat(5);
    let (x, y) = (
        format!("{base}ab ab ab ab ab ab"),
        format!("{base}é é é é é é"),
    );
    let e = dir.load().unwrap();
    assert!(cosine(&e.embed_one(&x).unwrap(), &e.embed_one(&y).unwrap()) < 0.9999);
    // A text far longer than the model max is truncated, not refused.
    assert!(e.embed_one(&"a b ".repeat(10_000)).is_ok());
    // With max_tokens 12 only the shared prefix is seen: identical vectors.
    let config = GemmaConfig {
        max_tokens: Some(12),
        ..dir.config.clone()
    };
    let short = load_within_timeout(dir.path(), config).unwrap();
    assert_eq!(short.max_tokens(), 12);
    assert_eq!(short.embed_one(&x).unwrap(), short.embed_one(&y).unwrap());
    // Above the model's maximum is an error at load.
    let config = GemmaConfig {
        max_tokens: Some(33),
        ..dir.config.clone()
    };
    let err = load_within_timeout(dir.path(), config).unwrap_err();
    assert!(
        chain(&err).contains("exceeds the model's maximum"),
        "{}",
        chain(&err)
    );
    // max_batch_tokens below the effective max_tokens is an error.
    let config = GemmaConfig {
        max_batch_tokens: 31,
        ..dir.config.clone()
    };
    let err = load_within_timeout(dir.path(), config).unwrap_err();
    assert!(chain(&err).contains("max_batch_tokens"), "{}", chain(&err));
}

#[test]
fn batch_cap_and_config_are_validated() {
    let dir = tiny_dir();
    let config = GemmaConfig {
        max_batch: 2,
        ..dir.config.clone()
    };
    let e = load_within_timeout(dir.path(), config).unwrap();
    assert_eq!(e.embed(&["a", "b"]).unwrap().len(), 2);
    let err = e.embed(&["a", "b", "a"]).unwrap_err();
    assert!(
        chain(&err).contains("exceeds max_batch 2"),
        "{}",
        chain(&err)
    );
    let err = GemmaEmbedder::from_dir(
        dir.path(),
        GemmaConfig {
            dim: 100,
            ..dir.config.clone()
        },
    )
    .unwrap_err();
    assert!(matches!(err, EmbedError::InvalidDimension(100)));
    let err = GemmaEmbedder::from_dir(
        dir.path(),
        GemmaConfig {
            max_batch: 0,
            ..dir.config.clone()
        },
    )
    .unwrap_err();
    assert!(chain(&err).contains("max_batch"), "{}", chain(&err));
}

#[test]
fn purposes_share_one_load_and_use_their_prefix() {
    let dir = tiny_dir();
    let config = GemmaConfig {
        query_prefix: "a ".into(),
        document_prefix: "b ".into(),
        ..dir.config.clone()
    };
    let query = load_within_timeout(dir.path(), config).unwrap();
    let doc = query.with_purpose(EmbedPurpose::Document);
    assert!(query.shares_weights_with(&doc));
    assert_eq!(query.purpose(), EmbedPurpose::Query);
    assert_eq!(doc.purpose(), EmbedPurpose::Document);
    assert_eq!(doc.config().purpose, EmbedPurpose::Document);
    assert_eq!(query.config().purpose, EmbedPurpose::Query);
    // Two loads share nothing.
    let other = dir.load().unwrap();
    assert!(!other.shares_weights_with(&query));
    assert!(!doc.shares_weights_with(&other));
    let (q, d) = (query.embed_one("ab").unwrap(), doc.embed_one("ab").unwrap());
    assert!(
        cosine(&q, &d) < 0.9999,
        "the prefixes differ, so must the vectors"
    );
    assert_eq!(
        doc.embed_one("ab").unwrap(),
        query
            .with_purpose(EmbedPurpose::Document)
            .embed_one("ab")
            .unwrap()
    );
}

/// Literal special tokens in the text are plain text (D21): `<eos>` inside the input gives a
/// different vector from the text without it, and no extra control token.
#[test]
fn literal_special_tokens_are_plain_text() {
    let e = tiny_dir().load().unwrap();
    let rows = prepare(
        e.config(),
        &e.loaded.tokenizer,
        EmbedPurpose::Query,
        &["<eos>ab"],
    )
    .unwrap()
    .unwrap();
    assert_eq!(rows, [vec![3, 5, 6, 7, 8, 9, 2, 4]]);
    assert!(
        cosine(
            &e.embed_one("<eos>ab").unwrap(),
            &e.embed_one("ab").unwrap()
        ) < 0.9999
    );
}

#[test]
fn default_config_follows_the_spec() {
    let c = GemmaConfig::default();
    assert_eq!(c.dim, 768);
    assert_eq!(c.max_tokens, None);
    assert_eq!(
        c.prefix(EmbedPurpose::Query),
        "task: sentence similarity | query: "
    );
    assert_eq!(
        c.prefix(EmbedPurpose::Document),
        "task: sentence similarity | query: "
    );
}

#[test]
fn embed_errors_never_echo_input_text() {
    let e = tiny_dir().load().unwrap();
    let err = e.embed(&vec!["secret user text"; 300]).unwrap_err();
    assert!(!chain(&err).contains("secret"), "{}", chain(&err));
}
#[test]
fn prefixes_follow_purpose() {
    let config = GemmaConfig::default();
    let similarity = "task: sentence similarity | query: ";
    assert_eq!(config.prefix(EmbedPurpose::Query), similarity);
    assert_eq!(config.prefix(EmbedPurpose::Document), similarity);
    let config = GemmaConfig {
        query_prefix: "Q: ".into(),
        document_prefix: "D: ".into(),
        ..GemmaConfig::default()
    };
    let t = tokenizer(16);
    assert_eq!(
        prefixed(&config, &t, EmbedPurpose::Query, &["x", ""]),
        ["Q: x", "Q: "]
    );
    assert_eq!(
        prefixed(&config, &t, EmbedPurpose::Document, &["x"]),
        ["D: x"]
    );
}

#[test]
fn prefix_copy_is_bounded_and_keeps_tokens() {
    // M2-triage M9: the text is cut before the prefix is prepended, so no prepared
    // string is longer than the tokenizer's input cap (prefix itself aside), and the
    // tokens equal those of the old copy-then-cut path.
    let t = tokenizer(16);
    let cap = t.max_input_bytes();
    assert_eq!(cap, 14 * 8);
    let config = |prefix: &str| GemmaConfig {
        query_prefix: prefix.into(),
        max_batch: 8,
        ..GemmaConfig::default()
    };
    let emoji_then_words = format!("{} {}", "😀".repeat(27), "ab a b ".repeat(10_000));
    let huge = "b ".repeat(1 << 20);
    let wide = "é".repeat(100_000);
    let texts = [
        "",
        "ab a",
        huge.as_str(),
        wide.as_str(),
        emoji_then_words.as_str(),
    ];
    for prefix in ["a ", "a  ", "", &"a ".repeat(100)] {
        let config = config(prefix);
        let prepared = prefixed(&config, &t, EmbedPurpose::Query, &texts);
        for (text, p) in texts.iter().zip(&prepared) {
            assert!(p.len() <= cap.max(prefix.len()), "{} > {cap}", p.len());
            assert!(p.starts_with(prefix));
            // The cut is on a char boundary and keeps as much text as fits.
            let kept = &p[prefix.len()..];
            assert!(text.starts_with(kept));
            let room = cap.saturating_sub(prefix.len());
            assert_eq!(kept.len(), text.floor_char_boundary(room));
        }
        let old_path: Vec<String> = texts.iter().map(|x| format!("{prefix}{x}")).collect();
        let want = t.encode(&old_path).unwrap();
        let got = prepare(&config, &t, EmbedPurpose::Query, &texts)
            .unwrap()
            .unwrap();
        assert_eq!(got, want, "prefix {prefix:?}");
    }
    // The emoji run fills the cap, so only the first word after it survives.
    let got = prepare(&config("a "), &t, EmbedPurpose::Query, &[&emoji_then_words])
        .unwrap()
        .unwrap();
    assert_eq!(got, [vec![3, 0, 0, 4]]);
}

/// A tiny BPE `tokenizer.json` shaped like Gemma's: a single template
/// `<bos> $A <eos>` and pair template `<bos> $A <eos> <bos> $B <eos>` (for which
/// `kitoken` only exposes sub-sequence positions), `<pad>` = 10, no unknown token.
fn tokenizer(max_tokens: usize) -> TextTokenizer {
    TextTokenizer::from_json(tiny::GEMMA_LIKE.as_bytes(), max_tokens).unwrap()
}

fn strings(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|t| (*t).to_owned()).collect()
}

#[test]
fn tokenize_adds_bos_eos_for_gemma_pair_template() {
    let got = tokenizer(16).tokenize(&strings(&["ab", "a b a"])).unwrap();
    assert_eq!((got.batch, got.seq), (2, 5));
    // BOS first and EOS last in every row; padding uses the tokenizer's <pad> (10).
    assert_eq!(got.ids, [3, 2, 4, 10, 10, 3, 0, 1, 0, 4]);
    assert_eq!(got.mask, [1, 1, 1, 0, 0, 1, 1, 1, 1, 1]);
}

#[test]
fn tokenize_truncates_text_not_specials() {
    let got = tokenizer(4).tokenize(&strings(&["ab", "a b a"])).unwrap();
    assert_eq!(got.seq, 4);
    assert_eq!(&got.ids[4..], [3, 0, 1, 4]);
    // Huge input is capped before encoding; multibyte text is cut on a char boundary.
    let long = "a ".repeat(100_000);
    let wide = "é".repeat(1000);
    let got = tokenizer(4).tokenize(&[long, wide]).unwrap();
    assert_eq!(got.ids, [3, 0, 0, 4, 3, 12, 12, 4]);
    assert!(TextTokenizer::from_json(tiny::GEMMA_LIKE.as_bytes(), 2).is_err());
}

#[test]
fn tokenize_edge_inputs() {
    let t = tokenizer(16);
    // A special-token string in user text is encoded as plain characters.
    let got = t.tokenize(&strings(&["<eos>ab"])).unwrap();
    assert_eq!(got.ids, [3, 5, 6, 7, 8, 9, 2, 4]);
    // Empty text is just the specials; multibyte text works.
    let got = t.tokenize(&strings(&["", "é"])).unwrap();
    assert_eq!(got.ids, [3, 4, 10, 3, 12, 4]);
    assert_eq!(got.mask, [1, 1, 0, 1, 1, 1]);
    // Text with no token (and no unknown token) is dropped, not a panic.
    let got = t.tokenize(&strings(&["😀"])).unwrap();
    assert_eq!(got.ids, [3, 4]);
}

#[test]
fn tokenizer_json_is_validated() {
    let mut v: serde_json::Value = serde_json::from_str(tiny::GEMMA_LIKE).unwrap();
    let load = |v: &serde_json::Value| TextTokenizer::from_json(v.to_string().as_bytes(), 16);
    assert!(load(&v).is_ok());
    // An unsupported post-processor is an error, not silently ignored.
    v["post_processor"]["type"] = "BertProcessing".into();
    assert!(load(&v).is_err());
    // No pad token is an error.
    let mut v: serde_json::Value = serde_json::from_str(tiny::GEMMA_LIKE).unwrap();
    v["added_tokens"]
        .as_array_mut()
        .unwrap()
        .retain(|t| t["content"] != "<pad>");
    assert!(load(&v).is_err());
    // `padding.pad_id` wins over `<pad>`.
    let mut v: serde_json::Value = serde_json::from_str(tiny::GEMMA_LIKE).unwrap();
    v["padding"] = serde_json::json!({"strategy": "BatchLongest", "direction": "Right",
        "pad_to_multiple_of": null, "pad_id": 1, "pad_type_id": 0, "pad_token": "b"});
    let got = load(&v).unwrap().tokenize(&strings(&["ab", ""])).unwrap();
    assert_eq!(got.ids, [3, 2, 4, 3, 4, 1]);
    // A template special token without ids is an error.
    let mut v: serde_json::Value = serde_json::from_str(tiny::GEMMA_LIKE).unwrap();
    v["post_processor"]["special_tokens"]["<eos>"]["ids"] = serde_json::json!([]);
    assert!(load(&v).is_err());
    assert!(TextTokenizer::from_json(b"{\"model\": 1}", 16).is_err());
}

#[test]
fn prepare_checks_batch_and_uses_purpose() {
    let t = tokenizer(16);
    let config = GemmaConfig {
        query_prefix: "a ".into(),
        document_prefix: "b ".into(),
        max_batch: 2,
        ..GemmaConfig::default()
    };
    // `embed(&[])` returns empty: no tokens to run.
    assert!(
        prepare(&config, &t, EmbedPurpose::Query, &[])
            .unwrap()
            .is_none()
    );
    let q = prepare(&config, &t, EmbedPurpose::Query, &["ab"])
        .unwrap()
        .unwrap();
    let d = prepare(&config, &t, EmbedPurpose::Document, &["ab"])
        .unwrap()
        .unwrap();
    assert_eq!(q, [vec![3, 0, 2, 4]]);
    assert_eq!(d, [vec![3, 1, 2, 4]]);
    let err = prepare(&config, &t, EmbedPurpose::Query, &["a", "b", "a"]).unwrap_err();
    assert!(
        chain(&err).contains("exceeds max_batch 2"),
        "{}",
        chain(&err)
    );
}

#[test]
fn batches_are_split_by_padded_tokens_and_keep_order() {
    // 256 texts: one at max length (2048), the rest short and of varied length.
    let mut lengths: Vec<usize> = (0..256).map(|i| 3 + i % 17).collect();
    lengths[100] = 2048;
    let budget = 16_384;
    let plan = plan_batches(&lengths, budget);
    assert!(plan.len() > 1, "{plan:?}");
    let mut seen: Vec<usize> = plan.iter().flatten().copied().collect();
    seen.sort_unstable();
    assert_eq!(seen, (0..256).collect::<Vec<_>>());
    for batch in &plan {
        let longest = batch.iter().map(|&i| lengths[i]).max().unwrap();
        assert!(
            batch.len() * longest <= budget,
            "{} x {longest}",
            batch.len()
        );
    }
    // The long row's padded size forces its batch to hold at most 8 rows.
    let with_long = plan.iter().find(|b| b.contains(&100)).unwrap();
    assert!(with_long.len() <= budget / 2048);

    // `run_planned` restores the input order: each row is tagged by its index.
    let rows: Vec<Vec<i64>> = lengths
        .iter()
        .enumerate()
        .map(|(i, &n)| vec![i64::try_from(i).unwrap(); n])
        .collect();
    let mut calls = 0;
    let out = run_planned(&rows, budget, |batch| {
        calls += 1;
        let padded = batch.len() * batch.iter().map(|r| r.len()).max().unwrap();
        assert!(padded <= budget);
        Ok(batch.iter().map(|r| r[0]).collect())
    })
    .unwrap();
    assert_eq!(calls, plan.len());
    assert_eq!(out, (0..256).collect::<Vec<i64>>());
    // A sub-batch that returns the wrong count is an error.
    let err = run_planned(&rows, budget, |_| Ok(Vec::<i64>::new())).unwrap_err();
    assert!(matches!(err, EmbedError::BadOutputCount { .. }));
    // A single row longer than the budget still runs alone.
    assert_eq!(plan_batches(&[5, 50, 5], 20), [vec![0, 2], vec![1]]);
    assert_eq!(plan_batches(&[], 20), Vec::<Vec<usize>>::new());
}

// ---- Round-1 additions ----

/// `max_position_embeddings` far beyond any token budget is a typed error, not a panic or a
/// huge allocation: the `RoPE` tables are sized from the effective `max_tokens` (spec Bounds).
#[test]
fn oversized_position_config_returns_error() {
    for huge in [1_u64 << 24, 1_u64 << 61, u64::MAX] {
        let mut dir = tiny_dir();
        dir.replace(
            CONFIG_FILE,
            &edited_json(&Spec::default().config(), |v| {
                v["max_position_embeddings"] = json!(huge);
            }),
        );
        let start = std::time::Instant::now();
        let err = dir.load().unwrap_err();
        assert!(
            chain(&err).contains("max_batch_tokens"),
            "{huge}: {}",
            chain(&err)
        );
        // With an explicit small limit the same model loads, with tables for 16 positions.
        let config = GemmaConfig {
            max_tokens: Some(16),
            ..dir.config.clone()
        };
        let e = load_within_timeout(dir.path(), config).unwrap();
        assert_eq!(e.max_tokens(), 16);
        assert!(e.embed_one("a b ab").is_ok());
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{huge}: {:?}",
            start.elapsed()
        );
    }
}

/// Grouped-query attention with two KV heads (each serving two query heads) against the naive
/// reference: a wrong head-to-KV mapping fails (tests m1).
#[test]
fn gqa_with_two_kv_heads_matches_reference() {
    let spec = Spec {
        heads: 4,
        kv_heads: 2,
        ..Spec::default()
    };
    let e = tiny_dir_with(&spec, |_| {}).load().unwrap();
    let row: Vec<u32> = vec![3, 0, 1, 2, 0, 12, 1, 1, 2, 4];
    let mask = vec![1_u8; row.len()];
    let hidden = e
        .loaded
        .model
        .encode(&row, &mask, 1, row.len(), None)
        .unwrap()
        .to_vec3::<f32>()
        .unwrap();
    let (want, _) = tiny::reference(&spec, &row);
    assert_eq!(hidden[0].len(), want.len());
    let mut worst = 0.0_f64;
    for (got, want) in hidden[0].iter().zip(&want) {
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want) {
            let d = (f64::from(*g) - w).abs();
            assert!(d.is_finite());
            worst = worst.max(d);
        }
    }
    assert!(worst < 1e-4, "GQA hidden max abs diff {worst}");
}

/// The committed copies of the four small pinned config files (bytes that hash to the Hub's git
/// blob ids and to the shipped pins) parse to v1's architecture offline (tests m6, spec m4).
#[test]
fn real_config_files_parse_offline() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embeddinggemma/config");
    let shipped =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/embeddinggemma-300m.sha256");
    let pins = GemmaConfig::default().with_checksum_file(shipped).unwrap();
    let read = |name: &str| {
        let bytes = std::fs::read(dir.join(name)).unwrap();
        assert_eq!(load::sha256_hex(&bytes), pins.sha256()[name], "{name}");
        bytes
    };
    let arch = Arch::from_config(&read(CONFIG_FILE), CONFIG_FILE).unwrap();
    assert_eq!(
        (
            arch.hidden,
            arch.layers,
            arch.heads,
            arch.kv_heads,
            arch.head_dim
        ),
        (768, 24, 3, 1, 256)
    );
    assert_eq!(
        (arch.q_width, arch.kv_width, arch.intermediate),
        (768, 256, 1152)
    );
    assert_eq!((arch.vocab, arch.max_positions), (262_144, 2048));
    assert_eq!(arch.window, 257, "512 // 2 + 1 (transformers 5.22.2)");
    let globals: Vec<usize> = (0..24).filter(|&i| !arch.sliding[i]).collect();
    assert_eq!(globals, [5, 11, 17, 23]);
    assert!((arch.rope_global - 1e6).abs() < 1e-6 && (arch.rope_local - 1e4).abs() < 1e-9);
    assert!((arch.query_scale - 1.0 / 16.0).abs() < 1e-12);
    assert!((arch.eps - 1e-6).abs() < 1e-18);
    model::check_pooling(&read(POOLING_FILE), POOLING_FILE, 768).unwrap();
    assert_eq!(
        model::dense_shape(&read(DENSE1_CONFIG_FILE), DENSE1_CONFIG_FILE).unwrap(),
        (768, 3072)
    );
    assert_eq!(
        model::dense_shape(&read(DENSE2_CONFIG_FILE), DENSE2_CONFIG_FILE).unwrap(),
        (3072, 768)
    );
}

/// The tiny model against Hugging Face transformers 5.22.2 + sentence-transformers 6.2.0 on the
/// same bytes (`tiny-reference.json`, made by `make_fixture.py --tiny`): token ids, every traced
/// state within 1e-4 (sequences longer than the 3-token window) and the final vectors. This is
/// the independent check of the window, `RoPE` and norm rules that the naive reference (same
/// author) cannot be (spec M2).
#[test]
fn tiny_model_matches_transformers_reference() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/embeddinggemma/tiny-reference.json");
    let fixture: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(fixture["versions"]["transformers"], "5.22.2");
    // The fixture was made from exactly these bytes.
    let files = tiny::files(&Spec::default());
    let pins = fixture["pins"].as_str().unwrap();
    for (name, bytes) in &files {
        assert!(
            pins.contains(&format!("{}  {name}", load::sha256_hex(bytes))),
            "{name}"
        );
    }
    let e = tiny_dir().load().unwrap();
    let texts = fixture["texts"].as_array().unwrap();
    let vectors = fixture["vectors"].as_array().unwrap();
    assert_eq!(texts.len(), vectors.len());
    assert_ne!(texts.len(), 0);
    // Literal special tokens (`<eos>ab`, `x<bos>y`, `<start_of_turn>user hi`, `<pad>`) are plain
    // text on both sides (HF `encode_special_tokens`, D21); a non-special added token
    // (`<unused>`) stays one token on both sides. Every id is compared below (tests n1).
    let literal = texts
        .iter()
        .filter(|t| t["literal_special"] == true)
        .count();
    assert!(literal >= 5, "{literal} literal-special texts");
    for (k, (t, want_vec)) in texts.iter().zip(vectors).enumerate() {
        let text = t["text"].as_str().unwrap();
        let want_ids: Vec<i64> = t["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i.as_i64().unwrap())
            .collect();
        let got_ids = prepare(
            e.config(),
            &e.loaded.tokenizer,
            EmbedPurpose::Query,
            &[text],
        )
        .unwrap()
        .unwrap()
        .remove(0);
        assert_eq!(got_ids, want_ids, "{text:?}");
        let row: Vec<u32> = got_ids.iter().map(|&i| u32::try_from(i).unwrap()).collect();
        let mask = vec![1_u8; row.len()];
        let mut trace = Vec::new();
        e.loaded
            .model
            .encode(&row, &mask, 1, row.len(), Some(&mut trace))
            .unwrap();
        let want_trace = fixture["traces"][k.to_string()].as_array().unwrap();
        assert_eq!(trace.len(), want_trace.len(), "{text:?}");
        for (layer, (got, want)) in trace.iter().zip(want_trace).enumerate() {
            let got = got.squeeze(0).unwrap().to_vec2::<f32>().unwrap();
            let want = want.as_array().unwrap();
            assert_eq!(got.len(), want.len(), "{text:?} state {layer}");
            for (g_row, w_row) in got.iter().zip(want) {
                let w_row = w_row.as_array().unwrap();
                assert_eq!(g_row.len(), w_row.len());
                for (g, w) in g_row.iter().zip(w_row) {
                    #[allow(clippy::cast_possible_truncation)]
                    let w = w.as_f64().unwrap() as f32;
                    let d = (g - w).abs();
                    assert!(
                        d.is_finite() && d <= 1e-4,
                        "{text:?} state {layer}: {g} vs {w}"
                    );
                }
            }
        }
        #[allow(clippy::cast_possible_truncation)]
        let want_vec = Embedding::new(
            want_vec
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap() as f32)
                .collect(),
        )
        .unwrap();
        let got_vec = e.embed_one(text).unwrap();
        assert!(cosine(&got_vec, &want_vec) >= 0.999_99, "{text:?}");
    }
}

/// Attention scratch does not grow with the batch: a batch embeds like its rows one by one,
/// including rows longer than the window (the per-row loop, spec Bounds).
#[test]
fn per_row_attention_matches_single_rows() {
    let e = tiny_dir().load().unwrap();
    let texts = [
        "a b ab a b a ab b a a b é a b",
        "b",
        "ab ab a é b a ab ab",
        "a a",
    ];
    let together = e.embed(&texts).unwrap();
    for (t, v) in texts.iter().zip(&together) {
        assert!(cosine(v, &e.embed_one(t).unwrap()) >= 0.999_99);
    }
}

/// An id past the embedding table never reaches the model (M5/01b: v1's tokenizer lists a
/// special token at id 262144 of a 262,144-row table).
#[test]
fn ids_outside_the_embedding_table_are_an_error() {
    let tokens = |ids: Vec<i64>| Tokens {
        mask: vec![1; ids.len()],
        batch: 1,
        seq: ids.len(),
        ids,
    };
    assert_eq!(
        to_model_inputs(&tokens(vec![3, 15]), 16).unwrap().0,
        [3, 15]
    );
    for bad in [vec![3, 16], vec![-1, 3], vec![3, i64::MAX]] {
        let err = to_model_inputs(&tokens(bad.clone()), 16).unwrap_err();
        assert!(
            chain(&err).contains("embedding table"),
            "{bad:?}: {}",
            chain(&err)
        );
    }
}

/// The tiny tokenizer with `<unk>` as `model.unk_token` and a special added token at `unk_id`.
fn tokenizer_with_unk(unk_id: u64, in_vocab: bool) -> serde_json::Value {
    let mut v: serde_json::Value = serde_json::from_str(tiny::GEMMA_LIKE).unwrap();
    v["model"]["unk_token"] = "<unk>".into();
    if in_vocab {
        v["model"]["vocab"]["<unk>"] = unk_id.into();
    }
    v["added_tokens"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": unk_id, "content": "<unk>",
        "single_word": false, "lstrip": false, "rstrip": false, "normalized": false,
        "special": true}));
    v
}

/// A literal `<unk>` (kitoken's `Unknown` kind, not `Control`) is plain text too (D21), so the
/// `>a` merge spans its end as in HF. Expected ids from HF `tokenizers` 0.23.3 with
/// `encode_special_tokens = True` on this same JSON (`u`, `n`, `k`, `z` are unknown pieces, 15);
/// HF's default mode gives `[3, 1, 15, 0, 4]` for `b<unk>a` (M5/01b tests m1).
#[test]
fn literal_unk_is_plain_text() {
    let json = tokenizer_with_unk(15, true).to_string();
    let t = TextTokenizer::from_json(json.as_bytes(), 32).unwrap();
    // No spaces: with this toy `WhitespaceSplit` pre-tokenizer and an unknown token, kitoken
    // emits the unknown id for a space where HF drops it (v1 has no such pre-tokenizer).
    let cases: [(&str, &[i64]); 3] = [
        ("b<unk>a", &[3, 1, 5, 15, 15, 15, 11, 4]),
        ("<unk>", &[3, 5, 15, 15, 15, 9, 4]),
        ("z", &[3, 15, 4]),
    ];
    for (text, want) in cases {
        assert_eq!(
            t.encode(&strings(&[text])).unwrap().remove(0),
            want,
            "{text:?}"
        );
    }
}

/// A tokenizer whose unknown token is a special added token at or past the table is refused at
/// load: `encode` emits that id for any unknown piece (M5/01b tests m2).
#[test]
fn an_unknown_token_past_the_table_is_refused_at_load() {
    for (unk_id, ok) in [(16_u64, false), (15, true)] {
        let json = tokenizer_with_unk(unk_id, false).to_string().into_bytes();
        let dir = tiny_dir_with(&Spec::default(), |f| {
            f.insert(TOKENIZER_FILE, json);
        });
        match dir.load() {
            Ok(e) => {
                assert!(ok, "unk id {unk_id} must be refused");
                assert!(e.embed_one("z").is_ok());
            }
            Err(e) => {
                assert!(!ok, "unk id {unk_id}: {}", chain(&e));
                assert!(
                    matches!(&e, EmbedError::UnsupportedModel { file, .. } if file == TOKENIZER_FILE),
                    "{}",
                    chain(&e)
                );
            }
        }
    }
}

// ---- M5/05 A1, A2: compiled-in pins, the entry limit, the profile ----

/// A1: the pinned config carries exactly the compiled-in pins, which equal the checksum file.
#[test]
fn pinned_config_has_the_compiled_pins() {
    let shipped =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/embeddinggemma-300m.sha256");
    let from_file = GemmaConfig::default().with_checksum_file(shipped).unwrap();
    let pinned = GemmaConfig::pinned().unwrap();
    assert_eq!(pinned.sha256(), from_file.sha256());
    assert_eq!(pinned.sha256(), &crate::pinned_sha256().unwrap());
    assert_eq!(pinned.sha256().len(), MODEL_FILES.len());
    let default = GemmaConfig::default();
    assert_eq!(
        (
            pinned.dim,
            pinned.max_tokens,
            pinned.max_batch,
            pinned.max_batch_tokens
        ),
        (
            default.dim,
            default.max_tokens,
            default.max_batch,
            default.max_batch_tokens
        )
    );
}

/// A1: the pinned config refuses a directory whose files differ from their pins, naming the
/// first file read and both digests.
#[test]
fn pinned_config_refuses_wrong_bytes_naming_the_file() {
    let tmp = temp_dir();
    for name in MODEL_FILES {
        std::fs::write(tmp.path().join(name), b"not the pinned bytes").unwrap();
    }
    let pinned = GemmaConfig::pinned().unwrap();
    let (file, problem) = file_problem(load_within_timeout(tmp.path(), pinned.clone()));
    assert_eq!(file, CONFIG_FILE);
    assert_eq!(
        problem,
        ModelFileProblem::DigestMismatch {
            expected: pinned.sha256()[CONFIG_FILE].clone(),
            got: load::sha256_hex(b"not the pinned bytes"),
        }
    );
    // One correct file (the committed copy of the pinned config) moves the refusal on to the
    // next file.
    let config_bytes = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/embeddinggemma/config/config.json"),
    )
    .unwrap();
    std::fs::write(tmp.path().join(CONFIG_FILE), config_bytes).unwrap();
    let (file, problem) = file_problem(load_within_timeout(tmp.path(), pinned));
    assert_eq!(file, WEIGHTS_FILE);
    assert!(
        matches!(problem, ModelFileProblem::DigestMismatch { .. }),
        "{problem:?}"
    );
}

/// A1 (D63 i): the loader inspects at most 64 directory entries: 64 load, 65 are refused.
#[test]
fn a_directory_with_more_than_64_entries_is_refused() {
    assert_eq!(MAX_MODEL_DIR_ENTRIES, 64);
    let dir = tiny_dir();
    for i in 0..(MAX_MODEL_DIR_ENTRIES - MODEL_FILES.len()) {
        std::fs::write(dir.path().join(format!("{i}.part")), b"partial").unwrap();
    }
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        MAX_MODEL_DIR_ENTRIES
    );
    dir.load().unwrap();
    std::fs::write(dir.path().join("one-more.part"), b"partial").unwrap();
    let err = dir.load().unwrap_err();
    let msg = chain(&err);
    assert!(
        matches!(err, EmbedError::Backend(_)) && msg.contains("more than 64 entries"),
        "{msg}"
    );
}

/// A2: the profile of the pinned config with the pinned model's resolved token limit (from the
/// committed copy of the pinned `config.json`) is `EmbeddingProfile::pinned_gemma`, for every
/// dimension; so the id is the same with and without the `gemma` feature.
#[test]
fn pinned_config_profile_equals_the_featureless_one() {
    let config_bytes = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/embeddinggemma/config/config.json"),
    )
    .unwrap();
    let arch = Arch::from_config(&config_bytes, CONFIG_FILE).unwrap();
    for dim in MATRYOSHKA_DIMS {
        let config = GemmaConfig::pinned().unwrap().with_dim(dim).unwrap();
        let max_tokens = resolve_max_tokens(&config, arch.max_positions).unwrap();
        assert_eq!(max_tokens, crate::PINNED_MAX_TOKENS);
        let profile = profile_for(&config, max_tokens);
        assert_eq!(profile, EmbeddingProfile::pinned_gemma(dim).unwrap());
        assert_eq!(
            profile.id(),
            EmbeddingProfile::pinned_gemma(dim).unwrap().id()
        );
    }
}

/// A2: a loaded handle's profile names its own purpose, its resolved token limit and its pins.
#[test]
fn a_loaded_profile_names_purpose_limit_and_pins() {
    let dir = tiny_dir();
    let query = dir.load().unwrap();
    let profile = query.profile();
    assert_eq!(profile.max_tokens, query.max_tokens());
    assert_eq!(&profile.pins, query.config().sha256());
    assert_eq!(profile.purpose, EmbedPurpose::Query);
    assert_eq!(profile.dim, query.dim());
    assert_eq!(profile.backend_version, BACKEND_VERSION);
    let document = query.with_purpose(EmbedPurpose::Document);
    assert_eq!(document.profile().purpose, EmbedPurpose::Document);
    // Equal prefixes, but the purpose is still named (D63 d).
    assert_ne!(document.profile().id(), profile.id());
    let mut config = dir.config.clone();
    config.max_tokens = Some(query.max_tokens() - 1);
    let shorter = load_within_timeout(dir.path(), config).unwrap();
    assert_eq!(shorter.profile().max_tokens, query.max_tokens() - 1);
    assert_ne!(shorter.profile().id(), profile.id());
}

/// Tests r1 m4, Codex r1 7: non-default prefixes reach a loaded handle's profile, and two loads
/// that differ in one prefix have different ids.
#[test]
fn a_loaded_profile_names_its_prefixes() {
    let dir = tiny_dir();
    let mut config = dir.config.clone();
    config.query_prefix = "q: ".into();
    config.document_prefix = "d: ".into();
    let e = load_within_timeout(dir.path(), config.clone()).unwrap();
    let p = e.profile();
    assert_eq!((p.query_prefix(), p.document_prefix()), ("q: ", "d: "));
    let doc = e.with_purpose(EmbedPurpose::Document);
    assert_eq!(doc.profile().purpose(), EmbedPurpose::Document);
    assert_eq!(doc.profile().document_prefix(), "d: ");
    for change in [
        |c: &mut GemmaConfig| c.query_prefix.push('x'),
        |c: &mut GemmaConfig| c.document_prefix.push('x'),
    ] {
        let mut other = config.clone();
        change(&mut other);
        let o = load_within_timeout(dir.path(), other).unwrap();
        assert_ne!(o.profile().id(), p.id());
    }
}

/// Tests r2 m4: `RecordingEmbedder::gemma` records under the handle's own profile (purpose,
/// prefixes): the marker, the vector and replay agree, and the other purpose's profile is
/// refused.
#[test]
fn gemma_recorder_uses_the_handles_profile() {
    use crate::{PROFILE_MARKER, RecordError, RecordedEmbedder, RecordingEmbedder};
    let dir = tiny_dir();
    let mut config = dir.config.clone();
    config.query_prefix = "q: ".into();
    config.document_prefix = "d: ".into();
    let query = load_within_timeout(dir.path(), config).unwrap();
    let doc = query.with_purpose(EmbedPurpose::Document);
    assert_ne!(doc.profile().id(), query.profile().id());
    let tmp = temp_dir();
    let rec = RecordingEmbedder::gemma(&doc, tmp.path()).unwrap();
    assert_eq!(rec.profile_id(), &doc.profile().id());
    assert_eq!(rec.dim(), doc.dim());
    let v = rec.embed(&["hello"]).unwrap();
    assert_eq!(
        std::fs::read_to_string(tmp.path().join(PROFILE_MARKER)).unwrap(),
        format!("{}\n", doc.profile().id())
    );
    assert_eq!(v[0].as_slice(), doc.embed_one("hello").unwrap().as_slice());
    let replay = RecordedEmbedder::open(tmp.path(), &doc.profile()).unwrap();
    assert_eq!(
        replay.embed(&["hello"]).unwrap()[0].as_slice(),
        v[0].as_slice()
    );
    assert!(matches!(
        RecordedEmbedder::open(tmp.path(), &query.profile()).map(drop),
        Err(EmbedError::Record(RecordError::ProfileMismatch { .. }))
    ));
    assert!(matches!(
        RecordingEmbedder::gemma(&query, tmp.path()).map(drop),
        Err(EmbedError::Record(RecordError::ProfileMismatch { .. }))
    ));
}

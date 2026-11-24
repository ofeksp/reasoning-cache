use super::*;
use std::sync::mpsc;
use std::time::Duration;

use tempfile::TempDir;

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
fn chain(e: &EmbedError) -> String {
    let mut out = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        out.push_str(": ");
        out.push_str(&s.to_string());
        src = s.source();
    }
    out
}

fn pinned(entries: &[(&str, &str)]) -> GemmaConfig {
    entries.iter().fold(GemmaConfig::default(), |c, (f, h)| {
        c.with_sha256(f, h).unwrap()
    })
}

/// The error of the crate-private verified loader, which `from_dir` no longer reaches
/// (D49). Every case below fails before ONNX Runtime is touched.
fn load_err(dir: &Path, config: GemmaConfig) -> String {
    chain(&GemmaEmbedder::load_verified(dir, config).unwrap_err())
}

/// Runs `from_dir` on another thread, so a call that blocks (e.g. opening a FIFO)
/// fails the test instead of hanging it.
fn from_dir_within_timeout(dir: &Path, config: GemmaConfig) -> EmbedError {
    let (tx, rx) = mpsc::channel();
    let dir = dir.to_owned();
    std::thread::spawn(move || {
        let _ = tx.send(GemmaEmbedder::from_dir(dir, config).map(|_| ()));
    });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("from_dir blocked")
        .expect_err("from_dir must refuse while the backend is disabled")
}

fn assert_disabled(err: &EmbedError) {
    assert!(matches!(err, EmbedError::BackendDisabled), "{}", chain(err));
    let msg = err.to_string();
    assert!(msg.contains("D33") && msg.contains("D49"), "{msg}");
}

#[test]
fn from_dir_is_disabled_for_an_empty_or_missing_dir() {
    let tmp = temp_dir();
    let all = pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)]);
    assert_disabled(&from_dir_within_timeout(tmp.path(), all.clone()));
    assert_disabled(&from_dir_within_timeout(tmp.path(), GemmaConfig::default()));
    let missing = tmp.path().join("does-not-exist");
    assert_disabled(&from_dir_within_timeout(&missing, all));
    assert!(!missing.exists());
}

#[test]
fn from_dir_is_disabled_for_valid_pinned_files() {
    // Files that would pass every pin check, plus external weights: still refused,
    // and refused as disabled, not as a tokenizer or ONNX error.
    let tmp = temp_dir();
    for f in [MODEL_FILE, TOKENIZER_FILE, MODEL_DATA_FILE] {
        std::fs::write(tmp.path().join(f), b"abc").unwrap();
    }
    let all = pinned(&[
        (MODEL_FILE, ABC_SHA256),
        (TOKENIZER_FILE, ABC_SHA256),
        (MODEL_DATA_FILE, ABC_SHA256),
    ]);
    assert_disabled(&from_dir_within_timeout(tmp.path(), all));
}

#[cfg(unix)]
#[test]
fn from_dir_is_disabled_without_touching_a_fifo() {
    // A FIFO under a pinned name: opening it for reading would block forever, so
    // returning at all shows nothing in the directory was opened (M2-triage m4).
    let tmp = temp_dir();
    std::fs::write(tmp.path().join(TOKENIZER_FILE), b"abc").unwrap();
    let fifo = tmp.path().join(MODEL_FILE);
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let all = pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)]);
    assert_disabled(&from_dir_within_timeout(tmp.path(), all));
}

#[test]
fn from_dir_still_validates_the_config_first() {
    let tmp = temp_dir();
    let err = GemmaEmbedder::from_dir(
        tmp.path(),
        GemmaConfig {
            dim: 100,
            ..GemmaConfig::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, EmbedError::InvalidDimension(100)));
    let err = GemmaEmbedder::from_dir(
        tmp.path(),
        GemmaConfig {
            max_batch_tokens: 100,
            ..GemmaConfig::default()
        },
    )
    .unwrap_err();
    assert!(chain(&err).contains("max_batch_tokens"), "{}", chain(&err));
    // Equal limits are valid: the config passes, and only the D49 refusal remains.
    let equal = GemmaConfig {
        max_tokens: 4096,
        max_batch_tokens: 4096,
        ..GemmaConfig::default()
    };
    assert_disabled(&GemmaEmbedder::from_dir(tmp.path(), equal).unwrap_err());
}

#[test]
fn missing_model_dir_is_an_error() {
    let all = pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)]);
    let tmp = temp_dir();
    let dir = tmp.path().join("does-not-exist");
    let err = GemmaEmbedder::load_verified(&dir, all.clone()).unwrap_err();
    assert!(matches!(err, EmbedError::Backend(_)));
    assert!(chain(&err).contains("not found"), "{}", chain(&err));
    // Nothing was created (no download, no directory).
    assert!(!dir.exists());

    // `dir` is a regular file.
    let file_dir = tmp.path().join("plain");
    std::fs::write(&file_dir, b"abc").unwrap();
    assert!(load_err(&file_dir, all.clone()).contains("not a directory"));

    // Tokenizer present, model missing; and model present, tokenizer missing.
    let empty = temp_dir();
    std::fs::write(empty.path().join(TOKENIZER_FILE), b"abc").unwrap();
    let err = load_err(empty.path(), all.clone());
    assert!(
        err.contains(&format!("{MODEL_FILE} in ")) && err.contains("not found"),
        "{err}"
    );
    let no_tok = temp_dir();
    std::fs::write(no_tok.path().join(MODEL_FILE), b"abc").unwrap();
    let err = load_err(no_tok.path(), all.clone());
    assert!(
        err.contains(&format!("{TOKENIZER_FILE} in ")) && err.contains("not found"),
        "{err}"
    );

    // `model.onnx` is a directory.
    let as_dir = temp_dir();
    std::fs::create_dir(as_dir.path().join(MODEL_FILE)).unwrap();
    std::fs::write(as_dir.path().join(TOKENIZER_FILE), b"abc").unwrap();
    let err = load_err(as_dir.path(), all);
    assert!(
        err.contains(&format!("{MODEL_FILE} in ")) && err.contains("not found"),
        "{err}"
    );
}

#[test]
fn checksum_mismatch_is_an_error() {
    let tmp = temp_dir();
    let dir = tmp.path();
    for f in [MODEL_FILE, TOKENIZER_FILE, MODEL_DATA_FILE] {
        std::fs::write(dir.join(f), b"abc").unwrap();
    }
    let bad = "0".repeat(64);
    // A wrong digest for each file in turn.
    for wrong in [MODEL_FILE, TOKENIZER_FILE, MODEL_DATA_FILE] {
        let entries: Vec<(&str, &str)> = [MODEL_FILE, TOKENIZER_FILE, MODEL_DATA_FILE]
            .into_iter()
            .map(|f| (f, if f == wrong { bad.as_str() } else { ABC_SHA256 }))
            .collect();
        let err = load_err(dir, pinned(&entries));
        assert!(
            err.contains(&format!("checksum mismatch for {wrong}")),
            "{err}"
        );
    }

    // A required file without a pinned digest.
    let err = load_err(dir, pinned(&[(MODEL_FILE, ABC_SHA256)]));
    assert!(
        err.contains(&format!("no pinned SHA-256 for {TOKENIZER_FILE}")),
        "{err}"
    );

    // Any unpinned regular file (here the external weights) is refused.
    let two = pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)]);
    let err = load_err(dir, two);
    assert!(
        err.contains(&format!("unpinned file \"{MODEL_DATA_FILE}\"")),
        "{err}"
    );
}

/// Correct digests pass (one pinned in upper case) and each verified file comes back in its
/// own field; a `*.part` download in progress is ignored.
#[test]
fn verified_files_come_back_in_their_own_fields() {
    let tmp = temp_dir();
    let dir = tmp.path();
    for (f, bytes) in [
        (MODEL_FILE, "model"),
        (TOKENIZER_FILE, "tokenizer"),
        (MODEL_DATA_FILE, "weights"),
    ] {
        std::fs::write(dir.join(f), bytes).unwrap();
    }
    std::fs::write(dir.join("model.onnx_data.part"), b"partial").unwrap();
    // `shasum -a 256` of each file's contents.
    let config = pinned(&[
        (
            MODEL_FILE,
            "9372c470eeadd5ecd9c3c74c2b3cb633f8e2f2fad799250a0f70d652b6b825e4",
        ),
        (
            TOKENIZER_FILE,
            "5F97E3774C51EDD1D63706C2EC3826C564A067794770CDAB0F8C4797971CACF9",
        ),
        (
            MODEL_DATA_FILE,
            "9a129038d9a00aed0cf6a7ea059ca50a813449061ab87848cf1a13eafdf33b2c",
        ),
    ]);
    let files = load::read_model_dir(dir, config.sha256(), config.max_file_bytes).unwrap();
    assert_eq!(files.model, b"model");
    assert_eq!(files.tokenizer, b"tokenizer");
    let weights: Arc<[u8]> = Arc::from(b"weights".as_slice());
    assert_eq!(files.external, [(MODEL_DATA_FILE.to_owned(), weights)]);
}

/// Verified files go on to the tokenizer: a bogus `tokenizer.json` is its error, before ONNX
/// Runtime is touched.
#[test]
fn a_verified_bogus_tokenizer_is_an_error() {
    let tmp = temp_dir();
    for f in [MODEL_FILE, TOKENIZER_FILE] {
        std::fs::write(tmp.path().join(f), b"abc").unwrap();
    }
    let both = pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)]);
    let err = load_err(tmp.path(), both);
    assert!(
        !err.contains("checksum") && !err.contains("unpinned"),
        "{err}"
    );
    assert!(err.contains("tokenizer.json is not JSON"), "{err}");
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
            GemmaConfig::default().with_sha256(MODEL_FILE, hex).is_err(),
            "{hex}"
        );
    }
    let c = GemmaConfig::default()
        .with_sha256(MODEL_FILE, &ABC_SHA256.to_uppercase())
        .unwrap();
    assert_eq!(c.sha256()[MODEL_FILE], ABC_SHA256);
}

#[test]
fn checksum_file_parses_and_rejects_placeholders() {
    let tmp = temp_dir();
    let dir = tmp.path();
    let sums = dir.join("model.sha256");
    let upper = ABC_SHA256.to_uppercase();
    std::fs::write(
        &sums,
        format!("# comment\r\n\r\n{upper}  {MODEL_FILE}\r\n{ABC_SHA256} *{TOKENIZER_FILE}\r\n"),
    )
    .unwrap();
    let config = GemmaConfig::default().with_checksum_file(&sums).unwrap();
    assert_eq!(config.sha256().len(), 2);
    assert_eq!(config.sha256()[MODEL_FILE], ABC_SHA256);
    assert_eq!(config.sha256()[TOKENIZER_FILE], ABC_SHA256);

    for bad in [
        format!("PLACEHOLDER_FILL_IN  {MODEL_FILE}\n"),
        format!("{}  {MODEL_FILE}\n", &ABC_SHA256[1..]),
        format!("{}  {MODEL_FILE}\n", "g".repeat(64)),
        format!("{ABC_SHA256}  ../escape.onnx\n"),
        format!("{ABC_SHA256}  ..\\x\n"),
        format!("{ABC_SHA256}\n"),
    ] {
        std::fs::write(&sums, &bad).unwrap();
        assert!(
            GemmaConfig::default().with_checksum_file(&sums).is_err(),
            "{bad}"
        );
    }
    assert!(
        GemmaConfig::default()
            .with_checksum_file(dir.join("absent"))
            .is_err()
    );

    // The shipped file still holds placeholders, so it must be rejected.
    let shipped =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/embeddinggemma-2.sha256");
    let err = GemmaConfig::default()
        .with_checksum_file(shipped)
        .unwrap_err();
    assert!(chain(&err).contains("placeholder"), "{}", chain(&err));
}

#[test]
fn truncation_dim_is_configurable() {
    assert_eq!(GemmaConfig::default().dim, crate::EMBEDDING_DIM);
    for dim in [768, 512, 256, 128] {
        assert_eq!(GemmaConfig::default().with_dim(dim).unwrap().dim, dim);
    }
    for dim in [0, 100, 769, 1024] {
        assert!(matches!(
            GemmaConfig::default().with_dim(dim),
            Err(EmbedError::InvalidDimension(d)) if d == dim
        ));
    }

    // Matryoshka: keep the first `dim` components, then L2-normalise.
    let pooled: Vec<f32> = (1..=8_u8).map(f32::from).collect();
    let pooling = Pooling::ModelOutput("sentence_embedding".into());
    let out = postprocess(&pooling, 2, &pooled, &[2, 4], &[1; 8]).unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[0], Embedding::new(vec![1.0, 2.0]).unwrap());
    assert_eq!(out[1], Embedding::new(vec![5.0, 6.0]).unwrap());
    // dim larger than the model's hidden size is an error, not a panic.
    assert!(postprocess(&pooling, 8, &pooled, &[2, 4], &[1; 8]).is_err());
    // Shape inconsistent with the buffer is an error.
    assert!(postprocess(&pooling, 2, &pooled, &[3, 4], &[1; 8]).is_err());
}

#[test]
fn mean_pooling_ignores_padding() {
    // batch 2, seq 2, hidden 2. Row 1's second token is padding.
    let hidden = [1.0, 3.0, 3.0, 5.0, 2.0, 2.0, 100.0, -100.0];
    let pooling = Pooling::Mean("last_hidden_state".into());
    let out = postprocess(&pooling, 2, &hidden, &[2, 2, 2], &[1, 1, 1, 0]).unwrap();
    assert_eq!(out[0], Embedding::new(vec![2.0, 4.0]).unwrap());
    assert_eq!(out[1], Embedding::new(vec![2.0, 2.0]).unwrap());
    // Mask length must match batch × seq.
    assert!(postprocess(&pooling, 2, &hidden, &[2, 2, 2], &[1, 1, 1]).is_err());
}

#[test]
fn masked_mean_on_raw_values() {
    // seq 3, hidden 2; only the middle token counts.
    let tokens = [1.0, 2.0, 10.0, 20.0, 5.0, 7.0];
    assert_eq!(masked_mean(&tokens, &[0, 1, 0], 2), [10.0, 20.0]);
    assert_eq!(masked_mean(&tokens, &[1, 0, 1], 2), [3.0, 4.5]);
    assert_eq!(
        masked_mean(&tokens, &[1, 1, 1], 2),
        [16.0 / 3.0, 29.0 / 3.0]
    );
    // An all-zero mask gives zeros (no division by zero, no panic).
    assert_eq!(masked_mean(&tokens, &[0, 0, 0], 2), [0.0, 0.0]);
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
const GEMMA_LIKE: &str = r#"{
  "version": "1.0", "truncation": null, "padding": null, "added_tokens": [
    {"id": 3, "content": "<bos>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true},
    {"id": 4, "content": "<eos>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true},
    {"id": 10, "content": "<pad>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true}],
  "normalizer": null,
  "pre_tokenizer": {"type": "WhitespaceSplit"},
  "post_processor": {"type": "TemplateProcessing",
    "single": [{"SpecialToken": {"id": "<bos>", "type_id": 0}}, {"Sequence": {"id": "A", "type_id": 0}}, {"SpecialToken": {"id": "<eos>", "type_id": 0}}],
    "pair": [{"SpecialToken": {"id": "<bos>", "type_id": 0}}, {"Sequence": {"id": "A", "type_id": 0}}, {"SpecialToken": {"id": "<eos>", "type_id": 0}},
             {"SpecialToken": {"id": "<bos>", "type_id": 1}}, {"Sequence": {"id": "B", "type_id": 1}}, {"SpecialToken": {"id": "<eos>", "type_id": 1}}],
    "special_tokens": {"<bos>": {"id": "<bos>", "ids": [3], "tokens": ["<bos>"]}, "<eos>": {"id": "<eos>", "ids": [4], "tokens": ["<eos>"]}}},
  "decoder": null,
  "model": {"type": "BPE", "dropout": null, "unk_token": null, "continuing_subword_prefix": null,
    "end_of_word_suffix": null, "fuse_unk": false, "byte_fallback": false, "ignore_merges": false,
    "vocab": {"a": 0, "b": 1, "ab": 2, "<bos>": 3, "<eos>": 4, "<": 5, "e": 6, "o": 7, "s": 8, ">": 9,
              "<pad>": 10, "é": 12},
    "merges": [["a", "b"]]}
}"#;

fn tokenizer(max_tokens: usize) -> TextTokenizer {
    TextTokenizer::from_json(GEMMA_LIKE.as_bytes(), max_tokens).unwrap()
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
    assert!(TextTokenizer::from_json(GEMMA_LIKE.as_bytes(), 2).is_err());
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
    let mut v: serde_json::Value = serde_json::from_str(GEMMA_LIKE).unwrap();
    let load = |v: &serde_json::Value| TextTokenizer::from_json(v.to_string().as_bytes(), 16);
    assert!(load(&v).is_ok());
    // An unsupported post-processor is an error, not silently ignored.
    v["post_processor"]["type"] = "BertProcessing".into();
    assert!(load(&v).is_err());
    // No pad token is an error.
    let mut v: serde_json::Value = serde_json::from_str(GEMMA_LIKE).unwrap();
    v["added_tokens"]
        .as_array_mut()
        .unwrap()
        .retain(|t| t["content"] != "<pad>");
    assert!(load(&v).is_err());
    // `padding.pad_id` wins over `<pad>`.
    let mut v: serde_json::Value = serde_json::from_str(GEMMA_LIKE).unwrap();
    v["padding"] = serde_json::json!({"strategy": "BatchLongest", "direction": "Right",
        "pad_to_multiple_of": null, "pad_id": 1, "pad_type_id": 0, "pad_token": "b"});
    let got = load(&v).unwrap().tokenize(&strings(&["ab", ""])).unwrap();
    assert_eq!(got.ids, [3, 2, 4, 3, 4, 1]);
    // A template special token without ids is an error.
    let mut v: serde_json::Value = serde_json::from_str(GEMMA_LIKE).unwrap();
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

#[test]
fn oversized_pinned_file_is_an_error() {
    let tmp = temp_dir();
    let dir = tmp.path();
    for f in [MODEL_FILE, TOKENIZER_FILE] {
        std::fs::write(dir.join(f), b"abc").unwrap();
    }
    let config = GemmaConfig {
        max_file_bytes: 2,
        ..pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)])
    };
    let err = load_err(dir, config);
    assert!(err.contains("exceeds max_file_bytes 2"), "{err}");
    let config = GemmaConfig {
        max_batch_tokens: 100,
        ..GemmaConfig::default()
    };
    assert!(load_err(dir, config).contains("max_batch_tokens"));
}

/// The real model directory (`ARC_GEMMA_DIR`, default `models/embeddinggemma-2` at the
/// workspace root) is refused like any other while the backend is disabled (D49). The
/// paraphrase test that used to run here returns with the candle backend (D33).
#[test]
#[ignore = "ONNX backend disabled by D49: asserts that real weights in models/ are refused"]
fn real_model_dir_is_refused_while_backend_disabled() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = std::env::var_os("ARC_GEMMA_DIR")
        .map_or_else(|| root.join("models/embeddinggemma-2"), PathBuf::from);
    assert_disabled(&from_dir_within_timeout(&dir, GemmaConfig::default()));
}

/// Token ids for the official `google/embeddinggemma-2` `tokenizer.json` (HF commit
/// f9972ac22e696a105c482202646979e33e4b5a1e), checked against Python `tokenizers`
/// 0.23.3 `encode(text, add_special_tokens=True)`. The last case deliberately differs
/// (D21): Hugging Face turns a literal `<eos>` in the text into the control token
/// (`[2, 1, 1]`), while we encode it as plain text so that user or LLM-generated text
/// cannot inject control tokens. Literal special tokens were the only 2/21 differences
/// from the reference in PR #14.
#[test]
#[ignore = "needs models/embeddinggemma-2/tokenizer.json"]
#[allow(clippy::unreadable_literal)] // token ids, copied verbatim from the reference
fn golden_ids_match_reference_tokenizer() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sums = std::fs::read_to_string(root.join("config/embeddinggemma-2.sha256")).unwrap();
    assert!(sums.contains(&format!("{TOKENIZER_SHA256}  {TOKENIZER_FILE}")));
    let bytes = std::fs::read(root.join("models/embeddinggemma-2").join(TOKENIZER_FILE)).unwrap();
    assert_eq!(load::sha256_hex(&bytes), TOKENIZER_SHA256);
    let t = TextTokenizer::from_json(&bytes, 2048).unwrap();
    let cases: [(&str, &[i64]); 6] = [
        (
            "The quick brown fox jumps over the lazy dog.",
            &[
                2, 818, 3823, 8864, 37423, 38167, 1024, 506, 31770, 4799, 236761, 1,
            ],
        ),
        (
            "Natalia sold clips to 48 of her friends in April, and then she sold half as many \
             clips in May. How many clips did Natalia sell altogether in April and May?",
            &[
                2, 91516, 722, 5463, 35381, 531, 236743, 236812, 236828, 529, 1116, 4690, 528,
                5365, 236764, 532, 1299, 1304, 5463, 3746, 618, 1551, 35381, 528, 3353, 236761,
                2088, 1551, 35381, 1602, 123807, 6739, 29654, 528, 5365, 532, 3353, 236881, 1,
            ],
        ),
        (
            "Emoji test 😀🚀👍🏽 and flags 🇮🇱",
            &[
                2, 127268, 1594, 163543, 242015, 240493, 242713, 532, 22680, 236743, 244178,
                247177, 1,
            ],
        ),
        (
            "日本語のテキストを埋め込みます。",
            &[
                2, 94951, 236945, 95830, 237051, 241003, 237505, 40058, 2966, 236924, 1,
            ],
        ),
        ("", &[2, 1]),
        ("<eos>", &[2, 236820, 211827, 236813, 1]),
    ];
    for (text, want) in cases {
        let got = t.tokenize(&[text.to_owned()]).unwrap();
        assert_eq!(got.ids, want, "{text:?}");
    }
    // Truncation at max_tokens = 8 keeps <bos> and <eos> (reference: truncation 8).
    let short = TextTokenizer::from_json(&bytes, 8).unwrap();
    let text = "Natalia sold clips to 48 of her friends in April, and then she sold half as \
                many clips in May.";
    let got = short.tokenize(&[text.to_owned()]).unwrap();
    assert_eq!(got.ids, [2, 91516, 722, 5463, 35381, 531, 236743, 1]);
}

/// SHA-256 of that `tokenizer.json` (also pinned in `config/embeddinggemma-2.sha256`).
const TOKENIZER_SHA256: &str = "4d777ef5bdc1aa36227abdfb77c3e49e7b9c892d16e1b6bda41c393504828be4";

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// SHA-256 of the bytes `abc` (FIPS 180-2 test vector).
const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

/// A fresh, empty directory under the system temp dir.
fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "arc-embed-gemma-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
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

fn load_err(dir: &Path, config: GemmaConfig) -> String {
    chain(&GemmaEmbedder::from_dir(dir, config).unwrap_err())
}

#[test]
fn missing_model_dir_is_an_error() {
    let all = pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)]);
    let dir = temp_dir("missing").join("does-not-exist");
    let err = GemmaEmbedder::from_dir(&dir, all.clone()).unwrap_err();
    assert!(matches!(err, EmbedError::Backend(_)));
    assert!(chain(&err).contains("not found"), "{}", chain(&err));
    // Nothing was created (no download, no directory).
    assert!(!dir.exists());

    // `dir` is a regular file.
    let file_dir = temp_dir("file").join("plain");
    std::fs::write(&file_dir, b"abc").unwrap();
    assert!(load_err(&file_dir, all.clone()).contains("not a directory"));

    // Tokenizer present, model missing; and model present, tokenizer missing.
    let empty = temp_dir("empty");
    std::fs::write(empty.join(TOKENIZER_FILE), b"abc").unwrap();
    let err = load_err(&empty, all.clone());
    assert!(
        err.contains(&format!("{MODEL_FILE} in ")) && err.contains("not found"),
        "{err}"
    );
    let no_tok = temp_dir("notok");
    std::fs::write(no_tok.join(MODEL_FILE), b"abc").unwrap();
    let err = load_err(&no_tok, all.clone());
    assert!(
        err.contains(&format!("{TOKENIZER_FILE} in ")) && err.contains("not found"),
        "{err}"
    );

    // `model.onnx` is a directory.
    let as_dir = temp_dir("asdir");
    std::fs::create_dir(as_dir.join(MODEL_FILE)).unwrap();
    std::fs::write(as_dir.join(TOKENIZER_FILE), b"abc").unwrap();
    let err = load_err(&as_dir, all);
    assert!(
        err.contains(&format!("{MODEL_FILE} in ")) && err.contains("not found"),
        "{err}"
    );
}

#[test]
fn checksum_mismatch_is_an_error() {
    let dir = temp_dir("digests");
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
        let err = load_err(&dir, pinned(&entries));
        assert!(
            err.contains(&format!("checksum mismatch for {wrong}")),
            "{err}"
        );
    }

    // A required file without a pinned digest.
    let err = load_err(&dir, pinned(&[(MODEL_FILE, ABC_SHA256)]));
    assert!(
        err.contains(&format!("no pinned SHA-256 for {TOKENIZER_FILE}")),
        "{err}"
    );

    // Any unpinned regular file (here the external weights) is refused.
    let two = pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)]);
    let err = load_err(&dir, two);
    assert!(
        err.contains(&format!("unpinned file \"{MODEL_DATA_FILE}\"")),
        "{err}"
    );

    // Correct digests pass; a `*.part` download in progress is ignored. Loading then
    // fails on the bogus tokenizer, as an error and before ONNX Runtime is touched.
    std::fs::write(dir.join("model.onnx_data.part"), b"partial").unwrap();
    let all = pinned(&[
        (MODEL_FILE, ABC_SHA256),
        (TOKENIZER_FILE, &ABC_SHA256.to_uppercase()),
        (MODEL_DATA_FILE, ABC_SHA256),
    ]);
    let err = load_err(&dir, all);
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
    let dir = temp_dir("sums");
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
    assert_eq!(
        prefixed(&config, EmbedPurpose::Query, &["x", ""]),
        ["Q: x", "Q: "]
    );
    assert_eq!(prefixed(&config, EmbedPurpose::Document, &["x"]), ["D: x"]);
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
    let dir = temp_dir("size");
    for f in [MODEL_FILE, TOKENIZER_FILE] {
        std::fs::write(dir.join(f), b"abc").unwrap();
    }
    let config = GemmaConfig {
        max_file_bytes: 2,
        ..pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)])
    };
    let err = load_err(&dir, config);
    assert!(err.contains("exceeds max_file_bytes 2"), "{err}");
    let config = GemmaConfig {
        max_batch_tokens: 100,
        ..GemmaConfig::default()
    };
    assert!(load_err(&dir, config).contains("max_batch_tokens"));
}

/// Model directory for the real-model test (`ARC_GEMMA_DIR`, default
/// `models/embeddinggemma-2` at the workspace root).
fn real_model() -> GemmaEmbedder {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = std::env::var_os("ARC_GEMMA_DIR")
        .map_or_else(|| root.join("models/embeddinggemma-2"), PathBuf::from);
    let config = GemmaConfig::default()
        .with_checksum_file(root.join("config/embeddinggemma-2.sha256"))
        .unwrap();
    GemmaEmbedder::from_dir(dir, config).unwrap()
}

#[test]
#[ignore = "needs model weights in models/ (scripts/fetch-model.sh) and ONNX Runtime"]
fn paraphrases_closer_than_unrelated() {
    let e = real_model();
    assert_eq!(e.dim(), 768);
    assert_eq!(e.embed(&[]).unwrap().len(), 0);
    let v = e
        .embed(&[
            "How long is the hypotenuse of a right triangle with legs 3 and 4?",
            "A right triangle has sides 3 and 4; find the length of its longest side.",
            "What is the capital city of France?",
        ])
        .unwrap();
    assert!(v.iter().all(|x| x.dim() == e.dim()));
    let paraphrase = v[0].dot(&v[1]).unwrap();
    let unrelated = v[0].dot(&v[2]).unwrap();
    assert!(paraphrase > unrelated, "{paraphrase} <= {unrelated}");

    let doc = e.with_purpose(EmbedPurpose::Document);
    assert_eq!(doc.embed_one("x").unwrap().dim(), e.dim());
    // A second load in the same process reuses the ONNX Runtime environment.
    assert_eq!(real_model().embed_one("x").unwrap().dim(), e.dim());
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

//! EmbeddingGemma 2 backend for [`Embedder`], running in-process on CPU via ONNX
//! Runtime (paper §2.2.2 and §3.4: EmbeddingGemma, 768-d; decisions D3, D10, D21).
//!
//! **Disabled (D49):** [`GemmaEmbedder::from_dir`] always fails with
//! [`EmbedError::BackendDisabled`] until the candle backend (D33) replaces this one, so
//! no ONNX model is ever loaded (the loader lacks the D3 external-data gate). The
//! crate-private loader, checksum, tokenizer and pooling code below stays compiled and
//! tested for the candle backend to reuse.
//!
//! The library never downloads anything: `scripts/fetch-model.sh` puts the ONNX export
//! and `tokenizer.json` under `models/`, and the private loader reads every file once,
//! checks it against a pinned SHA-256, and loads from those same bytes. ONNX Runtime
//! would be loaded at run time (`ort`'s `load-dynamic`) from an absolute,
//! permission-checked path (see `load`), so nothing is fetched at build time either.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ort::session::Session;
use ort::value::Tensor;

use crate::embedder::{EmbedError, Embedder, Embedding};

mod load;
#[cfg(test)]
mod tests;
mod tokenize;

use load::backend_err;
use tokenize::{TextTokenizer, Tokens};

/// ONNX graph file inside the model directory.
pub const MODEL_FILE: &str = "model.onnx";
/// External weights of the ONNX graph, if the export has them. Like every other
/// file in the model directory, it must be pinned.
pub const MODEL_DATA_FILE: &str = "model.onnx_data";
/// Hugging Face tokenizer file inside the model directory.
pub const TOKENIZER_FILE: &str = "tokenizer.json";

/// Matryoshka dimensions EmbeddingGemma 2 is trained for (model card; D3 notes).
pub const MATRYOSHKA_DIMS: [usize; 4] = [768, 512, 256, 128];

/// The model card's sentence-similarity prompt, the default for both purposes (D21).
const SIMILARITY_PREFIX: &str = "task: sentence similarity | query: ";

/// Which side of a retrieval pair a text is on; selects the task prefix (D21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EmbedPurpose {
    /// A search query (default): prefixed with [`GemmaConfig::query_prefix`].
    #[default]
    Query,
    /// A stored document: prefixed with [`GemmaConfig::document_prefix`].
    Document,
}

/// How the per-text vector is read from the ONNX outputs (D21).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pooling {
    /// The graph already pools (and projects, like the model card's
    /// sentence-transformers pipeline): the named output is `[batch, hidden]`.
    ModelOutput(String),
    /// Masked mean over the named `[batch, seq, hidden]` output. Only for exports
    /// without the pooling head; it skips the card's projection layer.
    Mean(String),
}

/// Configuration of a [`GemmaEmbedder`]. Defaults follow the model card (D21).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct GemmaConfig {
    /// Output dimension (Matryoshka truncation, then L2-normalisation). One of
    /// [`MATRYOSHKA_DIMS`]; default 768 (D3). Set it with [`GemmaConfig::with_dim`].
    pub dim: usize,
    /// Prefix for [`EmbedPurpose::Query`] texts. Default: the card's symmetric
    /// sentence-similarity prompt, because IS1/`load` match descriptions against
    /// descriptions (D21). For asymmetric search use `task: search result | query: `.
    pub query_prefix: String,
    /// Prefix for [`EmbedPurpose::Document`] texts. Default: the same similarity
    /// prompt; for asymmetric search use `title: none | text: `.
    pub document_prefix: String,
    /// Prefix used by [`Embedder::embed`]; see also [`GemmaEmbedder::with_purpose`].
    pub purpose: EmbedPurpose,
    /// Where the vector comes from in the ONNX outputs.
    pub pooling: Pooling,
    /// Tokens per text, specials included; longer texts are truncated. The model
    /// accepts 8192; the default 2048 bounds CPU time and memory.
    pub max_tokens: usize,
    /// Most texts per [`Embedder::embed`] call; larger batches are an error.
    pub max_batch: usize,
    /// Most padded tokens (`rows × longest row`) per ONNX run. `embed` sorts texts by
    /// length and splits them into sub-batches within this budget, which bounds the
    /// activation memory. Must be at least `max_tokens`. Default 16384.
    pub max_batch_tokens: usize,
    /// Largest model-directory file read into memory. Default 8 GiB.
    pub max_file_bytes: u64,
    /// Absolute path of the ONNX Runtime (>= 1.22) shared library; `None` uses
    /// `ORT_DYLIB_PATH`. It must not be group/world-writable and must be owned by the
    /// current user or root, and every ancestor directory must be owned by them and
    /// not writable by others unless sticky (POSIX modes only; macOS ACLs are not
    /// checked). One runtime per process: the first load wins, and a later config
    /// naming another library is an error.
    pub ort_dylib: Option<PathBuf>,
    /// Optional pinned SHA-256 of that library, checked before it is loaded.
    pub ort_dylib_sha256: Option<String>,
    /// Intra-op threads; `None` lets ONNX Runtime decide.
    pub intra_threads: Option<usize>,
    /// Pinned lowercase-hex SHA-256 per file name in the model directory; set via
    /// [`GemmaConfig::with_sha256`] or [`GemmaConfig::with_checksum_file`].
    sha256: BTreeMap<String, String>,
}

impl Default for GemmaConfig {
    fn default() -> Self {
        Self {
            dim: crate::EMBEDDING_DIM,
            query_prefix: SIMILARITY_PREFIX.to_owned(),
            document_prefix: SIMILARITY_PREFIX.to_owned(),
            purpose: EmbedPurpose::Query,
            pooling: Pooling::ModelOutput("sentence_embedding".to_owned()),
            max_tokens: 2048,
            max_batch: 256,
            max_batch_tokens: 16_384,
            max_file_bytes: 8 << 30,
            ort_dylib: None,
            ort_dylib_sha256: None,
            intra_threads: None,
            sha256: BTreeMap::new(),
        }
    }
}

impl GemmaConfig {
    /// Sets the output dimension.
    ///
    /// # Errors
    /// [`EmbedError::InvalidDimension`] unless `dim` is one of [`MATRYOSHKA_DIMS`].
    pub fn with_dim(mut self, dim: usize) -> Result<Self, EmbedError> {
        if !MATRYOSHKA_DIMS.contains(&dim) {
            return Err(EmbedError::InvalidDimension(dim));
        }
        self.dim = dim;
        Ok(self)
    }

    /// Pins `file` (a plain name inside the model directory) to a SHA-256 digest.
    ///
    /// # Errors
    /// [`EmbedError::Backend`] if `file` is not a single normal path component or the
    /// digest is not 64 hex digits.
    pub fn with_sha256(mut self, file: &str, hex: &str) -> Result<Self, EmbedError> {
        load::check_file_name(file).map_err(EmbedError::backend)?;
        let hex = load::parse_digest(hex).map_err(EmbedError::backend)?;
        self.sha256.insert(file.to_owned(), hex);
        Ok(self)
    }

    /// Adds pinned digests from a `sha256sum`-format file (`<hex>  <file>` per line;
    /// blank lines and `#` comments are skipped), e.g. `config/embeddinggemma-2.sha256`.
    ///
    /// # Errors
    /// [`EmbedError::Backend`] if the file cannot be read or a line is malformed, as in
    /// [`GemmaConfig::with_sha256`] (an unfilled placeholder is malformed).
    pub fn with_checksum_file(mut self, path: impl AsRef<Path>) -> Result<Self, EmbedError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|e| backend_err(format!("cannot read checksum file {}", path.display()), e))?;
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let at = |e: EmbedError| backend_err(format!("{}:{}", path.display(), n + 1), e);
            let (hex, file) = line
                .split_once(char::is_whitespace)
                .ok_or_else(|| at(EmbedError::backend("expected `<sha256>  <file>`")))?;
            let file = file.trim_start().trim_start_matches('*');
            self = self.with_sha256(file, hex).map_err(at)?;
        }
        Ok(self)
    }

    /// The pinned digests, by file name.
    pub fn sha256(&self) -> &BTreeMap<String, String> {
        &self.sha256
    }

    /// The prefix for `purpose`.
    pub fn prefix(&self, purpose: EmbedPurpose) -> &str {
        match purpose {
            EmbedPurpose::Query => &self.query_prefix,
            EmbedPurpose::Document => &self.document_prefix,
        }
    }
}

/// `texts` with `purpose`'s prefix prepended.
///
/// Each text is first cut, on a char boundary, to the room the tokenizer's input byte
/// cap leaves after the prefix, so a huge text is never copied whole (D49 e). The
/// tokenizer would cut the prefixed string at that same byte, so the tokens do not
/// change. The prefix is trusted operator config and is not bounded here.
fn prefixed(
    config: &GemmaConfig,
    tokenizer: &TextTokenizer,
    purpose: EmbedPurpose,
    texts: &[&str],
) -> Vec<String> {
    let prefix = config.prefix(purpose);
    let room = tokenizer.max_input_bytes().saturating_sub(prefix.len());
    texts
        .iter()
        .map(|t| format!("{prefix}{}", &t[..t.floor_char_boundary(room)]))
        .collect()
}

/// Validates the dimension and batch limits of `config`.
fn validated(config: GemmaConfig) -> Result<GemmaConfig, EmbedError> {
    let dim = config.dim;
    let config = config.with_dim(dim)?;
    if config.max_batch == 0 {
        return Err(EmbedError::backend("max_batch must be at least 1"));
    }
    if config.max_batch_tokens < config.max_tokens {
        return Err(EmbedError::backend(
            "max_batch_tokens must be at least max_tokens",
        ));
    }
    Ok(config)
}

/// Checks the batch size and tokenizes into unpadded rows; `None` for an empty batch.
fn prepare(
    config: &GemmaConfig,
    tokenizer: &TextTokenizer,
    purpose: EmbedPurpose,
    texts: &[&str],
) -> Result<Option<Vec<Vec<i64>>>, EmbedError> {
    if texts.is_empty() {
        return Ok(None);
    }
    if texts.len() > config.max_batch {
        return Err(EmbedError::backend(format!(
            "batch of {} texts exceeds max_batch {}",
            texts.len(),
            config.max_batch
        )));
    }
    tokenizer
        .encode(&prefixed(config, tokenizer, purpose, texts))
        .map(Some)
}

/// Splits row indices into sub-batches whose padded size (`rows × longest`) stays
/// within `budget`. Rows are sorted by length so similar lengths share a batch; a
/// single row longer than `budget` gets a batch of its own.
fn plan_batches(lengths: &[usize], budget: usize) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..lengths.len()).collect();
    order.sort_by_key(|&i| lengths[i]);
    let mut plan = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for i in order {
        // Ascending order: row `i` is the longest of `current` plus itself.
        if !current.is_empty() && (current.len() + 1).saturating_mul(lengths[i]) > budget {
            plan.push(std::mem::take(&mut current));
        }
        current.push(i);
    }
    if !current.is_empty() {
        plan.push(current);
    }
    plan
}

/// Runs `run` on each sub-batch of [`plan_batches`] and returns the outputs in the
/// original row order.
fn run_planned<T>(
    rows: &[Vec<i64>],
    budget: usize,
    mut run: impl FnMut(&[&Vec<i64>]) -> Result<Vec<T>, EmbedError>,
) -> Result<Vec<T>, EmbedError> {
    let lengths: Vec<usize> = rows.iter().map(Vec::len).collect();
    let mut out: Vec<Option<T>> = rows.iter().map(|_| None).collect();
    for indices in plan_batches(&lengths, budget) {
        let batch: Vec<&Vec<i64>> = indices.iter().map(|&i| &rows[i]).collect();
        let results = run(&batch)?;
        if results.len() != indices.len() {
            return Err(EmbedError::BadOutputCount {
                expected: indices.len(),
                got: results.len(),
            });
        }
        for (i, value) in indices.into_iter().zip(results) {
            out[i] = Some(value);
        }
    }
    let got = out.iter().filter(|o| o.is_some()).count();
    out.into_iter()
        .map(|o| {
            o.ok_or(EmbedError::BadOutputCount {
                expected: rows.len(),
                got,
            })
        })
        .collect()
}

/// EmbeddingGemma 2 on CPU via ONNX Runtime (§3.4; D3, D21).
///
/// **Disabled (D49):** the backend is off until the candle backend (D33) replaces it.
/// [`GemmaEmbedder::from_dir`] always fails, so no value of this type can be built; the
/// type and its methods stay public so downstream code keeps compiling.
///
/// Cloning is cheap and shares the loaded model; [`GemmaEmbedder::with_purpose`] gives
/// a handle that uses the other task prefix. `embed` is synchronous and locks the ONNX
/// session, so concurrent calls run one at a time (D10).
#[derive(Clone)]
pub struct GemmaEmbedder {
    config: Arc<GemmaConfig>,
    purpose: EmbedPurpose,
    tokenizer: Arc<TextTokenizer>,
    session: Arc<Mutex<Session>>,
    /// External weights handed to ONNX Runtime by reference; kept alive with it.
    _weights: Arc<Vec<(String, Arc<[u8]>)>>,
}

impl fmt::Debug for GemmaEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GemmaEmbedder")
            .field("config", &self.config)
            .field("purpose", &self.purpose)
            .finish_non_exhaustive()
    }
}

impl GemmaEmbedder {
    /// **Disabled (D49):** always fails with [`EmbedError::BackendDisabled`] until the
    /// candle backend (D33) replaces this ONNX one.
    ///
    /// The configuration is still validated first. The refusal comes before anything
    /// in `dir` is opened or read and before the ONNX Runtime library is loaded or a
    /// session created, whatever `dir` holds and whatever digests `config` pins. The
    /// ONNX loader lacks the D3 external-data gate, so it must not load a model.
    ///
    /// Never downloads anything.
    ///
    /// # Errors
    /// [`EmbedError::InvalidDimension`] for a bad `config.dim`, [`EmbedError::Backend`]
    /// for inconsistent batch limits, otherwise [`EmbedError::BackendDisabled`].
    pub fn from_dir(dir: impl AsRef<Path>, config: GemmaConfig) -> Result<Self, EmbedError> {
        // `dir` is deliberately never touched (D49 a).
        let _ = dir;
        validated(config)?;
        Err(EmbedError::BackendDisabled)
    }

    /// The loader `from_dir` ran before D49, kept for the candle backend (D33) to
    /// reuse: every pinned file is read into memory once, checked against its SHA-256,
    /// and loaded from those bytes; an unpinned regular file in `dir` (other than
    /// `*.part`) is refused; then the ONNX Runtime library is loaded on first use and a
    /// session created. No public path reaches it. Its tests exercise only the checks
    /// that fail before ONNX Runtime is touched.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "D49: the ONNX backend is disabled; kept for the candle backend (D33)"
        )
    )]
    fn load_verified(dir: impl AsRef<Path>, config: GemmaConfig) -> Result<Self, EmbedError> {
        let config = validated(config)?;
        let files = load::read_model_dir(dir.as_ref(), &config.sha256, config.max_file_bytes)?;
        let tokenizer = TextTokenizer::from_json(&files.tokenizer, config.max_tokens)?;
        let session = load::load_session(&config, &files)?;
        Ok(Self {
            purpose: config.purpose,
            config: Arc::new(config),
            tokenizer: Arc::new(tokenizer),
            session: Arc::new(Mutex::new(session)),
            _weights: Arc::new(files.external),
        })
    }

    /// A handle sharing this model that embeds with `purpose`'s prefix.
    #[must_use]
    pub fn with_purpose(&self, purpose: EmbedPurpose) -> Self {
        Self {
            purpose,
            ..self.clone()
        }
    }

    /// The configuration this embedder was loaded with.
    pub fn config(&self) -> &GemmaConfig {
        &self.config
    }
}

impl Embedder for GemmaEmbedder {
    fn dim(&self) -> usize {
        self.config.dim
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        let Some(rows) = prepare(&self.config, &self.tokenizer, self.purpose, texts)? else {
            return Ok(Vec::new());
        };
        run_planned(&rows, self.config.max_batch_tokens, |batch| {
            self.run_batch(self.tokenizer.pad(batch))
        })
    }
}

impl GemmaEmbedder {
    /// Runs one padded sub-batch through the model and pools it.
    fn run_batch(&self, tokens: Tokens) -> Result<Vec<Embedding>, EmbedError> {
        let Tokens {
            ids,
            mask,
            batch,
            seq,
        } = tokens;
        let too_big = |e| backend_err("batch too large", e);
        let shape = [
            i64::try_from(batch).map_err(too_big)?,
            i64::try_from(seq).map_err(too_big)?,
        ];
        let ort_err = |e: ort::Error| backend_err("onnx runtime", e);
        let ids_t = Tensor::from_array((shape, ids)).map_err(ort_err)?;
        let mask_t = Tensor::from_array((shape, mask.clone())).map_err(ort_err)?;

        let mut session = self
            .session
            .lock()
            .map_err(|_| EmbedError::backend("onnx session lock poisoned"))?;
        let outputs = session
            .run(ort::inputs!["input_ids" => ids_t, "attention_mask" => mask_t])
            .map_err(ort_err)?;
        let (Pooling::ModelOutput(name) | Pooling::Mean(name)) = &self.config.pooling;
        let value = outputs
            .get(name)
            .ok_or_else(|| EmbedError::backend(format!("model has no output `{name}`")))?;
        let (out_shape, data) = value.try_extract_tensor::<f32>().map_err(ort_err)?;
        let out = postprocess(
            &self.config.pooling,
            self.config.dim,
            data,
            out_shape,
            &mask,
        )?;
        if out.len() == batch {
            Ok(out)
        } else {
            Err(EmbedError::BadOutputCount {
                expected: batch,
                got: out.len(),
            })
        }
    }
}

/// Pools the raw ONNX output per text, truncates to `dim` (Matryoshka) and
/// L2-normalises (the model card normalises after truncating). `mask` is the
/// `[batch, seq]` attention mask that was fed to the model.
fn postprocess(
    pooling: &Pooling,
    dim: usize,
    output: &[f32],
    shape: &[i64],
    mask: &[i64],
) -> Result<Vec<Embedding>, EmbedError> {
    let bad_shape = || EmbedError::backend(format!("unexpected output shape {shape:?}"));
    let dims: Vec<usize> = shape
        .iter()
        .map(|&d| usize::try_from(d))
        .collect::<Result<_, _>>()
        .map_err(|_| bad_shape())?;
    if dims.iter().product::<usize>() != output.len() {
        return Err(bad_shape());
    }
    let pooled: Vec<Vec<f32>> = match (pooling, dims.as_slice()) {
        (Pooling::ModelOutput(_), &[_, hidden]) if hidden > 0 => {
            output.chunks_exact(hidden).map(<[f32]>::to_vec).collect()
        }
        (Pooling::Mean(_), &[batch, seq, hidden]) if hidden > 0 && seq > 0 => {
            if mask.len() != batch * seq {
                return Err(EmbedError::backend(
                    "attention mask does not match output shape",
                ));
            }
            let rows = output
                .chunks_exact(seq * hidden)
                .zip(mask.chunks_exact(seq));
            rows.map(|(tokens, row_mask)| masked_mean(tokens, row_mask, hidden))
                .collect()
        }
        _ => return Err(bad_shape()),
    };
    pooled
        .into_iter()
        .map(|mut v| {
            if v.len() < dim {
                return Err(EmbedError::DimensionMismatch {
                    expected: dim,
                    got: v.len(),
                });
            }
            v.truncate(dim);
            Embedding::new(v)
        })
        .collect()
}

/// Mean of the `hidden`-wide token vectors in `tokens` whose mask entry is non-zero
/// (all zeros if none is).
fn masked_mean(tokens: &[f32], mask: &[i64], hidden: usize) -> Vec<f32> {
    let mut sum = vec![0.0_f32; hidden];
    let mut count = 0_usize;
    for (token, _) in tokens
        .chunks_exact(hidden)
        .zip(mask)
        .filter(|(_, m)| **m != 0)
    {
        for (s, x) in sum.iter_mut().zip(token) {
            *s += x;
        }
        count += 1;
    }
    #[allow(clippy::cast_precision_loss)] // exact for counts below 2^24 tokens
    let n = count.max(1) as f32;
    for s in &mut sum {
        *s /= n;
    }
    sum
}

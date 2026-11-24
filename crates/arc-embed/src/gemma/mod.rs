//! EmbeddingGemma v1 (`google/embeddinggemma-300m`) backend for [`Embedder`], running
//! in-process on the CPU with candle (paper §3.4: EmbeddingGemma, 768-d, used by §2.1 `load`
//! and §2.2.2 IS1; decisions D10, D21, D33, D59).
//!
//! The library never downloads anything: `scripts/fetch-model.sh` puts the eight pinned model
//! files under `models/`, and [`GemmaEmbedder::from_dir`] reads each of them once, checks it
//! against its pinned SHA-256 and refuses anything else in the directory before parsing a byte
//! (see `load`). The network is a bidirectional Gemma 3 encoder with masked mean pooling and
//! the two Dense layers of the model card's sentence-transformers pipeline (see `model`).

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use crate::embedder::{EmbedError, Embedder, Embedding};

mod load;
mod model;
#[cfg(test)]
mod real_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tiny;
mod tokenize;

use load::backend_err;
pub use load::{CHECKSUM_FILE_MAX_BYTES, MAX_MODEL_DIR_ENTRIES};
use model::{Arch, Model, ModelBytes, candle_err};
use tokenize::{TextTokenizer, Tokens};

use crate::pins::{
    CONFIG_FILE, DENSE1_CONFIG_FILE, DENSE1_WEIGHTS_FILE, DENSE2_CONFIG_FILE, DENSE2_WEIGHTS_FILE,
    MODEL_FILES, POOLING_FILE, TOKENIZER_FILE, WEIGHTS_FILE,
};
use crate::profile::{
    BACKEND_VERSION, DEFAULT_MAX_BATCH, DEFAULT_MAX_BATCH_TOKENS, EmbeddingProfile,
    SIMILARITY_PREFIX,
};
use crate::profile::{EmbedPurpose, MATRYOSHKA_DIMS};

/// Configuration of a [`GemmaEmbedder`], the §3.4 embedder behind §2.1 `load` and §2.2.2 IS1.
/// Defaults follow the model card (D21, D59).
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
    /// Prefix used by [`Embedder::embed`] of the handle this config belongs to: the one
    /// [`GemmaEmbedder::from_dir`] returns, or the one [`GemmaEmbedder::with_purpose`] made
    /// (whose [`GemmaEmbedder::config`] reports its own purpose).
    pub purpose: EmbedPurpose,
    /// Tokens per text, specials included; longer texts are truncated. `None` (default) is
    /// the model's own maximum (`max_position_embeddings`, 2048 for v1), which is also the cap:
    /// a larger value is an error at load.
    pub max_tokens: Option<usize>,
    /// Most texts per [`Embedder::embed`] call; larger batches are an error.
    pub max_batch: usize,
    /// Most padded tokens (`rows × longest row`) per forward pass. `embed` sorts texts by
    /// length and splits them into sub-batches within this budget, which bounds the linear
    /// activations (for v1 the widest, the MLP, is `max_batch_tokens × 1152 × 4` bytes ≈ 75 MB per
    /// tensor at the default). Must be at least the effective `max_tokens`. Default 16384.
    ///
    /// Attention scratch is quadratic in the row length and is bounded separately: scores and
    /// softmax run one row at a time, about `(2 × heads + 1) × max_tokens² × 4` bytes, which for
    /// v1's defaults (3 heads, 2048 tokens) is about 117 MB per call, independent of this budget
    /// (spec Bounds, D59).
    pub max_batch_tokens: usize,
    /// Largest model-directory file read into memory (§3.4 model files). Default 2 GiB (the
    /// largest v1 file is 1.21 GB).
    pub max_file_bytes: u64,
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
            max_tokens: None,
            max_batch: DEFAULT_MAX_BATCH,
            max_batch_tokens: DEFAULT_MAX_BATCH_TOKENS,
            max_file_bytes: 2 << 30,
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
    /// blank lines and `#` comments are skipped), e.g. `config/embeddinggemma-300m.sha256`.
    ///
    /// The file is opened non-blocking, must be a regular file (checked through the handle),
    /// and is read up to [`CHECKSUM_FILE_MAX_BYTES`] (M4/12 residual).
    ///
    /// # Errors
    /// [`EmbedError::ModelFile`] if the file cannot be opened or read, is not a regular file
    /// (a FIFO is refused without blocking) or is over the cap; [`EmbedError::Backend`] if it
    /// is not UTF-8, a line is malformed, as in [`GemmaConfig::with_sha256`], or a file is
    /// pinned twice.
    pub fn with_checksum_file(mut self, path: impl AsRef<Path>) -> Result<Self, EmbedError> {
        let path = path.as_ref();
        let shown = path.display().to_string();
        let bytes = load::read_regular(path, CHECKSUM_FILE_MAX_BYTES, true)
            .map_err(|p| load::file_err(&shown, p))?;
        let text = String::from_utf8(bytes)
            .map_err(|e| backend_err(format!("checksum file {shown} is not UTF-8"), e))?;
        let pins = crate::pins::parse_checksums(&text).map_err(|e| {
            backend_err(
                format!("{shown}:{}", e.line),
                EmbedError::backend(e.message),
            )
        })?;
        self.sha256.extend(pins);
        Ok(self)
    }

    /// The default configuration with the compiled-in pins of the eight model files (D63 b):
    /// `config/embeddinggemma-300m.sha256` as it was at build time. No file is read and nothing
    /// at run time can change a pin.
    ///
    /// # Errors
    /// [`EmbedError::Backend`] if the compiled-in pins do not parse (a unit test proves they do).
    pub fn pinned() -> Result<Self, EmbedError> {
        Ok(Self {
            sha256: crate::pins::pinned_sha256()?,
            ..Self::default()
        })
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

/// Validates the dimension and batch limits of `config` that do not depend on the model.
fn validated(config: GemmaConfig) -> Result<GemmaConfig, EmbedError> {
    let dim = config.dim;
    let config = config.with_dim(dim)?;
    if config.max_batch == 0 {
        return Err(EmbedError::backend("max_batch must be at least 1"));
    }
    Ok(config)
}

/// The effective `max_tokens` for a model accepting `model_max` positions: the configured
/// value (at most `model_max`) or `model_max`; it must fit `max_batch_tokens`.
fn resolve_max_tokens(config: &GemmaConfig, model_max: usize) -> Result<usize, EmbedError> {
    let max_tokens = config.max_tokens.unwrap_or(model_max);
    if max_tokens > model_max {
        return Err(EmbedError::backend(format!(
            "max_tokens {max_tokens} exceeds the model's maximum of {model_max} positions"
        )));
    }
    if config.max_batch_tokens < max_tokens {
        return Err(EmbedError::backend(
            "max_batch_tokens must be at least max_tokens",
        ));
    }
    Ok(max_tokens)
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

/// Truncates each projected vector to `dim` (Matryoshka) and L2-normalises it (D21: the card
/// normalises after truncating). The whole projection is checked first: a NaN or infinite
/// component anywhere, or a zero vector, is an error (A9), even in coordinates the truncation
/// drops.
fn finish(rows: Vec<Vec<f32>>, dim: usize) -> Result<Vec<Embedding>, EmbedError> {
    rows.into_iter()
        .map(|mut v| {
            if v.iter().any(|x| !x.is_finite()) {
                return Err(EmbedError::NonFinite);
            }
            if v.iter().all(|&x| x == 0.0) {
                return Err(EmbedError::ZeroNorm);
            }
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

/// The profile of a handle with `config` and the resolved `max_tokens` (D63 d).
fn profile_for(config: &GemmaConfig, max_tokens: usize) -> EmbeddingProfile {
    EmbeddingProfile {
        model_id: crate::pins::MODEL_ID.to_owned(),
        revision: crate::pins::MODEL_REVISION.to_owned(),
        pins: config.sha256.clone(),
        dim: config.dim,
        query_prefix: config.query_prefix.clone(),
        document_prefix: config.document_prefix.clone(),
        purpose: config.purpose,
        max_tokens,
        max_batch: config.max_batch,
        max_batch_tokens: config.max_batch_tokens,
        backend_version: BACKEND_VERSION.to_owned(),
    }
}

/// The loaded parts shared by every handle of one load.
#[derive(Debug)]
struct Loaded {
    max_tokens: usize,
    tokenizer: TextTokenizer,
    model: Model,
}

/// EmbeddingGemma v1 on the CPU with candle (§3.4, used by §2.1 `load` and §2.2.2 IS1; D10,
/// D21, D33, D59).
///
/// Cloning is cheap and shares the loaded weights; [`GemmaEmbedder::with_purpose`] gives a
/// handle that uses the other task prefix. `embed` is synchronous and CPU-bound (D10); the
/// model is immutable, so concurrent calls do not lock each other. `embed` blocks the calling
/// thread for the whole forward pass: from async code run it with `tokio::task::spawn_blocking`.
#[derive(Clone)]
pub struct GemmaEmbedder {
    loaded: Arc<Loaded>,
    /// This handle's configuration; `purpose` is this handle's.
    config: Arc<GemmaConfig>,
}

impl fmt::Debug for GemmaEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GemmaEmbedder")
            .field("config", &self.config)
            .field("max_tokens", &self.loaded.max_tokens)
            .finish_non_exhaustive()
    }
}

impl GemmaEmbedder {
    /// Loads EmbeddingGemma from `dir` (§3.4; D59).
    ///
    /// Before anything is parsed: every file of [`MODEL_FILES`] must be pinned in `config`,
    /// `dir` must hold nothing but those files (and `*.part` downloads), and each file is
    /// opened once (non-blocking, no symlink), checked to be a regular file within
    /// `max_file_bytes` and read whole, and its SHA-256 must match the pin. The bytes that were
    /// hashed are the bytes that get parsed. Then the configs and tensors are checked against
    /// what the backend implements. Never downloads anything.
    ///
    /// # Errors
    /// [`EmbedError::InvalidDimension`] for a bad `config.dim`; [`EmbedError::ModelFile`] for a
    /// refused file or directory entry (naming it); [`EmbedError::UnsupportedModel`] for a
    /// config, tensor or tokenizer the backend does not implement; [`EmbedError::Backend`] for
    /// a bad directory path, inconsistent limits or a tokenizer that cannot be read.
    pub fn from_dir(dir: impl AsRef<Path>, config: GemmaConfig) -> Result<Self, EmbedError> {
        let config = validated(config)?;
        let mut files = load::read_model_dir(dir.as_ref(), &config.sha256, config.max_file_bytes)?;
        let (config_bytes, weights) = (files.take(CONFIG_FILE), files.take(WEIGHTS_FILE));
        let (pooling, tokenizer) = (files.take(POOLING_FILE), files.take(TOKENIZER_FILE));
        // The limit is resolved before anything is sized from the config (spec Bounds).
        let arch = Arch::from_config(&config_bytes, CONFIG_FILE)?;
        let max_tokens = resolve_max_tokens(&config, arch.max_positions)?;
        let bytes = ModelBytes {
            weights: &weights,
            pooling: &pooling,
            dense1_config: &files.take(DENSE1_CONFIG_FILE),
            dense1_weights: &files.take(DENSE1_WEIGHTS_FILE),
            dense2_config: &files.take(DENSE2_CONFIG_FILE),
            dense2_weights: &files.take(DENSE2_WEIGHTS_FILE),
        };
        let model = Model::load(&bytes, arch, max_tokens)?;
        drop(weights);
        if model.out_dim() < config.dim {
            return Err(EmbedError::UnsupportedModel {
                file: DENSE2_CONFIG_FILE.to_owned(),
                reason: format!(
                    "output width {} is below the configured dim {}",
                    model.out_dim(),
                    config.dim
                ),
            });
        }
        let tokenizer = TextTokenizer::from_json(&tokenizer, max_tokens)?;
        if tokenizer.id_bound() > model.arch().vocab {
            return Err(EmbedError::UnsupportedModel {
                file: TOKENIZER_FILE.to_owned(),
                reason: format!(
                    "token ids up to {} exceed the embedding table of {} rows",
                    tokenizer.id_bound() - 1,
                    model.arch().vocab
                ),
            });
        }
        Ok(Self {
            config: Arc::new(config),
            loaded: Arc::new(Loaded {
                max_tokens,
                tokenizer,
                model,
            }),
        })
    }

    /// A handle sharing this model that embeds with `purpose`'s prefix.
    #[must_use]
    pub fn with_purpose(&self, purpose: EmbedPurpose) -> Self {
        let mut config = (*self.config).clone();
        config.purpose = purpose;
        Self {
            config: Arc::new(config),
            loaded: Arc::clone(&self.loaded),
        }
    }

    /// The configuration this embedder was loaded with, with this handle's purpose.
    pub fn config(&self) -> &GemmaConfig {
        &self.config
    }

    /// The purpose (task prefix) this handle embeds with (§2.2.2 IS1 vs §2.1; D21).
    pub fn purpose(&self) -> EmbedPurpose {
        self.config.purpose
    }

    /// The effective tokens-per-text limit (the configured one, or the model's maximum).
    pub fn max_tokens(&self) -> usize {
        self.loaded.max_tokens
    }

    /// The embedding profile of this handle (D63 d): its pins, dimension, prefixes, purpose,
    /// resolved token limit, batch limits and [`BACKEND_VERSION`]. For [`GemmaConfig::pinned`]
    /// it equals [`EmbeddingProfile::pinned_gemma`] of the same dimension.
    pub fn profile(&self) -> EmbeddingProfile {
        profile_for(&self.config, self.loaded.max_tokens)
    }

    /// Whether `other` shares this handle's loaded weights.
    pub fn shares_weights_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.loaded, &other.loaded)
    }

    /// Runs one padded sub-batch through the model: projected, not yet truncated or
    /// normalised, one vector per row.
    fn run_batch(&self, tokens: &Tokens) -> Result<Vec<Vec<f32>>, EmbedError> {
        let model = &self.loaded.model;
        let (ids, mask) = to_model_inputs(tokens, model.arch().vocab)?;
        let hidden = model
            .encode(&ids, &mask, tokens.batch, tokens.seq, None)
            .map_err(candle_err)?;
        model
            .pool_and_project(&hidden, &mask, tokens.batch, tokens.seq)
            .and_then(|t| t.to_vec2::<f32>())
            .map_err(candle_err)
    }
}

/// Token ids as `u32` and the mask as `0/1` bytes. An id outside the embedding table (`vocab`
/// rows) is an error, whatever the load-time bound promised (defence in depth, M5/01b).
fn to_model_inputs(tokens: &Tokens, vocab: usize) -> Result<(Vec<u32>, Vec<u8>), EmbedError> {
    let ids = tokens
        .ids
        .iter()
        .map(|&i| {
            usize::try_from(i)
                .ok()
                .filter(|&row| row < vocab)
                .and_then(|row| u32::try_from(row).ok())
                .ok_or_else(|| {
                    EmbedError::backend(format!(
                        "token id {i} outside the {vocab}-row embedding table"
                    ))
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mask = tokens.mask.iter().map(|&m| u8::from(m != 0)).collect();
    Ok((ids, mask))
}

impl Embedder for GemmaEmbedder {
    fn dim(&self) -> usize {
        self.config.dim
    }

    /// Runs the whole forward pass on the calling thread: CPU-bound and blocking (D10), seconds
    /// for a long batch. Async callers must not call it on an executor thread; use
    /// `tokio::task::spawn_blocking` (or another blocking pool), as [`Embedder`] says.
    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        let (loaded, config) = (&self.loaded, &self.config);
        let Some(rows) = prepare(config, &loaded.tokenizer, config.purpose, texts)? else {
            return Ok(Vec::new());
        };
        let projected = run_planned(&rows, config.max_batch_tokens, |batch| {
            self.run_batch(&loaded.tokenizer.pad(batch))
        })?;
        finish(projected, config.dim)
    }
}

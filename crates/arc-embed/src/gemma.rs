//! EmbeddingGemma 2 backend for [`Embedder`], running in-process on CPU via ONNX
//! Runtime (paper §2.2.2 and §3.4: EmbeddingGemma, 768-d; decisions D3, D10, D21).
//!
//! The library never downloads anything: `scripts/fetch-model.sh` puts the ONNX export
//! and `tokenizer.json` under `models/`, and [`GemmaEmbedder::from_dir`] verifies them
//! against pinned SHA-256 digests before loading. ONNX Runtime itself is loaded
//! dynamically at run time (`ort`'s `load-dynamic`), so nothing is fetched at build
//! time either.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use kitoken::{Definition, InsertionPosition, Kitoken};
use ort::session::Session;
use ort::value::Tensor;
use sha2::{Digest, Sha256};

use crate::embedder::{EmbedError, Embedder, Embedding};

/// ONNX graph file inside the model directory.
pub const MODEL_FILE: &str = "model.onnx";
/// External weights of the ONNX graph, if the export has them. ONNX Runtime loads
/// them from next to [`MODEL_FILE`], so they must be pinned too.
pub const MODEL_DATA_FILE: &str = "model.onnx_data";
/// Hugging Face tokenizer file inside the model directory.
pub const TOKENIZER_FILE: &str = "tokenizer.json";

/// Matryoshka dimensions EmbeddingGemma 2 is trained for (model card; D3 notes).
pub const MATRYOSHKA_DIMS: [usize; 4] = [768, 512, 256, 128];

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
    /// Prefix for [`EmbedPurpose::Query`] texts.
    pub query_prefix: String,
    /// Prefix for [`EmbedPurpose::Document`] texts.
    pub document_prefix: String,
    /// Prefix used by [`Embedder::embed`]; see also [`GemmaEmbedder::with_purpose`].
    pub purpose: EmbedPurpose,
    /// Where the vector comes from in the ONNX outputs.
    pub pooling: Pooling,
    /// Tokens per text, prefix included; longer texts are truncated. The model
    /// accepts 8192; the default 2048 bounds CPU time and memory.
    pub max_tokens: usize,
    /// Pinned hex SHA-256 per file name in the model directory. Must cover
    /// [`MODEL_FILE`], [`TOKENIZER_FILE`] and, if present, [`MODEL_DATA_FILE`].
    pub sha256: BTreeMap<String, String>,
    /// ONNX Runtime shared library. `None`: `ORT_DYLIB_PATH`, else the platform's
    /// default name (e.g. `libonnxruntime.so`) on the loader path.
    pub ort_dylib: Option<PathBuf>,
    /// Intra-op threads; `None` lets ONNX Runtime decide.
    pub intra_threads: Option<usize>,
}

impl Default for GemmaConfig {
    fn default() -> Self {
        Self {
            dim: crate::EMBEDDING_DIM,
            query_prefix: "task: search result | query: ".to_owned(),
            document_prefix: "title: none | text: ".to_owned(),
            purpose: EmbedPurpose::Query,
            pooling: Pooling::ModelOutput("sentence_embedding".to_owned()),
            max_tokens: 2048,
            sha256: BTreeMap::new(),
            ort_dylib: None,
            intra_threads: None,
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

    /// Adds pinned digests from a `sha256sum`-format file (`<hex>  <file>` per line;
    /// blank lines and `#` comments are skipped), e.g. `config/embeddinggemma-2.sha256`.
    ///
    /// # Errors
    /// [`EmbedError::Backend`] if the file cannot be read, a line is malformed, a digest
    /// is not 64 hex digits (e.g. an unfilled placeholder), or a file name is not a
    /// plain name inside the model directory.
    pub fn with_checksum_file(mut self, path: impl AsRef<Path>) -> Result<Self, EmbedError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|e| {
            EmbedError::backend(format!("cannot read checksum file {}: {e}", path.display()))
        })?;
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bad =
                |why: &str| EmbedError::backend(format!("{}:{}: {why}", path.display(), n + 1));
            let (hex, file) = line
                .split_once(char::is_whitespace)
                .ok_or_else(|| bad("expected `<sha256>  <file>`"))?;
            let file = file.trim_start().trim_start_matches('*');
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(bad("digest is not 64 hex digits (unfilled placeholder?)"));
            }
            if file.is_empty() || file.contains(['/', '\\']) || file == ".." {
                return Err(bad("file must be a plain name inside the model directory"));
            }
            self.sha256
                .insert(file.to_owned(), hex.to_ascii_lowercase());
        }
        Ok(self)
    }

    /// The prefix for `purpose`.
    pub fn prefix(&self, purpose: EmbedPurpose) -> &str {
        match purpose {
            EmbedPurpose::Query => &self.query_prefix,
            EmbedPurpose::Document => &self.document_prefix,
        }
    }
}

/// EmbeddingGemma 2 on CPU via ONNX Runtime (§3.4; D3, D21).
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
    /// Loads `model.onnx` and `tokenizer.json` from `dir` (e.g.
    /// `models/embeddinggemma-2/`) after checking their pinned SHA-256 digests.
    /// Hashing reads every file once, which takes seconds for the full weights.
    ///
    /// Never downloads anything. Loads the ONNX Runtime library on first use.
    ///
    /// # Errors
    /// [`EmbedError::InvalidDimension`] for a bad `config.dim`; otherwise
    /// [`EmbedError::Backend`] if a file is missing, a digest is missing or does not
    /// match, or the tokenizer, ONNX Runtime or model fails to load.
    pub fn from_dir(dir: impl AsRef<Path>, config: GemmaConfig) -> Result<Self, EmbedError> {
        let dir = dir.as_ref();
        let dim = config.dim;
        let config = config.with_dim(dim)?;
        if !dir.is_dir() {
            return Err(EmbedError::backend(format!(
                "model directory not found: {}",
                dir.display()
            )));
        }
        let mut required = vec![MODEL_FILE, TOKENIZER_FILE];
        if dir.join(MODEL_DATA_FILE).exists() {
            required.push(MODEL_DATA_FILE);
        }
        for file in required {
            if !dir.join(file).is_file() {
                return Err(EmbedError::backend(format!(
                    "{file} not found in {}",
                    dir.display()
                )));
            }
            if !config.sha256.contains_key(file) {
                return Err(EmbedError::backend(format!("no pinned SHA-256 for {file}")));
            }
        }
        for (file, want) in &config.sha256 {
            let got = sha256_file(&dir.join(file))?;
            if !got.eq_ignore_ascii_case(want) {
                return Err(EmbedError::backend(format!(
                    "checksum mismatch for {file}: expected {want}, got {got}"
                )));
            }
        }

        let tokenizer = TextTokenizer::load(&dir.join(TOKENIZER_FILE), config.max_tokens)
            .map_err(EmbedError::backend)?;
        let session = load_session(&dir.join(MODEL_FILE), &config).map_err(EmbedError::backend)?;
        Ok(Self {
            purpose: config.purpose,
            config: Arc::new(config),
            tokenizer: Arc::new(tokenizer),
            session: Arc::new(Mutex::new(session)),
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
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let prefix = self.config.prefix(self.purpose);
        let inputs: Vec<String> = texts.iter().map(|t| format!("{prefix}{t}")).collect();
        let Tokens {
            ids,
            mask,
            batch,
            seq,
        } = self.tokenizer.tokenize(&inputs)?;
        let too_big = |_| EmbedError::backend("batch too large");
        let shape = [
            i64::try_from(batch).map_err(too_big)?,
            i64::try_from(seq).map_err(too_big)?,
        ];
        let ort_err = |e: ort::Error| EmbedError::backend(format!("onnx runtime: {e}"));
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

/// Token ids and attention mask, both row-major `[batch, seq]` and right-padded.
#[derive(Debug, PartialEq)]
struct Tokens {
    ids: Vec<i64>,
    mask: Vec<i64>,
    batch: usize,
    seq: usize,
}

/// A Hugging Face `tokenizer.json` tokenizer (via `kitoken`) plus the special tokens
/// its `TemplateProcessing` post-processor puts around each text (Gemma: `<bos>` …
/// `<eos>`), which `kitoken` reads but does not insert.
#[derive(Debug)]
struct TextTokenizer {
    inner: Kitoken,
    start: Vec<i64>,
    end: Vec<i64>,
    /// Maximum tokens per text, specials included.
    max_tokens: usize,
}

impl TextTokenizer {
    fn load(path: &Path, max_tokens: usize) -> Result<Self, String> {
        let def = Definition::from_tokenizers_file(path)
            .map_err(|e| format!("cannot load tokenizer {}: {e}", path.display()))?;
        let (mut start, mut end) = (Vec::new(), Vec::new());
        for template in &def.config.templates {
            let side = match template.position {
                InsertionPosition::SequenceStart => &mut start,
                InsertionPosition::SequenceEnd => &mut end,
                _ => continue,
            };
            let special = def
                .specials
                .iter()
                .find(|s| s.bytes == template.content.as_bytes());
            let id = special.ok_or_else(|| {
                format!(
                    "tokenizer template names unknown special token {:?}",
                    template.content
                )
            })?;
            side.push(i64::from(id.id));
        }
        if max_tokens <= start.len() + end.len() {
            return Err(format!("max_tokens {max_tokens} leaves no room for text"));
        }
        let inner =
            Kitoken::from_definition(def).map_err(|e| format!("cannot load tokenizer: {e}"))?;
        Ok(Self {
            inner,
            start,
            end,
            max_tokens,
        })
    }

    /// Tokenizes each input as `start + text + end`, truncating the text (not the
    /// specials) to `max_tokens`, and right-pads to the longest (pad id 0, mask 0).
    /// Special-token strings inside the input are encoded as plain text.
    fn tokenize(&self, inputs: &[String]) -> Result<Tokens, EmbedError> {
        let room = self.max_tokens - self.start.len() - self.end.len();
        let rows = inputs
            .iter()
            .map(|text| {
                // The tokenizer's error may quote the input, so it is not passed on.
                let ids = self.inner.encode(text, false).map_err(|_| {
                    EmbedError::backend(format!("tokenizing {} texts failed", inputs.len()))
                })?;
                let body = ids.into_iter().take(room).map(i64::from);
                Ok(self
                    .start
                    .iter()
                    .copied()
                    .chain(body)
                    .chain(self.end.iter().copied())
                    .collect())
            })
            .collect::<Result<Vec<Vec<i64>>, EmbedError>>()?;
        let batch = rows.len();
        let seq = rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
        let mut ids = vec![0_i64; batch * seq];
        let mut mask = vec![0_i64; batch * seq];
        for (r, row) in rows.iter().enumerate() {
            ids[r * seq..r * seq + row.len()].copy_from_slice(row);
            mask[r * seq..r * seq + row.len()].fill(1);
        }
        Ok(Tokens {
            ids,
            mask,
            batch,
            seq,
        })
    }
}

/// Initialises ONNX Runtime from the configured dylib and loads the model.
fn load_session(model: &Path, config: &GemmaConfig) -> Result<Session, String> {
    let dylib = config.ort_dylib.clone().unwrap_or_else(|| {
        std::env::var_os("ORT_DYLIB_PATH")
            .filter(|p| !p.is_empty())
            .map_or_else(
                || {
                    let (pre, suf) = (std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
                    PathBuf::from(format!("{pre}onnxruntime{suf}"))
                },
                PathBuf::from,
            )
    });
    // Load the library explicitly first: `ort`'s implicit loader panics on failure.
    let env = ort::init_from(&dylib)
        .map_err(|e| format!("cannot load ONNX Runtime: {e}"))?
        .build()
        .map_err(|e| format!("cannot create ONNX Runtime environment: {e}"))?;
    let mut builder = Session::builder(&env).map_err(|e| format!("onnx session builder: {e}"))?;
    if let Some(n) = config.intra_threads {
        builder = builder
            .with_intra_threads(n)
            .map_err(|e| format!("onnx intra threads: {e}"))?;
    }
    builder
        .commit_from_file(model)
        .map_err(|e| format!("cannot load {}: {e}", model.display()))
}

/// Lowercase-hex SHA-256 of a file, streamed in 1 MiB chunks.
fn sha256_file(path: &Path) -> Result<String, EmbedError> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let io_err =
        |e: std::io::Error| EmbedError::backend(format!("cannot read {}: {e}", path.display()));
    let mut file = File::open(path).map_err(io_err)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(io_err)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 0xf)]])
        .map(char::from)
        .collect())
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

/// Mean of the `hidden`-wide token vectors in `tokens` whose mask entry is non-zero.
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

#[cfg(test)]
mod tests {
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
        let mut config = GemmaConfig::default();
        for (file, hex) in entries {
            config.sha256.insert((*file).to_owned(), (*hex).to_owned());
        }
        config
    }

    #[test]
    fn missing_model_dir_is_an_error() {
        let dir = temp_dir("missing").join("does-not-exist");
        let err = GemmaEmbedder::from_dir(&dir, GemmaConfig::default()).unwrap_err();
        assert!(matches!(err, EmbedError::Backend(_)));
        assert!(chain(&err).contains("not found"), "{}", chain(&err));
        // Nothing was created (no download, no directory).
        assert!(!dir.exists());

        // A directory without the model file is also an error.
        let empty = temp_dir("empty");
        std::fs::write(empty.join(TOKENIZER_FILE), b"{}").unwrap();
        let err = GemmaEmbedder::from_dir(&empty, GemmaConfig::default()).unwrap_err();
        assert!(chain(&err).contains(MODEL_FILE), "{}", chain(&err));
    }

    #[test]
    fn checksum_mismatch_is_an_error() {
        let dir = temp_dir("digests");
        std::fs::write(dir.join(MODEL_FILE), b"abc").unwrap();
        std::fs::write(dir.join(TOKENIZER_FILE), b"abc").unwrap();

        // Wrong digest for the model.
        let bad = "0".repeat(64);
        let config = pinned(&[(MODEL_FILE, &bad), (TOKENIZER_FILE, ABC_SHA256)]);
        let err = GemmaEmbedder::from_dir(&dir, config).unwrap_err();
        assert!(chain(&err).contains("checksum mismatch"), "{}", chain(&err));
        assert!(chain(&err).contains(MODEL_FILE), "{}", chain(&err));

        // No pinned digest for a required file.
        let config = pinned(&[(MODEL_FILE, ABC_SHA256)]);
        let err = GemmaEmbedder::from_dir(&dir, config).unwrap_err();
        assert!(chain(&err).contains("no pinned"), "{}", chain(&err));

        // External weights next to the model must be pinned too.
        std::fs::write(dir.join(MODEL_DATA_FILE), b"abc").unwrap();
        let config = pinned(&[(MODEL_FILE, ABC_SHA256), (TOKENIZER_FILE, ABC_SHA256)]);
        let err = GemmaEmbedder::from_dir(&dir, config).unwrap_err();
        assert!(chain(&err).contains(MODEL_DATA_FILE), "{}", chain(&err));

        // Correct digests pass verification; loading then fails on the bogus
        // tokenizer, still as an error (and before ONNX Runtime is touched).
        let config = pinned(&[
            (MODEL_FILE, ABC_SHA256),
            (TOKENIZER_FILE, &ABC_SHA256.to_uppercase()),
            (MODEL_DATA_FILE, ABC_SHA256),
        ]);
        let err = GemmaEmbedder::from_dir(&dir, config).unwrap_err();
        assert!(!chain(&err).contains("checksum"), "{}", chain(&err));
        assert!(chain(&err).contains("tokenizer"), "{}", chain(&err));
    }

    #[test]
    fn checksum_file_parses_and_rejects_placeholders() {
        let dir = temp_dir("sums");
        let sums = dir.join("model.sha256");
        std::fs::write(
            &sums,
            format!("# comment\n\n{ABC_SHA256}  {MODEL_FILE}\n{ABC_SHA256} *{TOKENIZER_FILE}\n"),
        )
        .unwrap();
        let config = GemmaConfig::default().with_checksum_file(&sums).unwrap();
        assert_eq!(config.sha256.len(), 2);
        assert_eq!(config.sha256[MODEL_FILE], ABC_SHA256);
        assert_eq!(config.sha256[TOKENIZER_FILE], ABC_SHA256);

        for bad in [
            format!("PLACEHOLDER_FILL_IN  {MODEL_FILE}\n"),
            format!("{}  {MODEL_FILE}\n", &ABC_SHA256[1..]),
            format!("{ABC_SHA256}  ../escape.onnx\n"),
            format!("{ABC_SHA256}\n"),
        ] {
            std::fs::write(&sums, bad).unwrap();
            assert!(GemmaConfig::default().with_checksum_file(&sums).is_err());
        }
        assert!(
            GemmaConfig::default()
                .with_checksum_file(dir.join("absent"))
                .is_err()
        );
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
        let pooled: Vec<f32> = (1..=8)
            .map(|i| f32::from(u8::try_from(i).unwrap()))
            .collect();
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
    fn prefixes_follow_purpose() {
        let config = GemmaConfig::default();
        assert_eq!(
            config.prefix(EmbedPurpose::Query),
            "task: search result | query: "
        );
        assert_eq!(
            config.prefix(EmbedPurpose::Document),
            "title: none | text: "
        );
        let config = GemmaConfig {
            query_prefix: "Q: ".into(),
            ..GemmaConfig::default()
        };
        assert_eq!(config.prefix(EmbedPurpose::Query), "Q: ");
    }

    /// A tiny BPE `tokenizer.json` in the pre-1.0 Hugging Face layout, with a
    /// `<bos> $A <eos>` template like Gemma's.
    const TINY_TOKENIZER: &str = r#"{
      "version": "1.0", "truncation": null, "padding": null, "added_tokens": [
        {"id": 3, "content": "<bos>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true},
        {"id": 4, "content": "<eos>", "single_word": false, "lstrip": false, "rstrip": false, "normalized": false, "special": true}],
      "normalizer": null,
      "pre_tokenizer": {"type": "WhitespaceSplit"},
      "post_processor": {"type": "TemplateProcessing",
        "single": [{"SpecialToken": {"id": "<bos>", "type_id": 0}}, {"Sequence": {"id": "A", "type_id": 0}}, {"SpecialToken": {"id": "<eos>", "type_id": 0}}],
        "pair": [{"Sequence": {"id": "A", "type_id": 0}}, {"Sequence": {"id": "B", "type_id": 1}}],
        "special_tokens": {"<bos>": {"id": "<bos>", "ids": [3], "tokens": ["<bos>"]}, "<eos>": {"id": "<eos>", "ids": [4], "tokens": ["<eos>"]}}},
      "decoder": null,
      "model": {"type": "BPE", "dropout": null, "unk_token": null, "continuing_subword_prefix": null,
        "end_of_word_suffix": null, "fuse_unk": false, "byte_fallback": false, "ignore_merges": false,
        "vocab": {"a": 0, "b": 1, "ab": 2, "<bos>": 3, "<eos>": 4}, "merges": [["a", "b"]]}
    }"#;

    #[test]
    fn tokenize_adds_specials_pads_and_truncates() {
        let dir = temp_dir("tokenizer");
        let path = dir.join(TOKENIZER_FILE);
        std::fs::write(&path, TINY_TOKENIZER).unwrap();
        let texts = ["ab".to_owned(), "a b a".to_owned()];

        let tokenizer = TextTokenizer::load(&path, 16).unwrap();
        let got = tokenizer.tokenize(&texts).unwrap();
        assert_eq!((got.batch, got.seq), (2, 5));
        assert_eq!(got.ids, [3, 2, 4, 0, 0, 3, 0, 1, 0, 4]);
        assert_eq!(got.mask, [1, 1, 1, 0, 0, 1, 1, 1, 1, 1]);

        // Truncation keeps the special tokens within `max_tokens`.
        let got = TextTokenizer::load(&path, 4)
            .unwrap()
            .tokenize(&texts)
            .unwrap();
        assert_eq!(got.seq, 4);
        assert_eq!(&got.ids[4..], [3, 0, 1, 4]);

        // A special-token string in user text is not turned into the control token.
        let got = tokenizer.tokenize(&["<eos>ab".to_owned()]);
        assert!(got.map_or(true, |t| t.ids.iter().filter(|&&id| id == 4).count() == 1));

        // No room for text, or a broken tokenizer file: errors, not panics.
        assert!(TextTokenizer::load(&path, 2).is_err());
        std::fs::write(&path, "{\"model\": 1}").unwrap();
        assert!(TextTokenizer::load(&path, 16).is_err());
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
    }
}

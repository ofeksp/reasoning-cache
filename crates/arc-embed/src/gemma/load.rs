//! Verified loading for the EmbeddingGemma backend (D3 notes, D21): pinned SHA-256
//! digests, reading the model directory into memory once (so the bytes that were
//! hashed are the bytes that get loaded), and a checked, process-wide ONNX Runtime.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use ort::environment::Environment;
use ort::session::Session;
use sha2::{Digest, Sha256};

use super::{GemmaConfig, MODEL_FILE, TOKENIZER_FILE};
use crate::embedder::EmbedError;

/// A backend error message that keeps the underlying error as its source.
#[derive(Debug)]
struct Context {
    message: String,
    source: Option<Box<dyn Error + Send + Sync>>,
}

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for Context {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.as_deref().map(|e| e as &(dyn Error + 'static))
    }
}

/// [`EmbedError::Backend`] with a message and the real error as its source.
pub(super) fn backend_err(
    message: impl Into<String>,
    source: impl Into<Box<dyn Error + Send + Sync>>,
) -> EmbedError {
    EmbedError::Backend(Box::new(Context {
        message: message.into(),
        source: Some(source.into()),
    }))
}

/// Lowercase-hex SHA-256 of `bytes`.
pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    Sha256::digest(bytes)
        .iter()
        .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 0xf)]])
        .map(char::from)
        .collect()
}

/// Validates a pinned digest (64 hex digits) and returns it lowercased.
pub(super) fn parse_digest(hex: &str) -> Result<String, String> {
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(hex.to_ascii_lowercase())
    } else {
        Err("digest is not 64 hex digits (unfilled placeholder?)".to_owned())
    }
}

/// Checks that `file` is exactly one normal path component (no `/`, `\`, `..`, `.`,
/// root or prefix), i.e. a plain name inside the model directory.
pub(super) fn check_file_name(file: &str) -> Result<(), String> {
    let mut parts = Path::new(file).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) if !file.contains(['/', '\\']) => Ok(()),
        _ => Err(format!(
            "{file:?} must be a plain file name inside the model directory"
        )),
    }
}

/// The pinned files of a model directory, read into memory and verified.
#[derive(Debug)]
pub(super) struct ModelFiles {
    pub(super) model: Vec<u8>,
    pub(super) tokenizer: Vec<u8>,
    /// Every other pinned file (external weights), by name.
    pub(super) external: Vec<(String, Arc<[u8]>)>,
}

/// Opens `path` once, checks through that handle that it is a regular file of at
/// most `max_bytes`, and reads it from the same handle.
fn read_capped(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("not found: {e}"))?;
    let meta = file.metadata().map_err(|e| format!("cannot stat: {e}"))?;
    if !meta.is_file() {
        return Err("not found: not a regular file".to_owned());
    }
    crate::read_capped(file, max_bytes, Some(meta.len()))
        .map_err(|e| format!("cannot read: {e}"))?
        .map_err(|crate::OverCap { size }| {
            if meta.len() > max_bytes {
                format!("{size} bytes exceeds max_file_bytes {max_bytes}")
            } else {
                format!("exceeds max_file_bytes {max_bytes}")
            }
        })
}

/// Reads every pinned file in `dir` once, checks its digest, and refuses unpinned
/// regular files (other than `*.part` downloads in progress).
pub(super) fn read_model_dir(
    dir: &Path,
    sha256: &BTreeMap<String, String>,
    max_file_bytes: u64,
) -> Result<ModelFiles, EmbedError> {
    let shown = dir.display();
    let meta = std::fs::metadata(dir)
        .map_err(|e| backend_err(format!("model directory not found: {shown}"), e))?;
    if !meta.is_dir() {
        return Err(EmbedError::backend(format!(
            "model path is not a directory: {shown}"
        )));
    }
    for required in [MODEL_FILE, TOKENIZER_FILE] {
        if !sha256.contains_key(required) {
            return Err(EmbedError::backend(format!(
                "no pinned SHA-256 for {required}"
            )));
        }
    }
    let entries =
        std::fs::read_dir(dir).map_err(|e| backend_err(format!("cannot list {shown}"), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| backend_err(format!("cannot list {shown}"), e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_file = std::fs::metadata(entry.path()).is_ok_and(|m| m.is_file());
        let partial = Path::new(&name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("part"));
        if is_file && !partial && !sha256.contains_key(&name) {
            return Err(EmbedError::backend(format!(
                "unpinned file {name:?} in {shown}: pin it or remove it"
            )));
        }
    }

    let mut files = ModelFiles {
        model: Vec::new(),
        tokenizer: Vec::new(),
        external: Vec::new(),
    };
    for (file, want) in sha256 {
        check_file_name(file).map_err(EmbedError::backend)?;
        let bytes = read_capped(&dir.join(file), max_file_bytes)
            .map_err(|e| backend_err(format!("{file} in {shown}"), e))?;
        let got = sha256_hex(&bytes);
        if &got != want {
            return Err(EmbedError::backend(format!(
                "checksum mismatch for {file}: expected {want}, got {got}"
            )));
        }
        match file.as_str() {
            MODEL_FILE => files.model = bytes,
            TOKENIZER_FILE => files.tokenizer = bytes,
            _ => files.external.push((file.clone(), Arc::from(bytes))),
        }
    }
    Ok(files)
}

/// The process-wide ONNX Runtime. `ort` can load one runtime library per process, so
/// the first library that `init_from` loads wins for the life of the process.
#[derive(Debug)]
struct Runtime {
    /// Canonical path and SHA-256 of the loaded library, recorded as soon as
    /// `init_from` succeeds (even if building the environment then fails).
    loaded: Option<(PathBuf, String)>,
    env: Option<Environment>,
}

static RUNTIME: Mutex<Runtime> = Mutex::new(Runtime {
    loaded: None,
    env: None,
});

/// The dylib path a config names, if any: `config.ort_dylib`, else `ORT_DYLIB_PATH`.
fn named_dylib(config: &GemmaConfig) -> Option<PathBuf> {
    config.ort_dylib.clone().or_else(|| {
        std::env::var_os("ORT_DYLIB_PATH")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    })
}

/// The absolute ONNX Runtime dylib path from `config.ort_dylib` or `ORT_DYLIB_PATH`.
fn dylib_path(config: &GemmaConfig) -> Result<PathBuf, EmbedError> {
    match named_dylib(config) {
        Some(p) if p.is_absolute() => Ok(p),
        Some(p) => Err(EmbedError::backend(format!(
            "ONNX Runtime library path must be absolute: {}",
            p.display()
        ))),
        None => Err(EmbedError::backend(
            "set GemmaConfig::ort_dylib or ORT_DYLIB_PATH to the absolute path of the \
             ONNX Runtime (>= 1.22) shared library",
        )),
    }
}

/// Refuses a dylib that someone else could replace (OpenSSH `safe_path` rule): the
/// file and every ancestor directory must be owned by the current user or root, the
/// file must not be group/world-writable, and an ancestor may be only if it has the
/// sticky bit (like `/tmp`). POSIX mode bits only: macOS ACLs are not checked.
#[cfg(unix)]
fn check_dylib_permissions(path: &Path, meta: &std::fs::Metadata) -> Result<(), EmbedError> {
    use std::os::unix::fs::MetadataExt;
    let me = rustix::process::getuid().as_raw();
    let unsafe_path = |what: &str, p: &Path| {
        EmbedError::backend(format!("ONNX Runtime library {what}: {}", p.display()))
    };
    if meta.mode() & 0o022 != 0 {
        return Err(unsafe_path("is group- or world-writable", path));
    }
    if meta.uid() != me && meta.uid() != 0 {
        return Err(unsafe_path(
            "is not owned by the current user or root",
            path,
        ));
    }
    for dir in path.ancestors().skip(1) {
        let m = std::fs::metadata(dir)
            .map_err(|e| backend_err(format!("cannot stat {}", dir.display()), e))?;
        if m.uid() != me && m.uid() != 0 {
            return Err(unsafe_path(
                "has an ancestor not owned by the current user or root",
                dir,
            ));
        }
        if m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0 {
            return Err(unsafe_path(
                "has a group- or world-writable ancestor without the sticky bit",
                dir,
            ));
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_dylib_permissions(_: &Path, _: &std::fs::Metadata) -> Result<(), EmbedError> {
    Ok(())
}

/// Resolves, checks and hashes the configured dylib: (canonical path, SHA-256).
fn checked_dylib(config: &GemmaConfig) -> Result<(PathBuf, String), EmbedError> {
    let path = dylib_path(config)?;
    let canonical = std::fs::canonicalize(&path).map_err(|e| {
        backend_err(
            format!("ONNX Runtime library not found: {}", path.display()),
            e,
        )
    })?;
    let meta = std::fs::metadata(&canonical)
        .map_err(|e| backend_err(format!("cannot stat {}", canonical.display()), e))?;
    if !meta.is_file() {
        return Err(EmbedError::backend(format!(
            "ONNX Runtime library is not a file: {}",
            canonical.display()
        )));
    }
    check_dylib_permissions(&canonical, &meta)?;
    let bytes = std::fs::read(&canonical)
        .map_err(|e| backend_err(format!("cannot read {}", canonical.display()), e))?;
    let digest = sha256_hex(&bytes);
    if let Some(want) = &config.ort_dylib_sha256 {
        let want = parse_digest(want).map_err(EmbedError::backend)?;
        if digest != want {
            return Err(EmbedError::backend(format!(
                "checksum mismatch for ONNX Runtime library {}: expected {want}, got {digest}",
                canonical.display()
            )));
        }
    }
    Ok((canonical, digest))
}

/// Checks a later config against the library already loaded. A config that names no
/// library is accepted; one that names a library must resolve (absolute, existing)
/// to the loaded one, and a pinned digest must match it.
fn check_later_config(config: &GemmaConfig, loaded: &Path, digest: &str) -> Result<(), EmbedError> {
    if named_dylib(config).is_some() {
        let path = dylib_path(config)?;
        let canonical = std::fs::canonicalize(&path).map_err(|e| {
            backend_err(
                format!("ONNX Runtime library not found: {}", path.display()),
                e,
            )
        })?;
        if canonical != loaded {
            return Err(EmbedError::backend(format!(
                "ONNX Runtime is already loaded from {}",
                loaded.display()
            )));
        }
    }
    if let Some(want) = &config.ort_dylib_sha256 {
        let want = parse_digest(want).map_err(EmbedError::backend)?;
        if want != digest {
            return Err(EmbedError::backend(
                "the loaded ONNX Runtime library does not match ort_dylib_sha256",
            ));
        }
    }
    Ok(())
}

/// The process-wide ONNX Runtime environment, loading the dylib on first use.
///
/// First load wins; a later config is checked with [`check_later_config`].
fn runtime(config: &GemmaConfig) -> Result<Environment, EmbedError> {
    let mut rt = RUNTIME
        .lock()
        .map_err(|_| EmbedError::backend("ONNX Runtime lock poisoned"))?;
    let builder = if let Some((loaded, digest)) = &rt.loaded {
        check_later_config(config, loaded, digest)?;
        if let Some(env) = &rt.env {
            return Ok(env.clone());
        }
        // The library is loaded but building the environment failed before; retry
        // with the already-loaded library.
        ort::init()
    } else {
        let (path, digest) = checked_dylib(config)?;
        // Load the library explicitly: `ort`'s implicit loader panics on failure.
        let builder =
            ort::init_from(&path).map_err(|e| backend_err("cannot load ONNX Runtime", e))?;
        rt.loaded = Some((path, digest));
        builder
    };
    let env = builder
        .build()
        .map_err(|e| backend_err("cannot create ONNX Runtime environment", e))?;
    rt.env = Some(env.clone());
    Ok(env)
}

/// Builds the ONNX session from the verified in-memory files.
pub(super) fn load_session(
    config: &GemmaConfig,
    files: &ModelFiles,
) -> Result<Session, EmbedError> {
    let env = runtime(config)?;
    let mut builder = Session::builder(&env).map_err(|e| backend_err("onnx session builder", e))?;
    if let Some(n) = config.intra_threads {
        builder = builder
            .with_intra_threads(n)
            .map_err(|e| backend_err("onnx intra threads", ort::Error::<()>::from(e)))?;
    }
    for (name, bytes) in &files.external {
        builder = builder
            .with_external_initializer_file_in_memory(name, Arc::clone(bytes))
            .map_err(|e| {
                backend_err(
                    format!("cannot add external data {name}"),
                    ort::Error::<()>::from(e),
                )
            })?;
    }
    builder
        .commit_from_memory(&files.model)
        .map_err(|e| backend_err(format!("cannot load {MODEL_FILE}"), e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_dylib(path: impl Into<PathBuf>, sha: Option<&str>) -> GemmaConfig {
        GemmaConfig {
            ort_dylib: Some(path.into()),
            ort_dylib_sha256: sha.map(str::to_owned),
            ..GemmaConfig::default()
        }
    }

    fn message(e: &EmbedError) -> String {
        let mut out = String::new();
        let mut src = Error::source(e);
        while let Some(s) = src {
            out.push_str(&s.to_string());
            src = s.source();
        }
        out
    }

    #[test]
    fn dylib_path_must_be_absolute() {
        let err = checked_dylib(&with_dylib("libonnxruntime.so", None)).unwrap_err();
        assert!(
            message(&err).contains("must be absolute"),
            "{}",
            message(&err)
        );
        let err = checked_dylib(&with_dylib("/nonexistent/libonnxruntime.so", None)).unwrap_err();
        assert!(message(&err).contains("not found"), "{}", message(&err));
    }

    #[cfg(unix)]
    #[test]
    fn dylib_permissions_and_digest_are_checked() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = super::super::tests::temp_dir();
        let dir = tmp.path().join("dylib");
        std::fs::create_dir_all(&dir).unwrap();
        let lib = dir.join("libfake.so");
        std::fs::write(&lib, b"abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

        for mode in [0o666, 0o620, 0o602] {
            std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(mode)).unwrap();
            let err = checked_dylib(&with_dylib(&lib, None)).unwrap_err();
            assert!(
                message(&err).contains("writable"),
                "{mode:o}: {}",
                message(&err)
            );
        }
        std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (path, digest) = checked_dylib(&with_dylib(&lib, None)).unwrap();
        assert_eq!(path, std::fs::canonicalize(&lib).unwrap());
        assert_eq!(digest, abc);
        assert!(checked_dylib(&with_dylib(&lib, Some(&abc.to_uppercase()))).is_ok());
        let err = checked_dylib(&with_dylib(&lib, Some(&"0".repeat(64)))).unwrap_err();
        assert!(
            message(&err).contains("checksum mismatch"),
            "{}",
            message(&err)
        );
        assert!(checked_dylib(&with_dylib(&lib, Some("nothex"))).is_err());
        assert!(checked_dylib(&with_dylib(&dir, None)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn dylib_ancestors_must_not_be_writable_by_others() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = super::super::tests::temp_dir();
        let base = tmp.path();
        let open = base.join("open");
        std::fs::create_dir_all(&open).unwrap();
        let lib = open.join("libfake.so");
        std::fs::write(&lib, b"abc").unwrap();
        std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o644)).unwrap();
        let set = |mode| std::fs::set_permissions(&open, std::fs::Permissions::from_mode(mode));

        set(0o777).unwrap();
        let err = checked_dylib(&with_dylib(&lib, None)).unwrap_err();
        assert!(
            message(&err).contains("writable ancestor"),
            "{}",
            message(&err)
        );
        set(0o770).unwrap();
        assert!(checked_dylib(&with_dylib(&lib, None)).is_err());
        // Sticky world-writable directories (like /tmp) are allowed.
        set(0o1777).unwrap();
        assert!(checked_dylib(&with_dylib(&lib, None)).is_ok());
        set(0o755).unwrap();
        assert!(checked_dylib(&with_dylib(&lib, None)).is_ok());
    }

    #[test]
    fn later_config_must_match_loaded_dylib() {
        let tmp = super::super::tests::temp_dir();
        let dir = tmp.path().join("later");
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("liba.so"), dir.join("libb.so"));
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let loaded = std::fs::canonicalize(&a).unwrap();
        let digest = "d".repeat(64);
        let check = |c: &GemmaConfig| check_later_config(c, &loaded, &digest);

        // Naming no library is fine only when ORT_DYLIB_PATH is unset too.
        if std::env::var_os("ORT_DYLIB_PATH").is_none_or(|p| p.is_empty()) {
            assert!(check(&GemmaConfig::default()).is_ok());
        }
        assert!(check(&with_dylib(&a, None)).is_ok());
        assert!(check(&with_dylib(dir.join(".").join("liba.so"), None)).is_ok());
        assert!(check(&with_dylib(&a, Some(&digest.to_uppercase()))).is_ok());
        for bad in [
            with_dylib(&b, None),
            with_dylib("liba.so", None),
            with_dylib(dir.join("missing.so"), None),
            with_dylib(&a, Some(&"e".repeat(64))),
            with_dylib(&a, Some("nothex")),
        ] {
            assert!(check(&bad).is_err(), "{:?}", bad.ort_dylib);
        }
    }

    #[test]
    fn pinned_reads_are_capped() {
        let tmp = super::super::tests::temp_dir();
        let dir = tmp.path().join("cap");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("f");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(read_capped(&f, 3).unwrap(), b"abc");
        assert_eq!(
            read_capped(&f, 2).unwrap_err(),
            "3 bytes exceeds max_file_bytes 2"
        );
        // Far over the cap the message names the declared size, not the bounded read's 3.
        let big = dir.join("big");
        std::fs::write(&big, b"0123456789").unwrap();
        assert_eq!(
            read_capped(&big, 2).unwrap_err(),
            "10 bytes exceeds max_file_bytes 2"
        );
        assert!(
            read_capped(&dir, 100)
                .unwrap_err()
                .contains("not a regular file")
        );
        assert!(
            read_capped(&dir.join("absent"), 100)
                .unwrap_err()
                .contains("not found")
        );
    }
}

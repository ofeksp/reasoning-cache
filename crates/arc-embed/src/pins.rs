//! The EmbeddingGemma v1 files and their pinned SHA-256 digests (§3.4; D59), compiled into the
//! binary (D63 b). Outside the `gemma` feature: the embedding profile (D63 d) names the pins, and
//! it must be computable without candle.
//!
//! The digests come from `config/embeddinggemma-300m.sha256`, the one source that
//! `scripts/fetch-model.sh` reads too; `include_str!` copies it in at compile time, so no file
//! is read at run time and nothing at run time can add or change a pin. Moving to another
//! revision is a code change.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use sha2::{Digest, Sha256};

/// The encoder's `config.json` (repo `config.json`); §3.4 model files, D59.
pub const CONFIG_FILE: &str = "config.json";
/// The encoder's weights (repo `model.safetensors`); §3.4 model files, D59.
pub const WEIGHTS_FILE: &str = "model.safetensors";
/// Hugging Face tokenizer (repo `tokenizer.json`); §3.4 model files, D21, D59.
pub const TOKENIZER_FILE: &str = "tokenizer.json";
/// Pooling config (repo `1_Pooling/config.json`); §3.4 model files, D59.
pub const POOLING_FILE: &str = "pooling.json";
/// First Dense layer's config (repo `2_Dense/config.json`); §3.4 model files, D59.
pub const DENSE1_CONFIG_FILE: &str = "dense1.json";
/// First Dense layer's weights (repo `2_Dense/model.safetensors`); §3.4 model files, D59.
pub const DENSE1_WEIGHTS_FILE: &str = "dense1.safetensors";
/// Second Dense layer's config (repo `3_Dense/config.json`); §3.4 model files, D59.
pub const DENSE2_CONFIG_FILE: &str = "dense2.json";
/// Second Dense layer's weights (repo `3_Dense/model.safetensors`); §3.4 model files, D59.
pub const DENSE2_WEIGHTS_FILE: &str = "dense2.safetensors";

/// Every file the backend reads: the whole flat model directory (`*.part` aside). Each must be
/// pinned (§3.4 embedder; D59).
pub const MODEL_FILES: [&str; 8] = [
    CONFIG_FILE,
    WEIGHTS_FILE,
    TOKENIZER_FILE,
    POOLING_FILE,
    DENSE1_CONFIG_FILE,
    DENSE1_WEIGHTS_FILE,
    DENSE2_CONFIG_FILE,
    DENSE2_WEIGHTS_FILE,
];

/// The Hugging Face model the pins belong to (§3.4; D33, D59).
pub const MODEL_ID: &str = "google/embeddinggemma-300m";

/// The model revision the pins were taken from (D59); also named in the checksum file's header.
pub const MODEL_REVISION: &str = "57c266a740f537b4dc058e1b0cda161fd15afa75";

/// `config/embeddinggemma-300m.sha256`, compiled in (D63 b).
const PINNED_CHECKSUMS: &str = include_str!("../../../config/embeddinggemma-300m.sha256");

/// A malformed line of a `sha256sum`-format checksum text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChecksumLineError {
    /// The 1-based line number.
    pub(crate) line: usize,
    /// What is wrong with it.
    pub(crate) message: String,
}

/// Lowercase-hex SHA-256 of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Validates a pinned digest (64 hex digits) and returns it lowercased.
pub(crate) fn parse_digest(hex: &str) -> Result<String, String> {
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(hex.to_ascii_lowercase())
    } else {
        Err("digest is not 64 hex digits (unfilled placeholder?)".to_owned())
    }
}

/// Checks that `file` is exactly one normal path component (no `/`, `\`, `..`, `.`,
/// root or prefix), i.e. a plain name inside the model directory.
pub(crate) fn check_file_name(file: &str) -> Result<(), String> {
    let mut parts = Path::new(file).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) if !file.contains(['/', '\\']) => Ok(()),
        _ => Err(format!(
            "{file:?} must be a plain file name inside the model directory"
        )),
    }
}

/// Parses `sha256sum`-format text (`<hex>  <file>` per line, an optional `*` before the name;
/// blank lines and `#` comments skipped) into lowercase digests by file name. The one parser of
/// the shipped pins and of `GemmaConfig::with_checksum_file` (D63 b).
///
/// # Errors
/// The first malformed line: no separator, a name that is not a plain file name, a digest that
/// is not 64 hex digits, or a file pinned twice.
pub(crate) fn parse_checksums(text: &str) -> Result<BTreeMap<String, String>, ChecksumLineError> {
    let mut pins = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |message: String| ChecksumLineError {
            line: n + 1,
            message,
        };
        let (hex, file) = line
            .split_once(char::is_whitespace)
            .ok_or_else(|| at("expected `<sha256>  <file>`".to_owned()))?;
        let file = file.trim_start().trim_start_matches('*');
        if !seen.insert(file.to_owned()) {
            return Err(at(format!("{file:?} is pinned twice")));
        }
        check_file_name(file).map_err(at)?;
        pins.insert(file.to_owned(), parse_digest(hex).map_err(at)?);
    }
    Ok(pins)
}

/// The compiled-in pins (D63 b): lowercase SHA-256 by local file name, exactly the eight files
/// of [`MODEL_FILES`].
///
/// # Errors
/// [`crate::EmbedError::Backend`] if the compiled-in text does not parse or does not pin exactly
/// [`MODEL_FILES`]; a unit test proves neither happens for the shipped file.
pub fn pinned_sha256() -> Result<BTreeMap<String, String>, crate::EmbedError> {
    let pins = parse_checksums(PINNED_CHECKSUMS).map_err(|e| {
        crate::EmbedError::backend(format!("compiled-in pins, line {}: {}", e.line, e.message))
    })?;
    let names: BTreeSet<&str> = pins.keys().map(String::as_str).collect();
    let want: BTreeSet<&str> = MODEL_FILES.into_iter().collect();
    if names != want {
        return Err(crate::EmbedError::backend(
            "compiled-in pins do not name exactly the eight model files",
        ));
    }
    Ok(pins)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped_file() -> String {
        std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/embeddinggemma-300m.sha256"),
        )
        .unwrap()
    }

    /// A1: the compiled-in pins equal the checksum file in the repo and pin exactly the eight
    /// D59 files.
    #[test]
    fn compiled_pins_equal_the_checksum_file() {
        assert_eq!(PINNED_CHECKSUMS, shipped_file());
        let pins = pinned_sha256().unwrap();
        assert_eq!(pins, parse_checksums(&shipped_file()).unwrap());
        let mut names: Vec<&str> = pins.keys().map(String::as_str).collect();
        names.sort_unstable();
        let mut want = MODEL_FILES.to_vec();
        want.sort_unstable();
        assert_eq!(names, want);
        assert_eq!(
            pins[WEIGHTS_FILE],
            "cbf5a78393b6a033e0b8a63a57549964f7ed5c6fbeb4ba0694214f36123f2fd2"
        );
    }

    /// The revision constant is the one the checksum file says its pins come from.
    #[test]
    fn revision_matches_the_checksum_file_header() {
        assert!(
            PINNED_CHECKSUMS.contains(&format!("{MODEL_ID} at revision {MODEL_REVISION}")),
            "the header must name {MODEL_ID} at revision {MODEL_REVISION}"
        );
    }

    #[test]
    fn parser_reports_the_first_bad_line() {
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let err = parse_checksums(&format!("# c\n{abc}  a\n{abc}  a\n")).unwrap_err();
        assert_eq!(err.line, 3);
        assert!(err.message.contains("pinned twice"), "{}", err.message);
        assert_eq!(parse_checksums(&format!("{abc}\n")).unwrap_err().line, 1);
        assert!(parse_checksums(&format!("{abc}  ../x\n")).is_err());
        assert!(parse_checksums("xyz  a\n").is_err());
    }
}

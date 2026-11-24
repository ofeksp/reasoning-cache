//! The embedding profile (D63 d): every setting that changes a vector, in one canonical
//! encoding with a SHA-256 id. Recorded vectors carry the id of the profile they were made with
//! (D63 e), so a replay with another model, revision, dimension, prefix, purpose, limit or
//! backend refuses them instead of mixing vectors from two embedders.
//!
//! Computable without the weights and without the `gemma` feature
//! ([`EmbeddingProfile::pinned_gemma`]); `GemmaEmbedder::profile` gives the same profile for a
//! loaded model with the same settings. The paper fixes none of this (§3.4 names the model
//! only); all of it is D63.

use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;

use crate::embedder::EmbedError;
use crate::pins::{MODEL_ID, MODEL_REVISION, pinned_sha256, sha256_hex};

/// Matryoshka dimensions EmbeddingGemma is trained for (§3.4 uses 768; model card; D3 notes,
/// D21).
pub const MATRYOSHKA_DIMS: [usize; 4] = [768, 512, 256, 128];

/// The model card's sentence-similarity prompt, the default for both purposes (D21).
pub(crate) const SIMILARITY_PREFIX: &str = "task: sentence similarity | query: ";

/// Default most texts per `embed` call (D21).
pub(crate) const DEFAULT_MAX_BATCH: usize = 256;

/// Default most padded tokens per forward pass (D21).
pub(crate) const DEFAULT_MAX_BATCH_TOKENS: usize = 16_384;

/// The resolved tokens-per-text limit of the pinned model: its `config.json`'s
/// `max_position_embeddings` (2048 for v1, D21, D59). A test checks it against the committed
/// copy of the pinned config, and an ignored real-weight test against the loader.
pub const PINNED_MAX_TOKENS: usize = 2048;

/// Names the code that turns a text into a vector (tokenizer rules, encoder, pooling,
/// normalisation; D21, D59) and the exact versions of the crates it runs on. Bump the leading
/// revision whenever a change could move a vector; a test fails when `Cargo.lock`'s versions of
/// `kitoken`, `candle-core` or `candle-nn` differ from the ones named here (D63 d).
pub const BACKEND_VERSION: &str =
    "arc-embed-gemma/1 kitoken=0.11.1 candle-core=0.11.1 candle-nn=0.11.1";

/// Format tag of the canonical profile encoding.
const PROFILE_FORMAT: &str = "arc-embedding-profile";

/// Version of the canonical profile encoding.
const PROFILE_VERSION: u32 = 1;

/// Which side of a retrieval pair a text is on (§2.2.2 IS1's incoming problem vs §2.1's stored
/// descriptions); selects the task prefix (D21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EmbedPurpose {
    /// A search query (default): prefixed with the query prefix.
    #[default]
    Query,
    /// A stored document: prefixed with the document prefix.
    Document,
}

/// The SHA-256 id of an [`EmbeddingProfile`]'s canonical encoding, as 64 lowercase hex digits.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProfileId(String);

impl ProfileId {
    /// The 64 hex digits.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first 12 hex digits, for messages (`arc build`'s embedder line).
    pub fn short(&self) -> &str {
        self.0.get(..12).unwrap_or(&self.0)
    }
}

impl fmt::Display for ProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Every setting that changes a vector (D63 d). Two embedders with equal profiles turn a text
/// into the same vector (up to the low bits that differ between batch shapes and CPUs, D21);
/// recorded vectors are only replayed under the profile they were recorded with (D63 e).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct EmbeddingProfile {
    /// The model ([`MODEL_ID`] for the pinned weights).
    pub model_id: String,
    /// The model revision ([`MODEL_REVISION`] for the pinned weights).
    pub revision: String,
    /// Lowercase SHA-256 by model file name, sorted (the pins the weights were checked against).
    pub pins: BTreeMap<String, String>,
    /// Output dimension (Matryoshka truncation, D21).
    pub dim: usize,
    /// Prefix of [`EmbedPurpose::Query`] texts.
    pub query_prefix: String,
    /// Prefix of [`EmbedPurpose::Document`] texts.
    pub document_prefix: String,
    /// The purpose the embedder actually embeds with (its effective prefix).
    pub purpose: EmbedPurpose,
    /// The resolved tokens-per-text limit (a number, never "the model's default").
    pub max_tokens: usize,
    /// Most texts per `embed` call; a replay refuses more, as the live embedder does.
    pub max_batch: usize,
    /// Most padded tokens per forward pass.
    pub max_batch_tokens: usize,
    /// [`BACKEND_VERSION`] for this crate's Gemma backend.
    pub backend_version: String,
}

/// The canonical encoding: a format tag and version ahead of every field, in a fixed order.
#[derive(Serialize)]
struct Canonical<'a> {
    format: &'static str,
    version: u32,
    #[serde(flatten)]
    profile: &'a EmbeddingProfile,
}

impl EmbeddingProfile {
    /// The profile of `GemmaEmbedder` with the compiled-in pins (D63 b), the default prefixes,
    /// purpose and batch limits, the pinned model's token limit and `dim`, computed without the
    /// weights and without the `gemma` feature. `GemmaEmbedder::profile` returns an equal
    /// profile for `GemmaConfig::pinned()` with the same `dim`.
    ///
    /// # Errors
    /// [`EmbedError::InvalidDimension`] unless `dim` is one of [`MATRYOSHKA_DIMS`].
    pub fn pinned_gemma(dim: usize) -> Result<Self, EmbedError> {
        if !MATRYOSHKA_DIMS.contains(&dim) {
            return Err(EmbedError::InvalidDimension(dim));
        }
        Ok(Self {
            model_id: MODEL_ID.to_owned(),
            revision: MODEL_REVISION.to_owned(),
            pins: pinned_sha256()?,
            dim,
            query_prefix: SIMILARITY_PREFIX.to_owned(),
            document_prefix: SIMILARITY_PREFIX.to_owned(),
            purpose: EmbedPurpose::Query,
            max_tokens: PINNED_MAX_TOKENS,
            max_batch: DEFAULT_MAX_BATCH,
            max_batch_tokens: DEFAULT_MAX_BATCH_TOKENS,
            backend_version: BACKEND_VERSION.to_owned(),
        })
    }

    /// The canonical encoding: compact JSON with the format tag and version first, then every
    /// field in declaration order, the pins sorted by name.
    pub fn canonical(&self) -> Vec<u8> {
        let canonical = Canonical {
            format: PROFILE_FORMAT,
            version: PROFILE_VERSION,
            profile: self,
        };
        // Strings, integers, a sorted map and a unit enum: serialising cannot fail.
        serde_json::to_vec(&canonical).unwrap_or_default()
    }

    /// The SHA-256 of [`EmbeddingProfile::canonical`].
    pub fn id(&self) -> ProfileId {
        ProfileId(sha256_hex(&self.canonical()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> EmbeddingProfile {
        EmbeddingProfile::pinned_gemma(768).unwrap()
    }

    /// The golden canonical encoding and id of the pinned 768-d profile. A change here can move
    /// recorded vectors' ids: update it only with a conscious profile change (D63 d).
    const GOLDEN_ID: &str = "4c50b862bfc16f94a38a32973f5edb9734bd4dd7fede28f82ea2fe5d2044d130";

    /// A2: the id changes with each field, and is equal for equal settings.
    #[test]
    fn id_changes_with_each_field() {
        type Change = fn(&mut EmbeddingProfile);
        let id = base().id();
        assert_eq!(id, base().id());
        assert_eq!(id.as_str().len(), 64);
        assert_eq!(id.short(), &id.as_str()[..12]);
        let changes: [(&str, Change); 14] = [
            ("model_id", |p| p.model_id.push('x')),
            ("revision", |p| p.revision = "0".repeat(40)),
            ("pin digest", |p| {
                p.pins
                    .insert(crate::WEIGHTS_FILE.to_owned(), "0".repeat(64));
            }),
            ("pin removed", |p| {
                p.pins.remove(crate::CONFIG_FILE);
            }),
            ("pin renamed", |p| {
                let v = p.pins.remove(crate::CONFIG_FILE).unwrap();
                p.pins.insert("config2.json".to_owned(), v);
            }),
            ("dim", |p| p.dim = 512),
            ("query_prefix", |p| p.query_prefix.push(' ')),
            ("document_prefix", |p| {
                p.document_prefix = "title: none | text: ".into();
            }),
            ("purpose", |p| p.purpose = EmbedPurpose::Document),
            ("max_tokens", |p| p.max_tokens = 2047),
            ("max_batch", |p| p.max_batch = 255),
            ("max_batch_tokens", |p| p.max_batch_tokens = 16_383),
            ("backend_version", |p| p.backend_version.push('+')),
            ("prefix swap", |p| {
                p.query_prefix = "a".into();
                p.document_prefix = "b".into();
            }),
        ];
        let mut seen = std::collections::BTreeSet::from([id.to_string()]);
        for (what, change) in changes {
            let mut p = base();
            change(&mut p);
            assert_ne!(p.id(), id, "{what}");
            assert!(seen.insert(p.id().to_string()), "{what} collides");
        }
    }

    /// A2: with unequal prefixes the effective purpose alone changes the id (the same text gets
    /// another prefix, so another vector).
    #[test]
    fn purpose_matters_with_unequal_prefixes() {
        let mut query = base();
        query.query_prefix = "task: search result | query: ".into();
        query.document_prefix = "title: none | text: ".into();
        let mut document = query.clone();
        document.purpose = EmbedPurpose::Document;
        assert_ne!(query.id(), document.id());
        // Swapping the prefixes and the purpose gives the same effective prefix but a different
        // profile (the other side's prefix is named too).
        let mut swapped = document.clone();
        std::mem::swap(&mut swapped.query_prefix, &mut swapped.document_prefix);
        swapped.purpose = EmbedPurpose::Query;
        assert_ne!(swapped.id(), query.id());
    }

    #[test]
    fn dim_must_be_matryoshka() {
        for dim in MATRYOSHKA_DIMS {
            assert_eq!(EmbeddingProfile::pinned_gemma(dim).unwrap().dim, dim);
        }
        for dim in [0, 1, 384, 769, 1024] {
            assert!(matches!(
                EmbeddingProfile::pinned_gemma(dim),
                Err(EmbedError::InvalidDimension(d)) if d == dim
            ));
        }
    }

    /// A2: the golden encoding. Fails on any change to the canonical form or the pinned
    /// profile's settings.
    #[test]
    fn golden_encoding() {
        let text = String::from_utf8(base().canonical()).unwrap();
        let want = concat!(
            r#"{"format":"arc-embedding-profile","version":1,"#,
            r#""model_id":"google/embeddinggemma-300m","#,
            r#""revision":"57c266a740f537b4dc058e1b0cda161fd15afa75","#,
            r#""pins":{"#,
            r#""config.json":"8f863f76e2d9c710cc833dc92efa898c9adfd41031c786507cc6b0e49c2e3e68","#,
            r#""dense1.json":"0661e5e0b67b8f8408ab31ab5d073a78972fc1dc24a49992a64796557e4f9e53","#,
            r#""dense1.safetensors":"c327f2acb00149676ade24a75e11eb6ebbd367f9ee050267ba56829d2979f702","#,
            r#""dense2.json":"8c4575c49353d63fb907878856ba94384635c3b2711fd5b7439e7f71888c66fc","#,
            r#""dense2.safetensors":"ffb6cc5162e11e2ce6bc2367e121ee3bbbc4e82e1ee26826bd7573d4948d81b8","#,
            r#""model.safetensors":"cbf5a78393b6a033e0b8a63a57549964f7ed5c6fbeb4ba0694214f36123f2fd2","#,
            r#""pooling.json":"35bbd47d7fdf1e378db6130bcc668b09d1aa67a7bbf7c8f89a9c71f4cc8ebcc6","#,
            // Split so the secret scan does not take the digest after "tokenizer" for a key.
            r#""tokenizer.json":""#,
            r#"6852f8d561078cc0cebe70ca03c5bfdd0d60a45f9d2e0e1e4cc05b68e9ec329e"},"#,
            r#""dim":768,"#,
            r#""query_prefix":"task: sentence similarity | query: ","#,
            r#""document_prefix":"task: sentence similarity | query: ","#,
            r#""purpose":"query","#,
            r#""max_tokens":2048,"max_batch":256,"max_batch_tokens":16384,"#,
            r#""backend_version":"arc-embed-gemma/1 kitoken=0.11.1 candle-core=0.11.1 candle-nn=0.11.1"}"#,
        );
        assert_eq!(text, want);
        assert_eq!(base().id().as_str(), GOLDEN_ID);
    }

    /// The version of `name` in the workspace `Cargo.lock` (exactly one entry expected).
    fn locked_version(lock: &str, name: &str) -> String {
        let header = format!("name = \"{name}\"\n");
        let mut found = lock.match_indices(&header).map(|(at, _)| {
            let rest = &lock[at + header.len()..];
            let line = rest.lines().next().unwrap();
            line.strip_prefix("version = \"")
                .and_then(|v| v.strip_suffix('"'))
                .unwrap()
                .to_owned()
        });
        let version = found
            .next()
            .unwrap_or_else(|| panic!("{name} not in Cargo.lock"));
        assert!(found.next().is_none(), "{name} locked twice");
        version
    }

    /// A2: `Cargo.lock`'s versions of the crates that compute a vector equal the ones
    /// [`BACKEND_VERSION`] names, and the workspace pins them exactly (`=x.y.z`).
    #[test]
    fn lockfile_versions_match_backend_version() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
        let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
        let named: Vec<&str> = BACKEND_VERSION.split(' ').skip(1).collect();
        assert_eq!(named.len(), 3, "{BACKEND_VERSION}");
        for name in ["kitoken", "candle-core", "candle-nn"] {
            let version = locked_version(&lock, name);
            assert!(
                named.contains(&format!("{name}={version}").as_str()),
                "Cargo.lock has {name} {version}; BACKEND_VERSION is {BACKEND_VERSION:?}"
            );
            let pinned = format!("{name} = {{ version = \"={version}\"");
            assert!(
                manifest.lines().any(|l| l.starts_with(&pinned)),
                "the workspace must pin {name} exactly (={version})"
            );
        }
    }
}

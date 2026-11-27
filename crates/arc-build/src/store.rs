//! The cache store (D45): a built cache's [`FunctionLibrary`] and [`EntryPoints`] persisted to
//! the build's cache directory and loaded back.
//!
//! The paper keeps the cache in memory: accepted functions are registered in the function
//! registry and the validated root's template and raw query as entry points (§2.2.1
//! registration), which IS1/IS2 match an incoming problem against (§2.2.2). It says nothing
//! about persistence; the format and the trust model are D45.
//!
//! **Layout:** components stay where `publish_component` wrote them (D60 d),
//! `<dir>/<sha256 of source>.wasm` (D35); the manifest is `<dir>/manifest.json` ([`MANIFEST_FILE`]).
//!
//! **Trust (D45 c):** the manifest is signed: its first line is an HMAC-SHA256 of the JSON that
//! follows, under this user's [`StoreKey`], which lives outside the store. Only a manifest this
//! user's [`CacheStore::save`] wrote loads; a copied, extracted or hand-made store is refused
//! before its JSON is parsed. The manifest pins each component's digest, and `save` only pins
//! the bytes the library's module was compiled from, so a loaded component is one this user's
//! build produced. Loading also re-checks every source with the caller's [`SourceGate`] and the
//! static narration check, the entry points' templates and parameters, accepts a component only
//! under the name `sha256(source).wasm` and only if its bytes, read once through a handle opened
//! without following symlinks, match the pinned digest, all before anything is compiled.
//! Compiling applies the host's import checks (D28) and everything runs in the sandbox (D5).
//! Load is all or nothing.

mod key;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_core::{DescriptionRegistry, RegistryError, Value};
use arc_embed::{Embedder, EmbeddingProfile, OverCap, read_capped};
use arc_host::function_build::component_file_name;
use arc_host::{CacheModule, ComponentDigest, Executor, HostError, SourceError, SourceGate};
use arc_llm::{LlmClient, Role, RoleConfig};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

pub use key::StoreKey;

use crate::artifacts::{Contracts, Parameter, Parameters};
use crate::config::MAX_EXTRACTION_ROUND_TRIPS;
use crate::display::display_safe;
use crate::library::{FunctionLibrary, LibraryEntry};
use crate::narration::{self, NarrationError};
use crate::root::{EntryPoints, EntryRecord, ParameterSpec};
use crate::validate::contract::same_tuple;
use crate::{BuilderConfig, prompts, validate};

/// The manifest's file name in the store directory.
pub const MANIFEST_FILE: &str = "manifest.json";
/// The manifest's `format` tag.
pub const FORMAT: &str = "arc-cache-manifest";
/// The manifest version this build writes and reads.
/// 3 adds the provenance and each entry's contracts, answer output and tested tuples (D67 b);
/// 2 (registration order, D52) and 1 (sorted) are refused: rebuild the cache.
pub const VERSION: u64 = 3;
/// The longest fallback chain (D17) a provenance records per role (D67 b).
pub const MAX_FALLBACKS: usize = 8;
/// The provenance's `source` model when the caller declared none (D67 b): never S's default.
pub const UNKNOWN_SOURCE: &str = "unknown";
/// The default manifest cap (the whole file, MAC line included), checked before reading.
pub const DEFAULT_MAX_MANIFEST_BYTES: u64 = 16 << 20;
/// Echoed manifest strings in errors are cut to this many characters.
const MAX_ECHO_CHARS: usize = 80;

/// The manifest (D45 b). Field order is the serialised order. `functions` are in the
/// library's registration order and `entry_points` in the order their templates were
/// registered (D52): D13 breaks exact ties by registration order, and the loader registers
/// in list order, so a loaded cache resolves every query as the saved one did.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    version: u64,
    provenance: ProvenanceJson,
    functions: Vec<FunctionJson>,
    entry_points: Vec<EntryJson>,
}

/// What a cache was built with (D67 b): no timestamps, so equal caches stay byte-identical.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProvenanceJson {
    models: ModelsJson,
    embedder: EmbedderJson,
    /// Whether dispatched functions had model primitives at build (D46 f).
    primitives: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelsJson {
    source: ModelJson,
    builder: ModelJson,
    judge: ModelJson,
    target: ModelJson,
}

/// A role's configured model id and its fallback chain (D17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelJson {
    model: String,
    fallbacks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmbedderJson {
    /// The profile id, 64 lower hex (D63 d).
    profile: String,
    dim: usize,
}

/// The embedder whose vectors a cache holds (D63 d, D67 b): its profile id and dimension.
/// Real and recorded embedders give their [`EmbeddingProfile`]'s ([`Self::of`]); a
/// dimension-only identity exists only for tests (`for_tests`, feature `test-support`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedderIdentity(EmbedderJson);

impl EmbedderIdentity {
    /// The identity of embeddings made under `profile`.
    pub fn of(profile: &EmbeddingProfile) -> Self {
        let profile_id = profile.id().to_string();
        Self(EmbedderJson {
            profile: profile_id,
            dim: profile.dim(),
        })
    }

    /// Tests only: a fixed identity for a fake embedder of dimension `dim` (the profile is the
    /// SHA-256 of a test tag and `dim`, no real profile's).
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(dim: usize) -> Self {
        let profile = hex::encode(Sha256::digest(format!("arc-build test embedder/{dim}")));
        Self(EmbedderJson { profile, dim })
    }

    /// The profile id (64 lower hex).
    pub fn profile(&self) -> &str {
        &self.0.profile
    }

    /// The dimension.
    pub fn dim(&self) -> usize {
        self.0.dim
    }
}

/// What a cache was built with (D67 b), written at the top of the manifest: each role's model
/// id and fallback chain (`source` as the caller declared it, or [`UNKNOWN_SOURCE`]), the
/// embedder and whether dispatched functions had model primitives. Only [`Self::new`] (checked)
/// and the loader make one. Equal when the recorded fields are.
#[derive(Debug, Clone)]
pub struct Provenance {
    json: ProvenanceJson,
    /// The build's clients, whose secret scan ([`LlmClient::may_contain_secret`]) the whole
    /// manifest passes at save (D67 b); none for a loaded provenance (markers only).
    scanners: Vec<Arc<LlmClient>>,
}

impl PartialEq for Provenance {
    fn eq(&self, other: &Self) -> bool {
        self.json == other.json
    }
}

impl Eq for Provenance {}

impl Provenance {
    /// The provenance of a build whose B and T are `models`' roles and J is `judge`'s, of S
    /// declared as `source` (`None`: [`UNKNOWN_SOURCE`]). Refused ([`StoreError::Provenance`])
    /// when a model id is not `[A-Za-z0-9._:-]{1,64}`, a fallback chain is longer than
    /// [`MAX_FALLBACKS`], or the provenance may hold a secret by either client's scan
    /// ([`LlmClient::may_contain_secret`]); [`CacheStore::save`] scans the whole manifest with
    /// both clients again.
    ///
    /// # Errors
    /// [`StoreError::Provenance`]; [`StoreError::Serialize`] if it cannot be serialised.
    pub fn new(
        source: Option<&str>,
        models: &Arc<LlmClient>,
        judge: &Arc<LlmClient>,
        embedder: &EmbedderIdentity,
        primitives: bool,
    ) -> Result<Self, StoreError> {
        let model = |client: &LlmClient, role| {
            let c: &RoleConfig = client.roles().get(role);
            let (model, fallbacks) = (c.model.clone(), c.fallbacks.clone());
            ModelJson { model, fallbacks }
        };
        let source = source.unwrap_or(UNKNOWN_SOURCE).to_owned();
        let json = ProvenanceJson {
            models: ModelsJson {
                source: ModelJson {
                    model: source,
                    fallbacks: Vec::new(),
                },
                builder: model(models, Role::Builder),
                judge: model(judge, Role::Judge),
                target: model(models, Role::Target),
            },
            embedder: embedder.0.clone(),
            primitives,
        };
        let mut problems = json.problems();
        let text = serde_json::to_string(&json).map_err(StoreError::Serialize)?;
        if models.may_contain_secret(&text) || judge.may_contain_secret(&text) {
            problems.push("it may hold a secret (an API key)".to_owned());
        }
        if problems.is_empty() {
            let scanners = vec![Arc::clone(models), Arc::clone(judge)];
            Ok(Self { json, scanners })
        } else {
            Err(StoreError::Provenance { problems })
        }
    }

    /// This provenance, whose save scan ([`CacheStore::save`]) also consults `client`'s
    /// ([`LlmClient::may_contain_secret`]): a build's separate primitives client (D68 b,
    /// 09a Codex 5), whose key no other client knows. Its model ids are not recorded; the
    /// recorded fields are checked against its scan now, as [`Self::new`] checks them against
    /// the build clients'.
    ///
    /// # Errors
    /// [`StoreError::Provenance`] when the provenance may hold a secret by `client`'s scan;
    /// [`StoreError::Serialize`] if it cannot be serialised.
    pub fn also_scanned_by(mut self, client: &Arc<LlmClient>) -> Result<Self, StoreError> {
        let text = serde_json::to_string(&self.json).map_err(StoreError::Serialize)?;
        if client.may_contain_secret(&text) {
            let problems = vec!["it may hold a secret (an API key)".to_owned()];
            return Err(StoreError::Provenance { problems });
        }
        self.scanners.push(Arc::clone(client));
        Ok(self)
    }

    /// `role`'s model id and fallback chain (S, B, J, T; `None` for G, which a build has not).
    pub fn model(&self, role: Role) -> Option<(&str, &[String])> {
        let m = &self.json.models;
        let found = match role {
            Role::Source => &m.source,
            Role::Builder => &m.builder,
            Role::Judge => &m.judge,
            Role::Target => &m.target,
            Role::Generator => return None,
        };
        Some((&found.model, &found.fallbacks))
    }

    /// Whether dispatched functions had model primitives at build.
    pub fn primitives(&self) -> bool {
        self.json.primitives
    }

    /// The embedder the cache's vectors were made with (its profile id and dimension).
    pub fn embedder(&self) -> EmbedderIdentity {
        EmbedderIdentity(self.json.embedder.clone())
    }

    /// Whether `text` may hold a secret: [`arc_llm::has_secret_marker`] and each build
    /// client's scan.
    fn may_contain_secret(&self, text: &str) -> bool {
        arc_llm::has_secret_marker(text) || self.scanners.iter().any(|c| c.may_contain_secret(text))
    }
}

impl ProvenanceJson {
    /// Every model id outside `[A-Za-z0-9._:-]{1,64}` and every fallback chain longer than
    /// [`MAX_FALLBACKS`], by role (the id is not echoed: it may be anything), and an embedder
    /// profile that is not 64 lower hex.
    fn problems(&self) -> Vec<String> {
        let m = &self.models;
        let roles = [
            ("source", &m.source),
            ("builder", &m.builder),
            ("judge", &m.judge),
            ("target", &m.target),
        ];
        let id_ok = |id: &String| {
            (1..=64).contains(&id.len())
                && (id.bytes()).all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
        };
        let mut problems = Vec::new();
        // `load` refuses another profile before this check (its identity is always well
        // formed); `inspect` prints the profile, so it must be one (M5/10a, Codex r1 1).
        if parse_digest(&self.embedder.profile).is_none() {
            problems.push("the embedder profile is not 64 lower hex".to_owned());
        }
        for (role, j) in roles {
            if j.fallbacks.len() > MAX_FALLBACKS {
                let n = j.fallbacks.len();
                problems.push(format!(
                    "the {role} fallback chain has {n} models, over the cap of {MAX_FALLBACKS}"
                ));
            } else if !std::iter::once(&j.model).chain(&j.fallbacks).all(id_ok) {
                let p = format!("a {role} model id is not of the form [A-Za-z0-9._:-]{{1,64}}");
                problems.push(p);
            }
        }
        problems
    }
}

/// What is read before the full, strict parse, so another version gets its own error.
#[derive(Deserialize)]
struct Header {
    format: String,
    version: u64,
}

/// One registered description (§2.2.1 function registry).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FunctionJson {
    description: String,
    source: String,
    inputs: Vec<String>,
    outputs: Vec<String>,
    /// A file name in the store directory, never a path.
    component: String,
    /// Lower-case hex SHA-256 of the component bytes.
    digest: String,
}

/// One validated root's entry record and its two keys (§2.2.1 registration, §2.2.2 IS1).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryJson {
    /// The template, which is also the first key.
    template: String,
    /// The raw query, the second key.
    query: String,
    root: String,
    component: String,
    digest: String,
    parameters: Vec<ParameterSpec>,
    /// Phase 3's contracts, conditions, `other_conditions` and answer contract (D67 a, b).
    contracts: Contracts,
    /// The root's single planned output, or null (D67 b); required (an explicit null).
    #[serde(deserialize_with = "Option::deserialize")]
    answer_output: Option<String>,
    /// The tested value tuples, in slot order (D67 b).
    tested: Vec<Vec<Value>>,
}

/// What is wrong with a directory, the manifest, a component or the key file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FileProblem {
    /// A symlink (never followed).
    #[error("a symlink")]
    Symlink,
    /// Not a directory.
    #[error("not a directory")]
    NotDirectory,
    /// Not a regular file (a directory, FIFO, socket or device).
    #[error("not a regular file")]
    NotRegular,
    /// Not owned by the effective user.
    #[error("not owned by this user")]
    Foreign,
    /// Group or world writable.
    #[error("group or world writable")]
    Writable,
    /// The key file is readable or writable by group or others.
    #[error("readable or writable by group or others")]
    Exposed,
    /// The key file is not exactly 32 bytes.
    #[error("not exactly 32 bytes")]
    WrongSize,
}

/// What is wrong with an entry record (D45 c, e).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EntryProblem {
    /// Its root is not a listed function.
    #[error("its root is not a listed function")]
    UnknownRoot,
    /// Its component or digest differs from its root's.
    #[error("its component or digest differs from its root's")]
    RootMismatch,
    /// (save) Its keys are not its template and one query, or another record shares them.
    #[error("its keys are not its template and one query")]
    Keys,
}

/// What a duplicate is (D13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DuplicateKind {
    /// A function description.
    #[error("description")]
    Description,
    /// An entry key (template or query).
    #[error("entry key")]
    EntryKey,
}

/// Why saving or loading a cache failed. On any error nothing is returned and, for a save,
/// no manifest is written. Strings taken from a manifest are cut to 80 characters.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// The store or key directory is unsafe.
    #[error("cache store {}: {problem}", path.display())]
    UnsafeDir {
        /// The directory.
        path: PathBuf,
        /// What is wrong.
        problem: FileProblem,
    },
    /// The manifest, a component or the key file is unsafe.
    #[error("cache store {}: {problem}", path.display())]
    UnsafeFile {
        /// The file.
        path: PathBuf,
        /// What is wrong.
        problem: FileProblem,
    },
    /// A file system error.
    #[error("cache store {}: {source}", path.display())]
    Io {
        /// Where.
        path: PathBuf,
        /// The error.
        #[source]
        source: std::io::Error,
    },
    /// The store directory is the signing key's directory or an ancestor of it, so the store
    /// would contain the key (D58 c); nothing was written.
    #[error(
        "cache store {}: it is or contains the directory of the signing key ({}), so the store \
         would contain the signing key",
        display_safe(&store.display().to_string()),
        display_safe(&key_dir.display().to_string())
    )]
    HoldsKey {
        /// The store directory.
        store: PathBuf,
        /// The key's directory.
        key_dir: PathBuf,
    },
    /// The store path has a `..` component (D58 c); nothing was created.
    #[error(
        "cache store {}: the path has a `..` component",
        display_safe(&path.display().to_string())
    )]
    ParentTraversal {
        /// The store directory as given.
        path: PathBuf,
    },
    /// There is no per-user state (or data) directory for the key.
    #[error("cache store: no per-user state directory for the store key")]
    NoStateDir,
    /// The OS random source failed while creating the key.
    #[error("cache store: no randomness for the store key: {0}")]
    Random(#[source] std::io::Error),
    /// The manifest or a component is over its cap (checked on the handle and by the read;
    /// a manifest over the cap is also refused at save).
    #[error("cache store {}: {size} bytes, over the cap of {max}", path.display())]
    TooLarge {
        /// The file.
        path: PathBuf,
        /// Its size (at least `max + 1`).
        size: u64,
        /// The cap.
        max: u64,
    },
    /// The manifest has no well-formed MAC line.
    #[error("cache store: the manifest is not signed")]
    NotSigned,
    /// The manifest's MAC does not verify under this user's key: changed or written elsewhere.
    #[error("cache store: the manifest's signature does not verify with this user's key")]
    BadSignature,
    /// The signed manifest is not JSON of the schema (including unknown or missing fields).
    #[error("cache store: invalid manifest: {0}")]
    Malformed(#[source] serde_json::Error),
    /// The manifest could not be serialised (save).
    #[error("cache store: the manifest could not be serialised: {0}")]
    Serialize(#[source] serde_json::Error),
    /// The `format` tag is not [`FORMAT`].
    #[error("cache store: the manifest format is {found:?}, not {FORMAT:?}")]
    WrongFormat {
        /// The tag found.
        found: String,
    },
    /// The manifest has a version this build does not read.
    #[error(
        "cache store: manifest version {found} is not supported (this build reads {supported}): \
         rebuild the cache"
    )]
    UnsupportedVersion {
        /// The version found.
        found: u64,
        /// [`VERSION`].
        supported: u64,
    },
    /// The cache was built with another embedder than the caller's (D67 b): profile ids (hex)
    /// and dimensions, the manifest's first; nothing was compiled or embedded.
    #[error(
        "cache store: the cache was built with embedder {found}, but this embedder is {expected}"
    )]
    EmbedderMismatch {
        /// The manifest's (cut to 80 characters).
        found: String,
        /// The caller's.
        expected: String,
    },
    /// The caller's `LoadEnv` pairs an embedder identity with an embedder of another
    /// dimension (D67 b); refused before anything is read.
    #[error(
        "cache store: the embedder identity has dimension {identity_dim}, but the embedder \
         {embedder_dim}"
    )]
    IdentityMismatch {
        /// `LoadEnv::embedder_identity`'s dimension.
        identity_dim: usize,
        /// `LoadEnv::embedder`'s dimension.
        embedder_dim: usize,
    },
    /// The serialised manifest may hold a secret (an API key, D67 b); nothing was written.
    #[error("cache store: the manifest may hold a secret (an API key); nothing was written")]
    SecretDetected,
    /// The provenance has a model id outside `[A-Za-z0-9._:-]{1,64}` or (save) may hold a
    /// secret (D67 b).
    #[error("cache store: provenance: {}", problems.join("; "))]
    Provenance {
        /// What is wrong.
        problems: Vec<String>,
    },
    /// A function description or an entry key is listed twice.
    #[error("cache store: the {what} {value:?} is listed twice")]
    Duplicate {
        /// What it is.
        what: DuplicateKind,
        /// The duplicate.
        value: String,
    },
    /// A component name is not `sha256(source).wasm`, or (at save) the component is not that
    /// file directly in the store directory.
    #[error("cache store: {description:?}: its component is not `<store>/<sha256 of source>.wasm`")]
    BadComponentName {
        /// The function's description.
        description: String,
    },
    /// A digest is not 64 lower-case hex.
    #[error("cache store: {description:?}: the digest is not 64 lower-case hex")]
    BadDigest {
        /// The function's description.
        description: String,
    },
    /// One component is listed under two different digests.
    #[error("cache store: component {0} is listed under two digests")]
    ConflictingDigest(String),
    /// An entry record is inconsistent with its root or its keys.
    #[error("cache store: entry {template:?}: {problem}")]
    Entry {
        /// The entry's template.
        template: String,
        /// What is wrong.
        problem: EntryProblem,
    },
    /// An entry's template, parameters or query fail the checks a built root passed (D44 b).
    #[error("cache store: entry {template:?}: {}", problems.join("; "))]
    EntryInvalid {
        /// The entry's template.
        template: String,
        /// What is wrong.
        problems: Vec<String>,
    },
    /// The source gate rejected a stored source (D30, D45 c).
    #[error("cache store: {description:?}: the source gate rejected it ({} problems)", errors.len())]
    SourceRejected {
        /// The function's description.
        description: String,
        /// The gate's findings.
        errors: Vec<SourceError>,
    },
    /// A stored source failed the static narration check (D38, D45 c).
    #[error("cache store: {description:?}: the narration check failed: {}", problems.join("; "))]
    NarrationFailed {
        /// The function's description.
        description: String,
        /// The check's findings.
        problems: Vec<String>,
    },
    /// The narration check could not run.
    #[error(transparent)]
    Narration(#[from] NarrationError),
    /// A component's bytes do not match the pinned digest (or, at save, the module's).
    #[error("cache store: component {0} does not match its digest")]
    DigestMismatch(String),
    /// A verified component failed to compile or the host's checks (D28).
    #[error("cache store: component {name}: {source}")]
    Compile {
        /// The file name.
        name: String,
        /// The host's error.
        #[source]
        source: HostError,
    },
    /// Re-registering failed (embedding).
    #[error("cache store: {0}")]
    Registry(#[from] RegistryError),
}

/// What [`CacheStore::load`] needs from the caller (D45 c, d). Owned, so an async caller can
/// move it into `spawn_blocking`.
#[derive(Debug, Clone)]
pub struct LoadEnv {
    /// Compiles the components with its engine and `max_component_bytes`; the library's
    /// registry resolves at its `do_min_score`. Dispatch loaded modules with this executor.
    pub executor: Arc<Executor>,
    /// Re-checks every source.
    pub gate: Arc<SourceGate>,
    /// Configures the narration check and the entry checks (D44 b caps).
    pub config: Arc<BuilderConfig>,
    /// Re-embeds every description and entry key.
    pub embedder: Arc<dyn Embedder>,
    /// `embedder`'s identity: a cache built under another is refused (D67 b).
    pub embedder_identity: EmbedderIdentity,
    /// The entry points' IS1 threshold.
    pub entry_min_score: f32,
}

/// A loaded cache: a fresh library and entry points (D45 d) and what it was built with.
#[derive(Debug)]
pub struct LoadedCache {
    /// The functions, re-registered; aliases share one module.
    pub library: FunctionLibrary,
    /// The entry points, both keys of each record.
    pub entry_points: EntryPoints,
    /// The manifest's provenance (D67 b); saving the cache again with it gives the same bytes.
    pub provenance: Provenance,
}

/// A cache directory with its signed manifest (D45 a, c).
#[derive(Debug, Clone)]
pub struct CacheStore {
    dir: PathBuf,
    key: StoreKey,
    max_manifest_bytes: u64,
}

#[cfg(test)]
thread_local! {
    /// Tests only: runs in [`CacheStore::save`] between the path check and the open, to swap
    /// the path (D58 c).
    pub(crate) static BEFORE_OPEN: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
}

/// An opened, checked directory: its handle and its path (for messages and path-based writes).
pub(crate) struct Dir {
    pub(crate) fd: File,
    pub(crate) path: PathBuf,
}

impl CacheStore {
    /// The store in `dir` (the build's cache directory), signed with `key` (normally
    /// [`StoreKey::user`]), manifest cap [`DEFAULT_MAX_MANIFEST_BYTES`].
    pub fn new(dir: impl Into<PathBuf>, key: StoreKey) -> Self {
        Self {
            dir: dir.into(),
            key,
            max_manifest_bytes: DEFAULT_MAX_MANIFEST_BYTES,
        }
    }

    /// The same with another manifest cap (inclusive, bytes).
    #[must_use]
    pub fn with_max_manifest_bytes(mut self, max: u64) -> Self {
        self.max_manifest_bytes = max;
        self
    }

    /// The store directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The same store (key and manifest cap) at `dir`: the serve session binds a relative
    /// store directory to its absolute path once, so the directory it checks is the one it
    /// loads (M5/08f2 r3).
    #[must_use]
    pub fn at(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = dir.into();
        self
    }

    /// The store key the manifest is signed with (opaque: its bytes never leave
    /// [`StoreKey`]; the serve log keys its question digest with it, D67 e).
    pub fn key(&self) -> &StoreKey {
        &self.key
    }

    /// Writes the signed manifest for `library` and `entry_points` (§2.2.1 registries),
    /// replacing any earlier one atomically (temp file + rename, `0600`). The directory is
    /// created `0700` if missing (its parent must exist) and checked like at load. Refused,
    /// before anything is written: a directory that is the key's directory or an ancestor of it
    /// ([`StoreError::HoldsKey`], D58 c), a component that is not `<dir>/<sha256 of source>.wasm`,
    /// whose module was not compiled from the bytes its entry pins, whose bytes on disk (at most
    /// the executor's `max_component_bytes`) differ (every alias of a name is compared with
    /// them, M5/02b A4), or an entry whose component or digest differ
    /// from its root's library entry, or whose keys are not its template and one query. The
    /// manifest (version 3) starts with `provenance` (D67 b). Equal caches give byte-identical
    /// manifests.
    ///
    /// # Blocking
    /// Reads and hashes every component: call it from async code with `spawn_blocking`.
    pub fn save(
        &self,
        library: &FunctionLibrary,
        entry_points: &EntryPoints,
        executor: &Executor,
        provenance: &Provenance,
    ) -> Result<(), StoreError> {
        self.key.check_store_dir(&self.dir)?;
        #[cfg(test)]
        BEFORE_OPEN.with(|hook| hook.borrow().as_ref().map(|f| f()));
        let dir = open_dir(&self.dir, true)?;
        self.key.check_open_store(&dir.fd, &dir.path)?;
        let max = max_component_bytes(executor);
        let canonical = dir.path.canonicalize().map_err(io_at(&dir.path))?;
        let mut functions = Vec::new();
        // The digest of each component file's bytes on disk, read once per name; every alias
        // sharing the name is compared with it (M5/02b A4, triage C4).
        let mut on_disk: BTreeMap<String, [u8; 32]> = BTreeMap::new();
        for (description, entry) in library.entries() {
            let name = component_file_name(&entry.source);
            let parent = entry.component.parent().and_then(|p| p.canonicalize().ok());
            if entry.component.file_name() != Some(name.as_ref())
                || parent != Some(canonical.clone())
            {
                let description = description.to_owned();
                return Err(StoreError::BadComponentName { description });
            }
            let module = library.registry().get_exact(description);
            if module.map(|m| m.digest()) != Some(entry.digest) {
                return Err(StoreError::DigestMismatch(name));
            }
            let disk = if let Some(digest) = on_disk.get(&name) {
                *digest
            } else {
                let digest: [u8; 32] = Sha256::digest(read_file(&dir, &name, max)?).into();
                on_disk.insert(name.clone(), digest);
                digest
            };
            if disk != entry.digest.0 {
                return Err(StoreError::DigestMismatch(name));
            }
            functions.push(FunctionJson {
                description: description.to_owned(),
                source: entry.source.clone(),
                inputs: entry.inputs.clone(),
                outputs: entry.outputs.clone(),
                component: name,
                digest: entry.digest.to_string(),
            });
        }
        let manifest = Manifest {
            format: FORMAT.to_owned(),
            version: VERSION,
            provenance: provenance.json.clone(),
            functions,
            entry_points: entries_json(library, entry_points)?,
        };
        let mut body = serde_json::to_vec_pretty(&manifest).map_err(StoreError::Serialize)?;
        body.push(b'\n');
        // D67 b: the whole manifest (a T text in a tested tuple, a re-saved provenance) passes
        // the secret scan before anything is written.
        if provenance.may_contain_secret(&String::from_utf8_lossy(&body)) {
            return Err(StoreError::SecretDetected);
        }
        let bytes = self.key.sign(&body);
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if size > self.max_manifest_bytes {
            let (path, max) = (dir.path.join(MANIFEST_FILE), self.max_manifest_bytes);
            return Err(StoreError::TooLarge { path, size, max });
        }
        let dest = dir.path.join(MANIFEST_FILE);
        (private_temp(&dir.path, &bytes)?.persist(&dest)).map_err(|e| io_at(&dest)(e.error))?;
        Ok(())
    }

    /// Loads the cache (§2.2.1 registries for §2.2.2 lookup): checks the directory, reads the
    /// manifest (capped), verifies its MAC with this store's key **before** parsing it, checks
    /// its schema, re-checks every source with the gate and the narration check and every entry
    /// like a built root, reads and digest-checks every listed component, and only then
    /// compiles them and re-registers every description and key with `env`'s embedder. Only
    /// files the manifest lists are read. All or nothing.
    ///
    /// # Blocking
    /// Compiles every component and embeds every description and key synchronously (D10, D28):
    /// call it from async code with `spawn_blocking` (the store and `env` are owned and
    /// `Clone`).
    pub fn load(&self, env: &LoadEnv) -> Result<LoadedCache, StoreError> {
        // D67 b: the caller's identity must be its embedder's (as the build checks).
        let (identity_dim, embedder_dim) = (env.embedder_identity.dim(), env.embedder.dim());
        if identity_dim != embedder_dim {
            return Err(StoreError::IdentityMismatch {
                identity_dim,
                embedder_dim,
            });
        }
        let (dir, manifest) = self.read_manifest()?;
        // D67 b: vectors of another embedder would match nothing; refused before any work.
        let (found, expected) = (&manifest.provenance.embedder, &env.embedder_identity.0);
        if found != expected {
            // A profile that is not 64 lower hex is not echoed (it may hold anything).
            let profile = if parse_digest(&found.profile).is_some() {
                found.profile.as_str()
            } else {
                "that is not 64 lower hex"
            };
            let found = format!("profile {profile} (dim {})", found.dim);
            let expected = format!("profile {} (dim {})", expected.profile, expected.dim);
            return Err(StoreError::EmbedderMismatch { found, expected });
        }
        let components = check_contents(&manifest, &env.gate, &env.config)?;

        let (engine, max) = (env.executor.engine(), max_component_bytes(&env.executor));
        // Every listed file is verified before the first one is compiled; peak memory is the
        // sum of the distinct listed components (D45 h).
        let mut verified = Vec::new();
        for (name, CheckedComponent { digest, .. }) in &components {
            let bytes = read_file(&dir, name, max)?;
            if Sha256::digest(&bytes).as_slice() != digest.0 {
                return Err(StoreError::DigestMismatch(name.clone()));
            }
            verified.push((name, *digest, bytes));
        }
        let mut modules = BTreeMap::new();
        for (name, digest, bytes) in verified {
            let module = CacheModule::compile(engine, &bytes).map_err(|source| {
                let name = name.clone();
                StoreError::Compile { name, source }
            })?;
            modules.insert(name.as_str(), (Arc::new(module), digest));
        }
        // Every function's and entry's component is in `modules` (checked above).
        let module_of = |name: &str| {
            let found = modules.get(name).cloned();
            found.ok_or_else(|| StoreError::DigestMismatch(name.to_owned()))
        };

        let embedder = &env.embedder;
        let mut registry = env
            .executor
            .config()
            .function_registry(Arc::clone(embedder))?;
        let mut entries = Vec::with_capacity(manifest.functions.len());
        for f in &manifest.functions {
            let (module, digest) = module_of(&f.component)?;
            registry.register(f.description.clone(), module)?;
            let entry = LibraryEntry {
                source: f.source.clone(),
                inputs: f.inputs.clone(),
                outputs: f.outputs.clone(),
                component: dir.path.join(&f.component),
                digest,
            };
            entries.push((f.description.clone(), entry));
        }
        let mut keys = DescriptionRegistry::new(Arc::clone(embedder), env.entry_min_score)?;
        for e in manifest.entry_points {
            let record = Arc::new(EntryRecord {
                component: dir.path.join(&e.component),
                digest: module_of(&e.component)?.1,
                root: e.root,
                template: e.template.clone(),
                parameters: e.parameters,
                contracts: e.contracts,
                answer_output: e.answer_output,
                tested: e.tested,
            });
            keys.register(e.template, Arc::clone(&record))?;
            keys.register(e.query, record)?;
        }
        Ok(LoadedCache {
            library: FunctionLibrary::from_parts(registry, entries),
            entry_points: EntryPoints::from_registry(keys),
            provenance: Provenance {
                json: manifest.provenance,
                scanners: Vec::new(),
            },
        })
    }

    /// The cache's manifest, read and checked for printing (`arc show`, D69 a): exactly
    /// [`Self::load`]'s steps up to its component reads, with the same errors (the directory,
    /// the capped read, the MAC **before** any parse, format, version, schema, provenance, and
    /// every function and entry through `gate`, the narration check and the entry checks under
    /// `config`), then nothing else. Skipped, as they guard only running and matching: reading
    /// the components (cap and digest), compiling them, the embedder-identity match (the
    /// recorded one is returned) and re-embedding. A missing or altered component is therefore
    /// not reported here; `load` still refuses it.
    ///
    /// # Blocking
    /// Reads the manifest and runs the source checks synchronously: from async code call it
    /// with `spawn_blocking`.
    ///
    /// # Errors
    /// The [`StoreError`] `load` gives for the same store, before its component reads.
    pub fn inspect(
        &self,
        gate: &SourceGate,
        config: &BuilderConfig,
    ) -> Result<StoredCache, StoreError> {
        let (_dir, manifest) = self.read_manifest()?;
        let components = check_contents(&manifest, gate, config)?;
        let functions = (manifest.functions.into_iter())
            .map(|f| {
                // Every function's component was checked (aliases share one, D41 c); a miss
                // is `load`'s `module_of` error, never an empty listing.
                let Some(checked) = components.get(&f.component) else {
                    return Err(StoreError::DigestMismatch(f.component));
                };
                Ok(StoredFunction {
                    narration_sites: checked.sites.clone(),
                    description: f.description,
                    source: f.source,
                    inputs: f.inputs,
                    outputs: f.outputs,
                    component: f.component,
                    digest: f.digest,
                })
            })
            .collect::<Result<_, _>>()?;
        let entry_points = (manifest.entry_points.into_iter())
            .map(|e| StoredEntry {
                template: e.template,
                query: e.query,
                root: e.root,
                parameters: e.parameters,
                contracts: e.contracts,
                answer_output: e.answer_output,
                tested: e.tested,
            })
            .collect();
        Ok(StoredCache {
            functions,
            entry_points,
            provenance: Provenance {
                json: manifest.provenance,
                scanners: Vec::new(),
            },
        })
    }

    /// The checked directory and the manifest: read once under the cap, its MAC verified with
    /// this store's key before anything is parsed, then format, version and the strict schema.
    fn read_manifest(&self) -> Result<(Dir, Manifest), StoreError> {
        let dir = open_dir(&self.dir, false)?;
        let bytes = read_file(&dir, MANIFEST_FILE, self.max_manifest_bytes)?;
        let body = self.key.verify(&bytes)?;
        let header: Header = serde_json::from_slice(body).map_err(StoreError::Malformed)?;
        if header.format != FORMAT {
            let found = clip(&header.format);
            return Err(StoreError::WrongFormat { found });
        }
        if header.version != VERSION {
            let (found, supported) = (header.version, VERSION);
            return Err(StoreError::UnsupportedVersion { found, supported });
        }
        let manifest: Manifest = serde_json::from_slice(body).map_err(StoreError::Malformed)?;
        Ok((dir, manifest))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl StoreKey {
    /// Tests only: `body` with this key's MAC line in front, as [`CacheStore::save`] writes a
    /// manifest, so a test can write a hand-made store for the read path (M5/10a).
    pub fn sign_for_tests(&self, body: &[u8]) -> Vec<u8> {
        self.sign(body)
    }
}

/// A cache's manifest as [`CacheStore::inspect`] read and checked it (D69 a): the functions
/// in registration order, the entry points in registration order, the provenance. Nothing was
/// compiled or embedded and no component was read: each `digest` is the one the manifest
/// records.
#[derive(Debug)]
pub struct StoredCache {
    /// The registered functions (§2.2.1 function registry), in registration order.
    pub functions: Vec<StoredFunction>,
    /// The entry points (§2.2.1 registration), in registration order.
    pub entry_points: Vec<StoredEntry>,
    /// What the cache was built with (D67 b).
    pub provenance: Provenance,
}

/// One registered function as the manifest records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFunction {
    /// Its description (the registry key).
    pub description: String,
    /// Its Rust source.
    pub source: String,
    /// Its planned inputs, in order.
    pub inputs: Vec<String>,
    /// Its planned outputs, in order.
    pub outputs: Vec<String>,
    /// Its component's file name in the store (`<sha256 of source>.wasm`).
    pub component: String,
    /// The component digest the manifest records (64 lower hex; the file was not read).
    pub digest: String,
    /// The narration call sites the shared narration check counted in `source` (D38 c), as
    /// [`crate::narration::counted_sites`] gives them: each site's 1-based line, ascending,
    /// one per site (two sites on one line repeat it). Kept from the check `inspect` ran, so
    /// the listing is exactly what was checked and the source is parsed once.
    pub narration_sites: Vec<usize>,
}

/// One entry point as the manifest records it (§2.2.1 registration, D67 b).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEntry {
    /// The template, the first key.
    pub template: String,
    /// The raw query, the second key.
    pub query: String,
    /// The root function's description.
    pub root: String,
    /// The parameters, in slot order.
    pub parameters: Vec<ParameterSpec>,
    /// Phase 3's contracts, conditions, `other_conditions` and answer contract.
    pub contracts: Contracts,
    /// The root's single planned output, if it has exactly one.
    pub answer_output: Option<String>,
    /// The tested value tuples, in slot order (entry level only: v3 stores no per-function
    /// tests).
    pub tested: Vec<Vec<Value>>,
}

/// Opens `path` as a directory without following a symlink at its last component (trailing
/// separators are dropped first, so `link/` is not resolved) and checks it on the handle: a
/// directory owned by this user, not group or world writable. With `create`, a missing
/// directory is created `0700` (its parent must exist).
pub(crate) fn open_dir(path: &Path, create: bool) -> Result<Dir, StoreError> {
    let path: PathBuf = path.components().collect();
    let unsafe_dir = |problem| StoreError::UnsafeDir {
        path: path.clone(),
        problem,
    };
    let created = create
        && match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(io_at(&path)(e)),
        };
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = match rustix::fs::open(&path, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        // macOS reports a symlink under `O_DIRECTORY | O_NOFOLLOW` as `ENOTDIR`.
        Err(Errno::LOOP | Errno::NOTDIR) => {
            let link = path.symlink_metadata().is_ok_and(|m| m.is_symlink());
            let problem = if link {
                FileProblem::Symlink
            } else {
                FileProblem::NotDirectory
            };
            return Err(unsafe_dir(problem));
        }
        Err(e) => return Err(io_at(&path)(e.into())),
    };
    if created {
        rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o700)).map_err(|e| io_at(&path)(e.into()))?;
    }
    let meta = fd.metadata().map_err(io_at(&path))?;
    if let Some(problem) = owner_mode_problem(&meta, 0o022) {
        return Err(unsafe_dir(problem));
    }
    Ok(Dir { fd, path })
}

/// The executor's component cap, as `u64`.
fn max_component_bytes(executor: &Executor) -> u64 {
    u64::try_from(executor.config().max_component_bytes).unwrap_or(u64::MAX)
}

/// The entry points as manifest records in registration order (D52), each checked against
/// the library entry of its root (S3). The keys must have been registered as pairs, a
/// record's template and then its one query (as `EntryPoints::register` and the loader do),
/// so that the list order is the key order and a load reproduces it exactly.
fn entries_json(
    library: &FunctionLibrary,
    entry_points: &EntryPoints,
) -> Result<Vec<EntryJson>, StoreError> {
    let keys_problem = |template: &str| StoreError::Entry {
        template: clip(template),
        problem: EntryProblem::Keys,
    };
    let keys: Vec<(&str, &Arc<EntryRecord>)> = entry_points.registry().iter().collect();
    let (pairs, rest) = keys.as_chunks::<2>();
    let mut out = Vec::new();
    // Keys are unique, so once the first key is the template the second cannot be.
    for [(template, record), (query, other)] in pairs {
        if *template != record.template || **other != **record {
            return Err(keys_problem(&record.template));
        }
        let root = library.entry(&record.root);
        let Some(root) =
            root.filter(|r| r.component == record.component && r.digest == record.digest)
        else {
            let template = clip(template);
            return Err(StoreError::Entry {
                template,
                problem: EntryProblem::RootMismatch,
            });
        };
        out.push(EntryJson {
            template: (*template).to_owned(),
            query: (*query).to_owned(),
            root: record.root.clone(),
            component: component_file_name(&root.source),
            digest: record.digest.to_string(),
            parameters: record.parameters.clone(),
            contracts: record.contracts.clone(),
            answer_output: record.answer_output.clone(),
            tested: record.tested.clone(),
        });
    }
    if let Some((_, record)) = rest.first() {
        return Err(keys_problem(&record.template));
    }
    Ok(out)
}

/// The content checks of a parsed manifest, shared by [`CacheStore::load`] and
/// [`CacheStore::inspect`]: the provenance's, then [`check_functions`], then
/// [`check_entries`]. Returns each component's pinned digest and narration sites.
fn check_contents(
    manifest: &Manifest,
    gate: &SourceGate,
    config: &BuilderConfig,
) -> Result<BTreeMap<String, CheckedComponent>, StoreError> {
    let problems = manifest.provenance.problems();
    if !problems.is_empty() {
        return Err(StoreError::Provenance { problems });
    }
    let components = check_functions(&manifest.functions, gate, config)?;
    check_entries(manifest, config)?;
    Ok(components)
}

/// Checks the functions (L3 names, L5 sources, L6 schema): unique descriptions, component
/// names exactly `sha256(source).wasm`, well-formed digests, one digest per component, every
/// source through the gate and the narration check (once per source). Returns each
/// component's pinned digest and the sites the narration check counted in its source.
fn check_functions(
    functions: &[FunctionJson],
    gate: &SourceGate,
    config: &BuilderConfig,
) -> Result<BTreeMap<String, CheckedComponent>, StoreError> {
    let mut descriptions = BTreeSet::new();
    let mut components: BTreeMap<String, CheckedComponent> = BTreeMap::new();
    for f in functions {
        let description = clip(&f.description);
        if !descriptions.insert(&f.description) {
            let (what, value) = (DuplicateKind::Description, description);
            return Err(StoreError::Duplicate { what, value });
        }
        if f.component != component_file_name(&f.source) {
            return Err(StoreError::BadComponentName { description });
        }
        let Some(digest) = parse_digest(&f.digest) else {
            return Err(StoreError::BadDigest { description });
        };
        match components.get(&f.component) {
            Some(pinned) if pinned.digest != digest => {
                return Err(StoreError::ConflictingDigest(f.component.clone()));
            }
            Some(_) => continue,
            None => {}
        }
        if let Err(errors) = gate.check(&f.source) {
            return Err(StoreError::SourceRejected {
                description,
                errors,
            });
        }
        // `narration::check` is `counted_sites` with the sites dropped: same rule, same text.
        let sites = match narration::counted_sites(&f.source, config)? {
            Ok(sites) => sites,
            Err(problems) => {
                return Err(StoreError::NarrationFailed {
                    description,
                    problems,
                });
            }
        };
        components.insert(f.component.clone(), CheckedComponent { digest, sites });
    }
    Ok(components)
}

/// One distinct component as [`check_functions`] checked it: the digest the manifest pins
/// and the narration sites counted in its source (`narration::counted_sites`).
struct CheckedComponent {
    digest: ComponentDigest,
    sites: Vec<usize>,
}

/// Checks the entries (L6, D44 b): unique keys (a template equal to its query is a
/// duplicate), a listed root with the same component and digest, a template whose slots match
/// the parameters ([`validate::parameters`]) and the query ([`prompts::sent_text_problem`], D52 g).
fn check_entries(manifest: &Manifest, cfg: &BuilderConfig) -> Result<(), StoreError> {
    let functions: BTreeMap<&str, &FunctionJson> = (manifest.functions.iter())
        .map(|f| (f.description.as_str(), f))
        .collect();
    let mut keys = BTreeSet::new();
    for e in &manifest.entry_points {
        for key in [&e.template, &e.query] {
            if !keys.insert(key) {
                let (what, value) = (DuplicateKind::EntryKey, clip(key));
                return Err(StoreError::Duplicate { what, value });
            }
        }
        let template = clip(&e.template);
        let root = match functions.get(e.root.as_str()) {
            None => Err(EntryProblem::UnknownRoot),
            Some(r) if r.component != e.component || r.digest != e.digest => {
                Err(EntryProblem::RootMismatch)
            }
            Some(r) => Ok(r),
        };
        let root = root.map_err(|problem| StoreError::Entry {
            template: template.clone(),
            problem,
        })?;
        let parameters = Parameters {
            template: e.template.clone(),
            parameters: (e.parameters.iter())
                .map(|p| Parameter {
                    description: p.description.clone(),
                    value: Value::Null,
                    format_example: p.format_example.clone(),
                    valid_range: p.valid_range.clone(),
                })
                .collect(),
        };
        let mut problems = validate::parameters(&parameters, cfg);
        let query = prompts::sent_text_problem("query", &e.query, cfg.max_query_bytes);
        problems.extend(query);
        problems.extend(record_problems(e, &root.outputs));
        if !problems.is_empty() {
            return Err(StoreError::EntryInvalid { template, problems });
        }
    }
    Ok(())
}

/// D67 b's entry rules, on what a built root guarantees: the answer output is the root's
/// planned output when it has exactly one, else null; one contract per parameter, passing
/// [`Contracts::problems`]; then (only for valid contracts) the tested tuples: 1 to `1 +`
/// [`MAX_EXTRACTION_ROUND_TRIPS`] of them, each passing the contract check (arity included)
/// with canonical integer leaves, none equal by value to an earlier one, and the first (Stage
/// 1's seed) passing Phase 3's seed-only `mixed` rule.
fn record_problems(e: &EntryJson, root_outputs: &[String]) -> Vec<String> {
    let (n, c) = (e.parameters.len(), &e.contracts);
    let mut problems = Vec::new();
    if c.parameters.len() != n {
        let k = c.parameters.len();
        problems.push(format!("there are {k} contracts for {n} parameters"));
    }
    problems.extend(c.problems());
    let (count, max) = (e.tested.len(), 1 + usize::from(MAX_EXTRACTION_ROUND_TRIPS));
    if count == 0 || count > max {
        problems.push(format!("there are {count} tested tuples, not 1 to {max}"));
    }
    if problems.is_empty() {
        problems.extend(tuple_problems(c, &e.tested));
    }
    let single = match root_outputs {
        [only] => Some(only),
        _ => None,
    };
    if e.answer_output.as_ref() != single {
        problems.push("the answer output is not the root's single planned output".to_owned());
    }
    problems
}

/// The tested tuples' own rules ([`record_problems`]), the first broken rule per tuple.
fn tuple_problems(c: &Contracts, tested: &[Vec<Value>]) -> Vec<String> {
    let mut problems = Vec::new();
    for (k, tuple) in tested.iter().enumerate() {
        let values: Vec<&Value> = tuple.iter().collect();
        let mut canonical = tuple.clone();
        for (contract, value) in c.parameters.iter().zip(&mut canonical) {
            validate::contract::canonicalize(contract, value);
        }
        let problem = if let Some(v) = validate::contract::check(c, &values).first() {
            Some(format!("breaks the contracts: {v}"))
        } else if canonical != *tuple {
            Some("has an integer leaf not written as a JSON integer".to_owned())
        } else if tested[..k].iter().any(|t| same_tuple(t, tuple)) {
            Some("repeats an earlier tuple".to_owned())
        } else if k == 0 {
            (validate::contract::mixed_seed_problems(c, &values)
                .into_iter()
                .next())
            .map(|p| format!("(the seed) breaks a seed rule: {p}"))
        } else {
            None
        };
        problems.extend(problem.map(|p| format!("tested tuple {} {p}", k + 1)));
    }
    problems
}

/// A digest given as exactly 64 lower-case hex digits.
fn parse_digest(hex_digest: &str) -> Option<ComponentDigest> {
    let lower = (hex_digest.bytes()).all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let mut out = [0u8; 32];
    (lower && hex::decode_to_slice(hex_digest, &mut out).is_ok()).then_some(ComponentDigest(out))
}

/// At most [`MAX_ECHO_CHARS`] characters of a manifest string, for an error.
fn clip(text: &str) -> String {
    let mut out: String = text.chars().take(MAX_ECHO_CHARS).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

/// Why a file or directory is not private to this user (`forbidden`: the mode bits it must
/// not have), if it is not: a forbidden group/world write bit is `Writable`, any other
/// forbidden bit `Exposed`.
pub(crate) fn owner_mode_problem(meta: &fs::Metadata, forbidden: u32) -> Option<FileProblem> {
    let bad = meta.mode() & forbidden;
    if meta.uid() != rustix::process::geteuid().as_raw() {
        Some(FileProblem::Foreign)
    } else if bad & 0o022 != 0 {
        Some(FileProblem::Writable)
    } else {
        (bad != 0).then_some(FileProblem::Exposed)
    }
}

/// A temp file in `dir` holding `bytes`, `0600` whatever the umask, synced; the caller
/// persists it (D45 b, c).
fn private_temp(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, StoreError> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(io_at(dir))?;
    (tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600)))
    .and_then(|()| tmp.write_all(bytes))
    .and_then(|()| tmp.as_file().sync_all())
    .map_err(io_at(tmp.path()))?;
    Ok(tmp)
}

/// Opens `name` in `dir` once, without following a symlink (and without blocking on a FIFO),
/// and checks it on that handle: a regular file owned by this user without the `forbidden`
/// mode bits. `name` is a component name checked by the caller or a fixed file name, so it
/// never leaves `dir`.
fn open_in(dir: &Dir, name: &str, forbidden: u32) -> Result<(File, fs::Metadata), StoreError> {
    let path = dir.path.join(name);
    let unsafe_file = |problem| StoreError::UnsafeFile {
        path: path.clone(),
        problem,
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::openat(&dir.fd, name, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::LOOP) => return Err(unsafe_file(FileProblem::Symlink)),
        Err(e) => return Err(io_at(&path)(e.into())),
    };
    let meta = file.metadata().map_err(io_at(&path))?;
    if !meta.is_file() {
        return Err(unsafe_file(FileProblem::NotRegular));
    }
    if let Some(problem) = owner_mode_problem(&meta, forbidden) {
        return Err(unsafe_file(problem));
    }
    Ok((file, meta))
}

/// [`open_in`] (not group or world writable), then at most `max` bytes (checked on the handle,
/// then by a bounded read through it).
fn read_file(dir: &Dir, name: &str, max: u64) -> Result<Vec<u8>, StoreError> {
    let (file, meta) = open_in(dir, name, 0o022)?;
    let path = dir.path.join(name);
    read_capped(file, max, Some(meta.len()))
        .map_err(io_at(&path))?
        .map_err(|OverCap { size }| StoreError::TooLarge { path, size, max })
}

pub(crate) fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> StoreError + use<> {
    let path = path.to_owned();
    move |source| StoreError::Io { path, source }
}

#[cfg(test)]
mod tests;

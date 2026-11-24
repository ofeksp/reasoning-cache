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
use arc_embed::{Embedder, OverCap, read_capped};
use arc_host::function_build::component_file_name;
use arc_host::{CacheModule, ComponentDigest, Executor, HostError, SourceError, SourceGate};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

pub use key::StoreKey;

use crate::artifacts::{Parameter, Parameters};
use crate::display::display_safe;
use crate::library::{FunctionLibrary, LibraryEntry};
use crate::narration::{self, NarrationError};
use crate::root::{EntryPoints, EntryRecord, ParameterSpec};
use crate::{BuilderConfig, prompts, validate};

/// The manifest's file name in the store directory.
pub const MANIFEST_FILE: &str = "manifest.json";
/// The manifest's `format` tag.
pub const FORMAT: &str = "arc-cache-manifest";
/// The manifest version this build writes and reads.
/// 2 lists functions and entry points in registration order (D52); 1 sorted them and is
/// refused.
pub const VERSION: u64 = 2;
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
    functions: Vec<FunctionJson>,
    entry_points: Vec<EntryJson>,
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
        "cache store: manifest version {found} is not supported (this build reads {supported})"
    )]
    UnsupportedVersion {
        /// The version found.
        found: u64,
        /// [`VERSION`].
        supported: u64,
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
    /// The entry points' IS1 threshold.
    pub entry_min_score: f32,
}

/// A loaded cache: a fresh library and entry points (D45 d).
#[derive(Debug)]
pub struct LoadedCache {
    /// The functions, re-registered; aliases share one module.
    pub library: FunctionLibrary,
    /// The entry points, both keys of each record.
    pub entry_points: EntryPoints,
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

    /// Writes the signed manifest for `library` and `entry_points` (§2.2.1 registries),
    /// replacing any earlier one atomically (temp file + rename, `0600`). The directory is
    /// created `0700` if missing (its parent must exist) and checked like at load. Refused,
    /// before anything is written: a directory that is the key's directory or an ancestor of it
    /// ([`StoreError::HoldsKey`], D58 c), a component that is not `<dir>/<sha256 of source>.wasm`,
    /// whose module was not compiled from the bytes its entry pins, whose bytes on disk (at most
    /// the executor's `max_component_bytes`) differ (every alias of a name is compared with
    /// them, M5/02b A4), or an entry whose component or digest differ
    /// from its root's library entry, or whose keys are not its template and one query. Equal
    /// caches give byte-identical manifests.
    ///
    /// # Blocking
    /// Reads and hashes every component: call it from async code with `spawn_blocking`.
    pub fn save(
        &self,
        library: &FunctionLibrary,
        entry_points: &EntryPoints,
        executor: &Executor,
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
            functions,
            entry_points: entries_json(library, entry_points)?,
        };
        let mut body = serde_json::to_vec_pretty(&manifest).map_err(StoreError::Serialize)?;
        body.push(b'\n');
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
        let components = check_functions(&manifest.functions, env)?;
        check_entries(&manifest, &env.config)?;

        let (engine, max) = (env.executor.engine(), max_component_bytes(&env.executor));
        // Every listed file is verified before the first one is compiled; peak memory is the
        // sum of the distinct listed components (D45 h).
        let mut verified = Vec::new();
        for (name, digest) in &components {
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
            });
            keys.register(e.template, Arc::clone(&record))?;
            keys.register(e.query, record)?;
        }
        Ok(LoadedCache {
            library: FunctionLibrary::from_parts(registry, entries),
            entry_points: EntryPoints::from_registry(keys),
        })
    }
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
        });
    }
    if let Some((_, record)) = rest.first() {
        return Err(keys_problem(&record.template));
    }
    Ok(out)
}

/// Checks the functions (L3 names, L5 sources, L6 schema): unique descriptions, component
/// names exactly `sha256(source).wasm`, well-formed digests, one digest per component, every
/// source through the gate and the narration check (once per source). Returns each
/// component's pinned digest.
fn check_functions(
    functions: &[FunctionJson],
    env: &LoadEnv,
) -> Result<BTreeMap<String, ComponentDigest>, StoreError> {
    let mut descriptions = BTreeSet::new();
    let mut components = BTreeMap::new();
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
            Some(pinned) if *pinned != digest => {
                return Err(StoreError::ConflictingDigest(f.component.clone()));
            }
            Some(_) => continue,
            None => {}
        }
        if let Err(errors) = env.gate.check(&f.source) {
            return Err(StoreError::SourceRejected {
                description,
                errors,
            });
        }
        let problems = narration::check(&f.source, &env.config)?;
        if !problems.is_empty() {
            return Err(StoreError::NarrationFailed {
                description,
                problems,
            });
        }
        components.insert(f.component.clone(), digest);
    }
    Ok(components)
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
        let problem = match functions.get(e.root.as_str()) {
            None => Some(EntryProblem::UnknownRoot),
            Some(r) if r.component != e.component || r.digest != e.digest => {
                Some(EntryProblem::RootMismatch)
            }
            Some(_) => None,
        };
        if let Some(problem) = problem {
            return Err(StoreError::Entry { template, problem });
        }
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
        if !problems.is_empty() {
            return Err(StoreError::EntryInvalid { template, problems });
        }
    }
    Ok(())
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

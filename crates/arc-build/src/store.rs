//! The cache store (D45): a built cache's [`FunctionLibrary`] and [`EntryPoints`] persisted to
//! the build's cache directory and loaded back.
//!
//! The paper keeps the cache in memory: accepted functions are registered in the function
//! registry and the validated root's template and raw query as entry points (§2.2.1
//! registration), which IS1/IS2 match an incoming problem against (§2.2.2). It says nothing
//! about persistence; the format and the trust model are D45.
//!
//! **Layout:** components stay where `build_component` wrote them,
//! `<dir>/<sha256 of source>.wasm` (D35); the manifest is `<dir>/manifest.json` ([`MANIFEST_FILE`]).
//!
//! **Trust (D45 c):** the directory is owner-only and its owner is trusted as the build user;
//! the manifest is not signed. Loading re-checks every source with the caller's [`SourceGate`]
//! and the static narration check, accepts a component only under the name `sha256(source).wasm`
//! and only if its bytes, read once through a handle opened without following symlinks, match
//! the pinned digest, all before anything is compiled. Compiling applies the host's import
//! checks (D28) and everything runs in the sandbox (D5). Load is all or nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_core::{DescriptionRegistry, RegistryError};
use arc_embed::Embedder;
use arc_host::{
    CacheModule, ComponentDigest, FunctionRegistry, HostEngine, HostError, SourceError, SourceGate,
};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::BuilderConfig;
use crate::library::{FunctionLibrary, LibraryEntry};
use crate::narration::{self, NarrationError};
use crate::root::{EntryPoints, EntryRecord, ParameterSpec};

/// The manifest's file name in the store directory.
pub const MANIFEST_FILE: &str = "manifest.json";
/// The manifest's `format` tag.
pub const FORMAT: &str = "arc-cache-manifest";
/// The manifest version this build writes and reads.
pub const VERSION: u64 = 1;
/// The default manifest cap, checked before parsing (16 MiB).
pub const DEFAULT_MAX_MANIFEST_BYTES: u64 = 16 << 20;

/// [`StoreError::Entry`]: the root is not a listed function.
pub const UNKNOWN_ROOT: &str = "its root is not a listed function";
/// [`StoreError::Entry`]: the component or digest differs from the root's.
pub const ROOT_MISMATCH: &str = "its component or digest differs from its root's";
/// [`StoreError::Entry`]: the keys are not the template and one query.
pub const ENTRY_KEYS: &str = "its keys are not its template and one query";

/// The manifest (D45 b). Field order is the serialised order; lists are sorted.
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

/// Why saving or loading a cache failed. On any error nothing is returned and, for a save,
/// no manifest is written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// The store directory is a symlink, not a directory, not owned by this user, or group or
    /// world writable.
    #[error("cache store {}: {problem}", path.display())]
    UnsafeDir {
        /// The directory.
        path: PathBuf,
        /// What is wrong.
        problem: &'static str,
    },
    /// A file system error.
    #[error("cache store: {}: {source}", path.display())]
    Io {
        /// Where.
        path: PathBuf,
        /// The error.
        #[source]
        source: std::io::Error,
    },
    /// The manifest is over the cap (checked before parsing; also refused at save).
    #[error("cache store: the manifest is {size} bytes, over the cap of {max}")]
    ManifestTooLarge {
        /// Its size (at least `max + 1` when read).
        size: u64,
        /// The cap.
        max: u64,
    },
    /// The manifest is not JSON of the schema (including unknown or missing fields).
    #[error("cache store: invalid manifest: {0}")]
    Malformed(String),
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
    /// A function description or an entry key (template or query) is listed twice.
    #[error("cache store: the {what} {value:?} is listed twice")]
    Duplicate {
        /// `description` or `entry key`.
        what: &'static str,
        /// The duplicate.
        value: String,
    },
    /// A component name is not `<64 lower-case hex>.wasm` or not `sha256(source).wasm`, or (at
    /// save) the component is not that file directly in the store directory.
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
    /// An entry's root is not a listed function, its component or digest differs from its
    /// root's, or (save) its keys are not its template and one query.
    #[error("cache store: entry {template:?}: {problem}")]
    Entry {
        /// The entry's template.
        template: String,
        /// What is wrong ([`UNKNOWN_ROOT`], [`ROOT_MISMATCH`] or [`ENTRY_KEYS`]).
        problem: &'static str,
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
    /// The manifest or a component file is a symlink, not a regular file, not owned by this
    /// user, or group or world writable.
    #[error("cache store: {name}: {problem}")]
    UnsafeFile {
        /// The file name.
        name: String,
        /// What is wrong.
        problem: &'static str,
    },
    /// A component file is over `max_component_bytes` (checked on the open handle).
    #[error("cache store: component {name} is {size} bytes, over the cap of {max}")]
    ComponentTooLarge {
        /// The file name.
        name: String,
        /// Its size (at least `max + 1`).
        size: u64,
        /// The cap.
        max: u64,
    },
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
    /// Re-registering failed (embedding), or (save) a library description has no module.
    #[error("cache store: {0}")]
    Registry(#[from] RegistryError),
}

/// What [`CacheStore::load`] needs from the caller (D45 c, d).
#[derive(Debug, Clone)]
pub struct LoadEnv<'a> {
    /// Compiles the components; its config gives `max_component_bytes` and the function
    /// registry's `do_min_score` (it must be the executor's).
    pub engine: &'a HostEngine,
    /// Re-checks every source.
    pub gate: &'a SourceGate,
    /// Configures the narration check.
    pub config: &'a BuilderConfig,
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

/// A cache directory with its manifest (D45 a).
#[derive(Debug, Clone)]
pub struct CacheStore {
    dir: PathBuf,
    max_manifest_bytes: u64,
}

impl CacheStore {
    /// The store in `dir` (the build's cache directory), manifest cap
    /// [`DEFAULT_MAX_MANIFEST_BYTES`].
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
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

    /// Writes the manifest for `library` and `entry_points` (§2.2.1 registries), replacing any
    /// earlier one atomically (temp file + rename, `0600`). The directory is created `0700` if
    /// missing and checked like at load. Refused, before anything is written: a component that
    /// is not `<dir>/<sha256 of source>.wasm`, whose bytes (at most `max_component_bytes`) do
    /// not match the module's digest, or an entry whose component or digest differ from its
    /// root's library entry. Equal caches give byte-identical manifests.
    pub fn save(
        &self,
        library: &FunctionLibrary,
        entry_points: &EntryPoints,
        max_component_bytes: u64,
    ) -> Result<(), StoreError> {
        let dir = self.open_dir(true)?;
        let canonical = self.dir.canonicalize().map_err(io_at(&self.dir))?;
        let mut functions = Vec::new();
        let mut checked = BTreeSet::new();
        for (description, entry) in library.entries() {
            let bad_name = || StoreError::BadComponentName {
                description: description.to_owned(),
            };
            let name = component_name(&entry.source);
            let parent = entry.component.parent().and_then(|p| p.canonicalize().ok());
            if entry.component.file_name() != Some(name.as_ref())
                || parent != Some(canonical.clone())
            {
                return Err(bad_name());
            }
            let module = library.registry().get_exact(description);
            if module.map(|m| m.digest()) != Some(entry.digest) {
                return Err(StoreError::DigestMismatch(name));
            }
            if checked.insert(name.clone()) {
                let bytes = read_file(&dir, &name, max_component_bytes)?;
                if Sha256::digest(&bytes).as_slice() != entry.digest.0 {
                    return Err(StoreError::DigestMismatch(name));
                }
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
        let mut bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| StoreError::Malformed(e.to_string()))?;
        bytes.push(b'\n');
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if size > self.max_manifest_bytes {
            let max = self.max_manifest_bytes;
            return Err(StoreError::ManifestTooLarge { size, max });
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir).map_err(io_at(&self.dir))?;
        (tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600)))
        .and_then(|()| tmp.write_all(&bytes))
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(io_at(tmp.path()))?;
        let dest = self.dir.join(MANIFEST_FILE);
        tmp.persist(&dest).map_err(|e| io_at(&dest)(e.error))?;
        Ok(())
    }

    /// Loads the cache (§2.2.1 registries for §2.2.2 lookup): checks the directory, reads the
    /// manifest (capped before parsing), checks its schema, re-checks every source with the
    /// gate and the narration check, reads and digest-checks every listed component, and only
    /// then compiles them and re-registers every description and key with `env`'s embedder.
    /// Only files the manifest lists are read. All or nothing.
    pub fn load(&self, env: &LoadEnv<'_>) -> Result<LoadedCache, StoreError> {
        let dir = self.open_dir(false)?;
        let bytes =
            read_file(&dir, MANIFEST_FILE, self.max_manifest_bytes).map_err(|e| match e {
                StoreError::ComponentTooLarge { size, max, .. } => {
                    StoreError::ManifestTooLarge { size, max }
                }
                e => e,
            })?;
        let malformed = |e: serde_json::Error| StoreError::Malformed(e.to_string());
        let header: Header = serde_json::from_slice(&bytes).map_err(malformed)?;
        if header.format != FORMAT {
            return Err(StoreError::WrongFormat {
                found: header.format.chars().take(64).collect(),
            });
        }
        if header.version != VERSION {
            let (found, supported) = (header.version, VERSION);
            return Err(StoreError::UnsupportedVersion { found, supported });
        }
        let manifest: Manifest = serde_json::from_slice(&bytes).map_err(malformed)?;
        let components = check_functions(&manifest.functions, env)?;
        check_entries(&manifest)?;

        let max = u64::try_from(env.engine.config().max_component_bytes).unwrap_or(u64::MAX);
        let mut verified = Vec::new();
        for (name, digest) in &components {
            let bytes = read_file(&dir, name, max)?;
            if Sha256::digest(&bytes).as_slice() != digest.0 {
                return Err(StoreError::DigestMismatch(name.clone()));
            }
            verified.push((name, *digest, bytes));
        }
        // Every listed file is verified before the first one is compiled.
        let mut modules = BTreeMap::new();
        for (name, digest, bytes) in verified {
            let module = CacheModule::compile(env.engine, &bytes).map_err(|source| {
                let name = name.clone();
                StoreError::Compile { name, source }
            })?;
            modules.insert(name.as_str(), (Arc::new(module), digest));
        }
        let module_of = |name: &str| {
            let found = modules.get(name).cloned();
            found.ok_or_else(|| StoreError::DigestMismatch(name.to_owned()))
        };

        let mut registry = FunctionRegistry::new(Arc::clone(&env.embedder), env.engine.config())?;
        let mut entries = BTreeMap::new();
        for f in &manifest.functions {
            let (module, digest) = module_of(&f.component)?;
            registry.register(f.description.clone(), module)?;
            let entry = LibraryEntry {
                source: f.source.clone(),
                inputs: f.inputs.clone(),
                outputs: f.outputs.clone(),
                component: self.dir.join(&f.component),
                digest,
            };
            entries.insert(f.description.clone(), entry);
        }
        let mut keys = DescriptionRegistry::new(Arc::clone(&env.embedder), env.entry_min_score)?;
        for e in manifest.entry_points {
            let record = Arc::new(EntryRecord {
                component: self.dir.join(&e.component),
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

    /// Opens the store directory without following a symlink at its last component and checks
    /// it on the handle: a directory owned by this user, not group or world writable. With
    /// `create`, a missing directory is created `0700` (its parent must exist).
    fn open_dir(&self, create: bool) -> Result<File, StoreError> {
        let path = &self.dir;
        let unsafe_dir = |problem| StoreError::UnsafeDir {
            path: path.clone(),
            problem,
        };
        if create {
            match fs::DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                    .map_err(io_at(path))?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(io_at(path)(e)),
            }
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let dir = match rustix::fs::open(path, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            // macOS reports a symlink under `O_DIRECTORY | O_NOFOLLOW` as `ENOTDIR`.
            Err(Errno::LOOP | Errno::NOTDIR) => {
                let link = path.symlink_metadata().is_ok_and(|m| m.is_symlink());
                return Err(unsafe_dir(if link {
                    "a symlink"
                } else {
                    "not a directory"
                }));
            }
            Err(e) => return Err(io_at(path)(e.into())),
        };
        let meta = dir.metadata().map_err(io_at(path))?;
        owner_mode_problem(&meta).map_or(Ok(dir), |p| Err(unsafe_dir(p)))
    }
}

/// The entry points as manifest records, sorted by template, each checked against the
/// library entry of its root (S3).
fn entries_json(
    library: &FunctionLibrary,
    entry_points: &EntryPoints,
) -> Result<Vec<EntryJson>, StoreError> {
    let mut by_template: BTreeMap<&str, (&EntryRecord, Vec<&str>)> = BTreeMap::new();
    for (key, record) in entry_points.registry().iter() {
        let slot = by_template
            .entry(&record.template)
            .or_insert((record, Vec::new()));
        if key != record.template {
            slot.1.push(key);
        }
        if *slot.0 != **record {
            let template = record.template.clone();
            return Err(StoreError::Entry {
                template,
                problem: ENTRY_KEYS,
            });
        }
    }
    let mut out = Vec::new();
    for (template, (record, queries)) in by_template {
        let template = template.to_owned();
        let registered = entry_points.registry().get_exact(&template).is_some();
        let ([query], true) = (queries.as_slice(), registered) else {
            return Err(StoreError::Entry {
                template,
                problem: ENTRY_KEYS,
            });
        };
        let root = library.entry(&record.root);
        let Some(root) =
            root.filter(|r| r.component == record.component && r.digest == record.digest)
        else {
            return Err(StoreError::Entry {
                template,
                problem: ROOT_MISMATCH,
            });
        };
        out.push(EntryJson {
            template,
            query: (*query).to_owned(),
            root: record.root.clone(),
            component: component_name(&root.source),
            digest: record.digest.to_string(),
            parameters: record.parameters.clone(),
        });
    }
    Ok(out)
}

/// Checks the functions (L3 names, L5 sources, L6 schema): unique descriptions, component
/// names exactly `sha256(source).wasm`, well-formed digests, one digest per component, every
/// source through the gate and the narration check (once per source). Returns each
/// component's pinned digest.
fn check_functions(
    functions: &[FunctionJson],
    env: &LoadEnv<'_>,
) -> Result<BTreeMap<String, ComponentDigest>, StoreError> {
    let mut descriptions = BTreeSet::new();
    let mut components = BTreeMap::new();
    for f in functions {
        let description = f.description.clone();
        if !descriptions.insert(&f.description) {
            let (what, value) = ("description", description);
            return Err(StoreError::Duplicate { what, value });
        }
        if f.component != component_name(&f.source) {
            return Err(StoreError::BadComponentName { description });
        }
        let digest = parse_digest(&f.digest).ok_or(StoreError::BadDigest {
            description: description.clone(),
        })?;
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
        let problems = narration::check(&f.source, env.config)?;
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

/// Checks the entries (L6): unique keys (a template equal to its query is a duplicate), a
/// listed root, and the root's component and digest.
fn check_entries(manifest: &Manifest) -> Result<(), StoreError> {
    let mut keys = BTreeSet::new();
    for e in &manifest.entry_points {
        for key in [&e.template, &e.query] {
            if !keys.insert(key) {
                let (what, value) = ("entry key", key.clone());
                return Err(StoreError::Duplicate { what, value });
            }
        }
        let template = e.template.clone();
        let root = manifest.functions.iter().find(|f| f.description == e.root);
        let Some(root) = root else {
            return Err(StoreError::Entry {
                template,
                problem: UNKNOWN_ROOT,
            });
        };
        if root.component != e.component || root.digest != e.digest {
            return Err(StoreError::Entry {
                template,
                problem: ROOT_MISMATCH,
            });
        }
    }
    Ok(())
}

/// `sha256(source).wasm`, the only name `build_component` gives a component (D35).
fn component_name(source: &str) -> String {
    format!("{}.wasm", hex::encode(Sha256::digest(source)))
}

/// A digest given as exactly 64 lower-case hex digits.
fn parse_digest(hex_digest: &str) -> Option<ComponentDigest> {
    let lower = hex_digest
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let mut out = [0u8; 32];
    (lower && hex::decode_to_slice(hex_digest, &mut out).is_ok()).then_some(ComponentDigest(out))
}

/// Why a file or directory is not private to this user, if it is not.
fn owner_mode_problem(meta: &fs::Metadata) -> Option<&'static str> {
    if meta.uid() != rustix::process::geteuid().as_raw() {
        Some("not owned by this user")
    } else if meta.mode() & 0o022 != 0 {
        Some("group or world writable")
    } else {
        None
    }
}

/// Opens `name` in `dir` once, without following a symlink (and without blocking on a FIFO),
/// checks it on that handle (a regular file, private to this user, at most `max` bytes) and
/// reads it through the same handle with a bounded reader. `name` was checked by the caller
/// (a component name or [`MANIFEST_FILE`]), so it never leaves `dir`.
fn read_file(dir: &File, name: &str, max: u64) -> Result<Vec<u8>, StoreError> {
    let unsafe_file = |problem| StoreError::UnsafeFile {
        name: name.to_owned(),
        problem,
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::openat(dir, name, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::LOOP) => return Err(unsafe_file("a symlink")),
        Err(e) => return Err(io_at(Path::new(name))(e.into())),
    };
    let meta = file.metadata().map_err(io_at(Path::new(name)))?;
    if !meta.is_file() {
        return Err(unsafe_file("not a regular file"));
    }
    if let Some(problem) = owner_mode_problem(&meta) {
        return Err(unsafe_file(problem));
    }
    let mut bytes = Vec::new();
    if meta.len() <= max {
        (file.take(max.saturating_add(1)))
            .read_to_end(&mut bytes)
            .map_err(io_at(Path::new(name)))?;
    }
    let size = meta
        .len()
        .max(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    if size > max {
        let name = name.to_owned();
        return Err(StoreError::ComponentTooLarge { name, size, max });
    }
    Ok(bytes)
}

fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> StoreError + use<> {
    let path = path.to_owned();
    move |source| StoreError::Io { path, source }
}

#[cfg(test)]
mod tests;

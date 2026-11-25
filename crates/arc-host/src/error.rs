//! Errors of the execution host.

use std::path::PathBuf;
use std::time::Duration;

use crate::source_gate::SourceError;
use crate::toolchain::ToolchainError;

/// An error from configuring the engine, checking a component or building a guest.
///
/// A component is untrusted input (D28). What each variant embeds is listed on it; no variant
/// embeds component bytes.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HostError {
    /// The host's own engine configuration was rejected by `wasmtime` (not guest input).
    #[error("engine configuration rejected")]
    Engine(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The bytes exceed `HostConfig::max_component_bytes`. Embeds the two sizes only.
    #[error("component is {size} bytes, limit is {max}")]
    ComponentTooLarge {
        /// Size of the rejected bytes.
        size: usize,
        /// The configured limit.
        max: usize,
    },
    /// The bytes are not a valid component for this engine. Embeds nothing from the input.
    #[error("invalid component")]
    InvalidComponent,
    /// A core function body of a valid component exceeds
    /// `HostConfig::max_function_body_bytes`, refused before native compilation (D29, D55 e).
    /// Embeds the largest body's size and the limit only.
    #[error("a function body is {size} bytes, limit is {max}")]
    FunctionTooLarge {
        /// Size of the largest function body.
        size: usize,
        /// The configured limit.
        max: usize,
    },
    /// The component imports something outside the allowlist (D28). Embeds the first offending
    /// import name in sorted order, a validated component-model name, capped at
    /// 256 bytes (longer names end in `…[truncated]`).
    #[error("forbidden import: {name}")]
    ForbiddenImport {
        /// The (capped) import name.
        name: String,
    },
    /// The component does not export exactly `run: func() -> result<_, string>` (D26). Embeds
    /// a fixed description and the export count, never export names.
    #[error("bad exports: {0}")]
    BadExports(String),
    /// The host cannot count exactly what instantiating the component adds to a store's
    /// instance, memory and table counts (D29): it contains a nested component or an imported
    /// core module, or it lowers a function it lifts itself. `do` relies on that count to
    /// refuse a callee recoverably, so such components are not accepted. `build_function`
    /// never produces one.
    #[error(
        "component structure the host cannot count (nested component, imported core module or \
         lift-then-lower adapter)"
    )]
    UncountableComponent,
    /// A file-system operation of the host failed. Embeds the host path.
    #[error("i/o error at {}", path.display())]
    Io {
        /// The path being accessed.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The package name given to `build_guest` is not `[A-Za-z0-9_-]+` or starts with `-`.
    /// Embeds the caller's name, capped like `ForbiddenImport`.
    #[error("invalid guest package name {0:?}")]
    InvalidPackageName(String),
    /// cargo reported success but the expected `.wasm` is missing. Embeds the host path.
    #[error("guest build produced no artifact at {}", .0.display())]
    MissingArtifact(PathBuf),
    /// The guest build ran longer than its timeout and was killed (D30). `group_killed` is
    /// false when the process-group kill failed and only cargo itself was killed, so compiler
    /// processes it started may still be running.
    #[error(
        "guest build timed out after {after:?}{}",
        if *group_killed { "" } else { " (process-group kill failed; only cargo was killed)" }
    )]
    BuildTimeout {
        /// The configured timeout.
        after: Duration,
        /// Whether the whole process group was killed.
        group_killed: bool,
    },
    /// cargo failed (D30). Embeds the exit status and the tail of cargo's output (stdout, then
    /// stderr) with the target directory, the source directory, `$CARGO_HOME`, `$RUSTUP_HOME`
    /// and `$HOME` replaced by `<target>`, `<src>`, `<cargo-home>`, `<rustup-home>` and `~`,
    /// then cut to `BuildOptions::max_log_bytes`. The output may quote guest source lines
    /// (compiler diagnostics).
    #[error("guest build failed: {0}")]
    GuestBuild(String),
    /// The source gate rejected a generated file (D30); nothing was written or built. Embeds
    /// every [`SourceError`] (positions, constructs and reasons, which quote at most
    /// identifiers and paths of the source). `Display` lists at most
    /// [`MAX_DISPLAYED_SOURCE_ERRORS`] of them plus "… and K more", because the text goes into
    /// the builder's prompt.
    #[error("source rejected (D30): {}", join_errors(.0))]
    SourceRejected(Vec<SourceError>),
    /// `/.cargo/config.toml` or `/.cargo/config` exists. Cargo runs from `/` and would read it,
    /// so `build_function` refuses to build (D35). Embeds the host path.
    #[error("refusing to build: cargo would read {}", .0.display())]
    AmbientCargoConfig(PathBuf),
    /// A locked dependency of the template could not be put into the host-owned
    /// `CARGO_HOME` (D35). Embeds the package; the cause is the [`RegistryProblem`].
    #[error("template dependency {package}: {problem}")]
    Registry {
        /// `name-version` of the package (or `Cargo.lock`).
        package: String,
        /// What is wrong.
        #[source]
        problem: RegistryProblem,
    },
    /// A function build produced more than its limit (D29, D35): the `.wasm` (checked before it
    /// is read or copied) or the whole target directory (checked after the build; the
    /// directory's contents are then deleted). Embeds the sizes only.
    #[error("build output too large: {what} is {size} bytes, limit is {max}")]
    BuildOutputTooLarge {
        /// `"component"` or `"target directory"`.
        what: &'static str,
        /// Measured size.
        size: u64,
        /// The configured limit.
        max: u64,
    },
    /// A [`crate::HostConfig`] limit is out of range (see `HostConfig::validate`).
    #[error("invalid host config: {field} {problem}")]
    InvalidConfig {
        /// The field.
        field: &'static str,
        /// What is wrong.
        problem: &'static str,
    },
    /// The compile watchdog could not start (D60 c): this process's resident memory could not
    /// be measured, or its monitor thread could not be spawned. The compile was refused, never
    /// run unwatched. Embeds the I/O error only.
    #[error("cannot start the compile watchdog")]
    CompileWatchdog(#[source] std::io::Error),
    /// The epoch ticker thread of an [`crate::Executor`] could not be started.
    #[error("cannot start the epoch ticker thread")]
    Ticker(#[source] std::io::Error),
    /// The work or target directory of `build_function` is not a directory owned by this user
    /// without group or world write access (D35). Embeds the host path.
    #[error("unsafe build directory {}: {problem}", path.display())]
    UnsafeWorkDir {
        /// The directory.
        path: PathBuf,
        /// What is wrong.
        problem: &'static str,
    },
    /// The work directory of `build_function` holds a `cargo-home-v2` the host may not remove
    /// (D55 i): no ownership marker, not this user's, group or world writable, or not a real
    /// directory. It was left untouched and nothing was built. Embeds the path.
    #[error(
        "{} {problem}, so arc-host will not remove it: remove it yourself or choose another \
         work directory",
        path.display()
    )]
    ForeignCargoHome {
        /// The `cargo-home-v2` directory.
        path: PathBuf,
        /// What is wrong, e.g. "has no arc-host marker (`.arc-host-cargo-home`)".
        problem: &'static str,
    },
    /// The pinned toolchain of `build_function` could not be resolved or was refused when the
    /// `FunctionBuildConfig` was created (D40); nothing was built or written.
    #[error("build toolchain: {0}")]
    Toolchain(#[from] ToolchainError),
    /// A host path a build hands cargo (in an argument or the environment) contains an ASCII
    /// control character, or `PATH` an entry with `:` (D55): it could split
    /// `CARGO_ENCODED_RUSTFLAGS` (U+001F) or `PATH` into extra entries, so nothing is run.
    /// Names which path; the path itself is not embedded.
    #[error("the {which} path handed to cargo contains a control character (or `:` in PATH)")]
    UnsafeBuildPath {
        /// `"work directory"`, `"target directory"`, `"manifest"`, `"CARGO_HOME"`,
        /// `"rustc"`, `"cargo"`, `"PATH"` or `"wasm linker"`.
        which: &'static str,
    },
    /// The build's process group used more resident memory than
    /// `BuildOptions::max_rss_bytes` and was killed by the RSS watchdog (D40). Embeds the
    /// measured sum and the cap. `group_killed` as in [`HostError::BuildTimeout`].
    #[error(
        "guest build used {rss} bytes of memory, limit is {max}; killed{}",
        if *group_killed { "" } else { " (process-group kill failed; only cargo was killed)" }
    )]
    BuildMemoryExceeded {
        /// The process group's summed RSS when it was measured over the cap.
        rss: u64,
        /// The configured cap.
        max: u64,
        /// Whether the whole process group was killed.
        group_killed: bool,
    },
    /// A container build (D60) had a process killed by the container's memory limit (the
    /// count in its reply, or the engine's OOM state; M5/02 B8). A host fault like
    /// [`HostError::BuildMemoryExceeded`]; it wins over the compiler failure the kill causes.
    /// Embeds the limit only: the engine reports the kill, not a measured size.
    #[error("container build ran out of memory: its limit of {limit} bytes killed a process")]
    ContainerOutOfMemory {
        /// The container memory limit.
        limit: u64,
    },
    /// A container build (D60) got no valid reply: no reply, a truncated or malformed one,
    /// bytes after it, an exit the reply does not explain, or an interrupt. The engine's
    /// fault, never compiler output (M5/02 B7). Embeds what was wrong and the escaped tail of
    /// the runtime's stderr.
    #[error("container build: {0}")]
    ContainerEngine(String),
    /// A container build (D60) was stopped (`cause`: timed out, interrupted, …) but removing
    /// its container was not confirmed: it may still run. Names the job identity (C2).
    #[error(
        "container build {cause}, and removing its container {job} was not confirmed: it may \
         still be running; check with `docker ps -a` (or podman) and remove it"
    )]
    ContainerRemovalUnconfirmed {
        /// The container's name (its job identity).
        job: String,
        /// Why it was being removed.
        cause: &'static str,
    },
    /// The cache directory already holds an entry under a component's name that is not exactly
    /// the component's bytes (D60 d, M5/02b A1): a regular file with other bytes, one over the
    /// size cap, or something else (a symlink, a directory, a FIFO). It is left untouched; never
    /// the generated source's fault.
    #[error("{}: {problem}; it is left untouched", .path.display())]
    ComponentConflict {
        /// The entry.
        path: PathBuf,
        /// What it is.
        problem: &'static str,
    },
    /// The build was cancelled (its caller's future was dropped, D60 d, M5/02b B2): its
    /// compiler was stopped and nothing was published.
    #[error("the build was cancelled")]
    BuildCancelled,
}

/// An error from [`crate::Executor::invoke`]: the invocation was aborted and the caller's
/// `Context` has the same layers and entries as before the call (D31).
///
/// A guest is untrusted. Variants that carry text say where it comes from; none carries a
/// value the guest stored.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ExecError {
    /// The guest's `run` returned `Err` (D31). Embeds the guest's message, cut to
    /// `HostConfig::max_text_bytes`; treat it as untrusted text.
    #[error("guest returned an error: {0}")]
    Guest(String),
    /// The invocation used up `HostConfig::fuel_per_invocation` (D29).
    #[error("guest ran out of fuel")]
    OutOfFuel,
    /// The guest ran its own code for longer than `HostConfig::guest_time_budget`, time spent
    /// inside host imports excluded (D29).
    #[error("guest exceeded its time budget")]
    Timeout,
    /// The guest hit a store limit (D29): memory or table growth, including the store-wide
    /// `HostConfig::max_total_memory_bytes` of a whole `do` tree; or its imports spent
    /// `HostConfig::max_embed_time` (D60 e). Embeds a fixed description.
    #[error("guest exceeded a resource limit: {0}")]
    ResourceLimit(&'static str),
    /// The guest trapped (D31): `unreachable` (where a Rust panic ends with
    /// `panic = "abort"`), a call to a trapped WASI stub (D28), or another runtime fault.
    /// Embeds `wasmtime`'s fixed trap description, the stub's interface and function name, or
    /// another runtime message capped at 256 bytes.
    #[error("guest trapped: {0}")]
    Trap(String),
    /// The component could not be linked or instantiated against this host: it imports a host
    /// function with the wrong type, declares something other than functions, resources and
    /// types under an allowed WASI interface, the entry function exceeds
    /// `HostConfig::max_instances` / `max_memories` / `max_tables` while instantiating (a `do`
    /// callee that would exceed them gets `host-error::limit` instead, from the host's exact
    /// count), or instantiation fails for another reason without a typed trap. Embeds
    /// `wasmtime`'s message, capped at 256 bytes (it can quote import names from the component).
    #[error("cannot instantiate the component: {0}")]
    Instantiate(String),
    /// A fault on the host side (an embedding error, a broken invariant), which also aborts
    /// the invocation (D31). Embeds the host's message, which never quotes stored values. If
    /// the guest had already failed when restoring the `Context` failed too, both messages are
    /// embedded, and the `Context` may then hold the payload layer.
    #[error("host fault: {0}")]
    Host(String),
    /// The module was compiled by a different [`crate::HostEngine`] than the executor's
    /// (caller error); nothing ran.
    #[error("the module was compiled by a different engine")]
    WrongEngine,
    /// [`crate::Executor::call`] found no function in the registry whose description scores
    /// at least `HostConfig::do_min_score` within `arc_core::SCORE_TOLERANCE` (§2.1; D13, D49)
    /// (caller error); nothing ran. Embeds the
    /// caller's description, capped at 256 bytes.
    #[error("no registered function matches {0:?}")]
    NotFound(String),
    /// The [`crate::FunctionRegistry`]'s `min_score` differs from the executor's
    /// `HostConfig::do_min_score`, the single source of truth for the `do` threshold (D13,
    /// D29) (caller error); nothing ran.
    #[error("the function registry's min_score differs from HostConfig::do_min_score")]
    RegistryThreshold,
    /// The description passed to `Executor::invoke_named` is longer than
    /// `HostConfig::max_text_bytes` (caller error); nothing ran. Embeds the two sizes.
    #[error("function description is {len} bytes, limit is {max}")]
    DescriptionTooLong {
        /// Length of the description.
        len: usize,
        /// The configured limit.
        max: usize,
    },
    /// The entry payload breaks a rule a guest's `do` payload obeys (D29, D51) (caller error);
    /// nothing ran and the embedder was not called. Embeds the `HostConfig` limit's name, the
    /// measured size and the limit, never a value. For `max_json_bytes` and `max_json_depth`
    /// the size is a lower bound: measuring stops just past the limit.
    #[error("entry payload breaks {limit}: {size} is over the limit {max}")]
    EntryPayload {
        /// The `HostConfig` field: `max_json_bytes`, `max_json_depth`, `max_text_bytes` (a
        /// key), `max_embed_calls` (the key count) or `max_embed_bytes` (the key bytes).
        limit: &'static str,
        /// The measured size (bytes, levels or keys).
        size: usize,
        /// The configured limit.
        max: usize,
    },
    /// The context's embedder dimension × `HostConfig::max_embed_calls` × 4 bytes, the dense
    /// vectors a guest could add, is over `HostConfig::max_embedding_memory_bytes` (D51)
    /// (caller error); nothing ran. Embeds the numbers.
    #[error(
        "embedder dimension {dim} x max_embed_calls {max_embed_calls} x 4 bytes = {bytes}, \
         over max_embedding_memory_bytes {max}"
    )]
    EmbeddingMemory {
        /// The context embedder's dimension.
        dim: usize,
        /// `HostConfig::max_embed_calls`.
        max_embed_calls: usize,
        /// Their product times 4 (saturating).
        bytes: usize,
        /// `HostConfig::max_embedding_memory_bytes`.
        max: usize,
    },
}

/// Why a template dependency could not be put into the host-owned `CARGO_HOME` (D35).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RegistryProblem {
    /// The `.crate` or its index entry could not be read from the registry it is copied from
    /// (usually: not fetched; run `cargo fetch --manifest-path guests/template/Cargo.toml
    /// --locked`).
    #[error("cannot read {what} from the registry cache (not fetched?)")]
    Missing {
        /// `".crate"` or `"index entry"`.
        what: &'static str,
        /// The I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The cached `.crate` does not match the `Cargo.lock` SHA-256: possible tampering.
    #[error("the cached .crate does not match the Cargo.lock checksum")]
    ChecksumMismatch,
    /// The `.crate` or index entry is not a regular file (a FIFO, a device, a directory, or a
    /// symlink to one): refused without reading it (D55).
    #[error("the {what} in the registry cache is not a regular file")]
    NotRegularFile {
        /// `".crate"` or `"index entry"`.
        what: &'static str,
    },
    /// The `.crate` or index entry is larger than its cap (D55), checked before it is read and
    /// again while reading. Embeds the sizes only.
    #[error("the {what} in the registry cache is {size} bytes, limit is {max}")]
    TooLarge {
        /// `".crate"` or `"index entry"`.
        what: &'static str,
        /// Its size (at least `max + 1` if it grew while being read).
        size: u64,
        /// The cap.
        max: u64,
    },
    /// The embedded template lockfile is malformed or names a non-crates.io source (a host
    /// bug, not input).
    #[error("template lockfile: {0}")]
    Lockfile(&'static str),
}

/// How many [`SourceError`]s `HostError::SourceRejected`'s `Display` lists.
pub const MAX_DISPLAYED_SOURCE_ERRORS: usize = 20;

fn join_errors(errors: &[SourceError]) -> String {
    let mut text = errors
        .iter()
        .take(MAX_DISPLAYED_SOURCE_ERRORS)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    if let Some(more) = errors.len().checked_sub(MAX_DISPLAYED_SOURCE_ERRORS)
        && more > 0
    {
        text = format!("{text}; … and {more} more");
    }
    text
}

/// Maximum bytes of guest- or caller-supplied text embedded in an error.
pub(crate) const MAX_NAME_BYTES: usize = 256;

/// `text` cut to at most [`MAX_NAME_BYTES`] bytes on a char boundary, marked if cut.
pub(crate) fn cap_name(text: &str) -> String {
    if text.len() <= MAX_NAME_BYTES {
        return text.to_owned();
    }
    let mut cut = MAX_NAME_BYTES;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…[truncated]", &text[..cut])
}

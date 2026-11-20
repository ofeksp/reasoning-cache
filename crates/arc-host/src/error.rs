//! Errors of the execution host.

use std::path::PathBuf;
use std::time::Duration;

use crate::source_gate::SourceError;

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
    /// The work or target directory of `build_function` is not a directory owned by this user
    /// without group or world write access (D35). Embeds the host path.
    #[error("unsafe build directory {}: {problem}", path.display())]
    UnsafeWorkDir {
        /// The directory.
        path: PathBuf,
        /// What is wrong.
        problem: &'static str,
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

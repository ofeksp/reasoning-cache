//! Errors of the execution host.

/// An error from compiling, checking or building a cache function.
///
/// Messages never embed bytes supplied by the guest: a component is untrusted input (D28).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HostError {
    /// The engine could not be configured, or the bytes are not a valid component.
    #[error("compile error: {0}")]
    Compile(String),
    /// The component imports something outside the allowlist (D28).
    #[error("forbidden import: {name}")]
    ForbiddenImport {
        /// The first offending import name, in sorted order.
        name: String,
    },
    /// The component does not export exactly `run: func() -> result<_, string>` (D26).
    #[error("bad exports: {0}")]
    BadExports(String),
    /// Reading or writing a file failed.
    #[error("i/o error: {0}")]
    Io(String),
    /// Building a guest crate with cargo failed (D30).
    #[error("guest build failed: {0}")]
    GuestBuild(String),
}

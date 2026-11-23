//! Guest SDK for ARC cache functions (paper §2.1; D5, D26).
//!
//! Generates the bindings of the `semantic-function` world in `wit/arc-cache.wit`, re-exports
//! them, and adds thin helpers that move [`serde_json::Value`]s across the JSON-text boundary
//! (D26). It adds no behaviour of its own: every limit is enforced by the host (D28).
//!
//! A cache function is a plain `pub fn run() -> Result<(), String>` exported with
//! [`export_function!`].

// Lets the generated code and the exported macros use the same `::arc_guest` paths.
extern crate self as arc_guest;

/// Bindings generated from `wit/arc-cache.wit` (world `semantic-function`).
pub mod bindings {
    wit_bindgen::generate!({
        path: "../../wit",
        world: "semantic-function",
        pub_export_macro: true,
        default_bindings_module: "::arc_guest::bindings",
        runtime_path: "::arc_guest::__wit_bindgen::rt",
    });
}

pub use bindings::arc::cache::host::{self, HostError, Outputs};
pub use bindings::{Guest, export};
pub use serde_json::Value;

#[doc(hidden)]
pub use wit_bindgen as __wit_bindgen;

/// Error of a helper: the host refused the call, or it returned JSON that does not parse.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The host returned a `host-error`.
    Host(HostError),
    /// The host returned text that is not valid JSON.
    Json(serde_json::Error),
}

impl From<HostError> for Error {
    fn from(e: HostError) -> Self {
        Self::Host(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (kind, msg) = match self {
            Self::Json(e) => return write!(f, "invalid JSON from host: {e}"),
            Self::Host(HostError::NotFound(m)) => ("not found", m),
            Self::Host(HostError::InvalidJson(m)) => ("invalid JSON", m),
            Self::Host(HostError::Limit(m)) => ("limit exceeded", m),
            Self::Host(HostError::CalleeFailed(m)) => ("callee failed", m),
            Self::Host(HostError::Unsupported(m)) => ("unsupported", m),
            Self::Host(HostError::Llm(m)) => ("LLM error", m),
        };
        write!(f, "host error: {kind}: {msg}")
    }
}

impl std::error::Error for Error {}

/// The [`Display`](core::fmt::Display) text, so `run() -> Result<(), String>` can apply `?` to
/// the helpers' results.
impl From<Error> for String {
    fn from(e: Error) -> Self {
        e.to_string()
    }
}

/// One context entry returned by [`load`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Entry {
    /// The entry's description.
    pub description: String,
    /// The entry's value.
    pub value: Value,
    /// Similarity of `description` to the query.
    pub score: f32,
}

/// `load(query)` (§2.1): the best-matching context entry, if any.
pub fn load(query: &str) -> Result<Option<Entry>, Error> {
    match host::load(query)? {
        None => Ok(None),
        Some(l) => Ok(Some(Entry {
            description: l.description,
            value: serde_json::from_str(&l.value)?,
            score: l.score,
        })),
    }
}

/// `store(description, value)` (§2.1): adds one output of this function.
pub fn store(description: &str, value: &Value) -> Result<(), Error> {
    Ok(host::store(description, &value.to_string())?)
}

/// `narrate(text)` (§2.1): adds a narration to the trace.
pub fn narrate(text: &str) -> Result<(), Error> {
    Ok(host::narrate(text)?)
}

/// The `do(description, payload)` primitive (§2.1; WIT `%do`, generated as [`host::do_`]):
/// calls another semantic function and returns its outputs. Named `call` because `do` is a
/// Rust keyword.
pub fn call(description: &str, payload: &Value) -> Result<Outputs, Error> {
    Ok(host::do_(description, &payload.to_string())?)
}

/// Exports a plain `fn() -> Result<(), String>` as the world's `run`.
///
/// Invoke it **once per crate**: it defines a private type and the component's exported
/// symbols, so a second invocation fails to compile (duplicate definitions).
///
/// ```ignore
/// pub fn run() -> Result<(), String> { Ok(()) }
/// arc_guest::export_function!(run);
/// ```
#[macro_export]
macro_rules! export_function {
    ($run:path) => {
        struct __ArcGuestRun;
        impl $crate::Guest for __ArcGuestRun {
            fn run() -> ::core::result::Result<(), ::std::string::String> {
                $run()
            }
        }
        $crate::export!(__ArcGuestRun);
    };
}

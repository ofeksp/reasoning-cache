//! `arc build` (D53): input files, the store path check, the host-build opt-in of a live build
//! (D58 b), then the client (the live gate refuses here), the toolchain check, then the store
//! key, then [`build_cache`] (paper §2.2.1, via the 06a driver, D46). So an argument, input,
//! environment, store-path, opt-in, client or toolchain error leaves no store directory and no
//! key file behind, and nothing is sent.
//!
//! The only paid path is [`LlmClient::live_from_env`] (the M2 guard, D48) passed into
//! [`build_cache`], whose D43 cap applies on top; `--replay` builds [`LlmClient::replay`] and
//! never reads `ARC_LIVE`. No flag changes either cap. After the build the client is ended
//! ([`LlmClient::finish`]), so an incomplete recording is reported. The first SIGINT or SIGTERM
//! drops the build future, so the driver's cleanup and the guest build's limits still run; a
//! second one exits at once (exit 130 either way).

use std::ffi::{OsStr, OsString};
use std::future::Future;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use arc_build::store::MANIFEST_FILE;
use arc_build::{
    BuildEnv, BuildError, BuildFailure, BuildOutcome, BuilderConfig, RootTexts, StoreKey,
    build_cache, display_safe,
};
use arc_embed::{EMBEDDING_DIM, Embedder, FakeEmbedder};
use arc_host::{FunctionBuildConfig, LlmPrimitivesConfig};
use arc_llm::{BudgetError, LlmClient, LlmError, MicroUsd, RoleConfigs, SetupError};
use sha2::{Digest as _, Sha256};

use crate::args::BuildArgs;
use crate::input::read_bounded;
use crate::note;

/// Printed (stderr) before every build (D53 e).
pub const EMBEDDER_NOTICE: &str = "note: until M5 the embedder is a fake (D33): B's reuse \
    search ranks the library by noise, and the loader re-embeds every description";

/// Why [`build_env`] failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BuildEnvError {
    /// The fake embedder could not be made (escaped text).
    #[error("embedder: {0}")]
    Embedder(String),
}

fn safe(e: &impl std::fmt::Display) -> String {
    display_safe(&e.to_string())
}

/// `e` and its sources, each escaped, joined by `: `.
fn safe_chain(e: &dyn std::error::Error) -> String {
    let mut text = display_safe(&e.to_string());
    let mut source = e.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&display_safe(&cause.to_string()));
        source = cause.source();
    }
    text
}

fn safe_path(path: &Path) -> String {
    display_safe(&path.display().to_string())
}

/// The base of the default store directory: the state dir `StoreKey::user` and the D18 ledger
/// use (`dirs::state_dir()`, else `dirs::data_dir()`).
pub(crate) fn state_base() -> Option<PathBuf> {
    dirs::state_dir().or_else(dirs::data_dir)
}

/// `<base>/reasoning-cache/caches/<first 16 lower hex of sha256(query)>` (D53 d): it depends only
/// on the query bytes.
pub(crate) fn default_store_dir(base: &Path, query: &str) -> PathBuf {
    let digest = hex::encode(Sha256::digest(query.as_bytes()));
    let name = digest.get(..16).unwrap_or(&digest);
    base.join("reasoning-cache").join("caches").join(name)
}

/// The store path must be UTF-8 without control characters (D53 d), both as given (made
/// absolute against the working directory) and as arc-host will see it after canonicalizing
/// (symlinks resolved): the guest build passes the canonical path to the compiler inside
/// `CARGO_ENCODED_RUSTFLAGS`, where U+001F separates arguments. A `..` component is refused,
/// since nothing after a missing component is resolved here.
///
/// The store must also not be the per-user signing key's directory (`<key_base>/reasoning-cache`,
/// as `StoreKey::user` and the D18 ledger use) or an ancestor of it (D58 c): compared after
/// canonicalizing both, by file identity where they exist and case-insensitively past that, so
/// a case variant may be refused falsely but never missed. `key_base` `None` (no state
/// directory) skips this check; the key step then fails as before.
pub(crate) fn check_store_path(store: &Path, key_base: Option<&Path>) -> Result<(), String> {
    if store.components().any(|c| c == Component::ParentDir) {
        return Err(format!(
            "store directory {}: the path has a `..` component; pass another --store DIR",
            safe_path(store)
        ));
    }
    let absolute = std::path::absolute(store)
        .map_err(|e| format!("store directory {}: {}", safe_path(store), safe(&e)))?;
    check_path_text(&absolute, "")?;
    let canonical = canonical_prefix(&absolute);
    if canonical != absolute {
        check_path_text(&canonical, " (resolved)")?;
    }
    if let Some(base) = key_base
        && holds_key_dir(&absolute, &base.join("reasoning-cache"))
    {
        return Err(format!(
            "store directory {}: it is or contains the directory of the per-user signing key, so \
             the store would contain the signing key; pass another --store DIR",
            safe_path(store)
        ));
    }
    Ok(())
}

/// Whether the store directory `store` (absolute) is `key_dir` or one of its ancestors. The
/// existing part of each is canonicalized; where the store's existing part is the same file
/// (device and inode) as `key_dir` or one of its existing ancestors, the store's missing
/// components must match `key_dir`'s next ones, compared ignoring case (a false refusal is
/// acceptable, a miss is not, D58 c). Existing components are compared by identity, so case,
/// Unicode normalization and firmlinks cannot hide them.
fn holds_key_dir(store: &Path, key_dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let Ok(key_dir) = std::path::absolute(key_dir) else {
        return false;
    };
    let (store_existing, store_rest) = split_existing(store);
    let Ok(store_meta) = store_existing.metadata() else {
        return false;
    };
    let key_dir = canonical_prefix(&key_dir);
    let key_parts: Vec<&OsStr> = key_dir.iter().collect();
    (1..=key_parts.len()).any(|n| {
        let ancestor: PathBuf = key_parts[..n].iter().collect();
        let same = ancestor
            .metadata()
            .is_ok_and(|m| (m.dev(), m.ino()) == (store_meta.dev(), store_meta.ino()));
        same && store_rest.len() <= key_parts.len() - n
            && store_rest
                .iter()
                .zip(&key_parts[n..])
                .all(|(a, b)| loose_eq(a, b))
    })
}

/// Path components equal ignoring case (ASCII case, or Unicode lowercase for other text; D58 c).
fn loose_eq(a: &OsStr, b: &OsStr) -> bool {
    match (a.to_str(), b.to_str()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase(),
        _ => a == b,
    }
}

fn check_path_text(path: &Path, what: &str) -> Result<(), String> {
    match path.to_str() {
        None => Err(format!(
            "store directory{what} {}: the path is not valid UTF-8",
            safe_path(path)
        )),
        Some(text) if text.chars().any(char::is_control) => Err(format!(
            "store directory{what} {}: the path contains a control character, which the guest \
             build cannot pass to the compiler; pass another --store DIR",
            safe_path(path)
        )),
        Some(_) => Ok(()),
    }
}

/// `absolute` canonicalized: the path itself if it exists, else its nearest existing ancestor
/// canonicalized and joined with the rest (the store directory is created later; the path has
/// no `..`, see [`check_store_path`]).
fn canonical_prefix(absolute: &Path) -> PathBuf {
    let (mut canonical, rest) = split_existing(absolute);
    canonical.extend(rest);
    canonical
}

/// `absolute`'s nearest existing ancestor (or itself), canonicalized, and the components
/// after it; `(absolute, [])` if nothing can be canonicalized. A dangling symlink on the way
/// is followed (its target joined to its canonical directory, `..` taken lexically), at most
/// 40 times, so a store or key directory behind one is compared where it would be created.
fn split_existing(absolute: &Path) -> (PathBuf, Vec<OsString>) {
    let mut path = absolute.to_path_buf();
    for _ in 0..40 {
        let mut existing = path.as_path();
        let mut rest: Vec<OsString> = Vec::new();
        let followed = loop {
            if let Ok(canonical) = existing.canonicalize() {
                rest.reverse();
                return (canonical, rest);
            }
            let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
                return (absolute.to_path_buf(), Vec::new());
            };
            if let (Ok(target), Ok(dir)) = (std::fs::read_link(existing), parent.canonicalize()) {
                let mut followed = dir;
                for part in target.components() {
                    match part {
                        Component::ParentDir => {
                            followed.pop();
                        }
                        Component::CurDir => {}
                        other => followed.push(other),
                    }
                }
                followed.extend(rest.iter().rev());
                break followed;
            }
            rest.push(name.to_owned());
            existing = parent;
        };
        path = followed;
    }
    (absolute.to_path_buf(), Vec::new())
}

/// The build environment `arc build` uses (D53 b, c, e): `client` serves B, J and T; with
/// `primitives` it also serves the dispatched functions' `lm`/`extract`/`smart-convert`
/// (metered by the build cap, D46 f); the embedder is a [`FakeEmbedder`] until M5 (D33). The
/// builder config is [`BuilderConfig::default`] (the D43 $10 cap).
///
/// # Errors
/// The fake embedder could not be made (never with its fixed dimension).
pub fn build_env(
    client: Arc<LlmClient>,
    function_build: FunctionBuildConfig,
    primitives: bool,
) -> Result<BuildEnv, BuildEnvError> {
    let embedder: Arc<dyn Embedder> =
        Arc::new(FakeEmbedder::new(EMBEDDING_DIM).map_err(|e| BuildEnvError::Embedder(safe(&e)))?);
    let mut env = BuildEnv::new(
        Arc::clone(&client),
        Arc::clone(&client),
        embedder,
        function_build,
    );
    env.primitives = primitives.then(|| (client, LlmPrimitivesConfig::default()));
    Ok(env)
}

/// The three texts, read with the builder's caps (D53 a).
pub(crate) struct Inputs {
    pub(crate) query: String,
    pub(crate) transcript: String,
    pub(crate) golden: String,
}

impl Inputs {
    /// Reads the input files and checks `--replay` names a directory.
    fn read(args: &BuildArgs) -> Result<Self, String> {
        let caps = BuilderConfig::default();
        let read = |flag: &str, path: &Path, cap: usize| {
            read_bounded(path, cap).map_err(|e| format!("{flag} {}: {e}", safe_path(path)))
        };
        let inputs = Self {
            query: read("--query", &args.query, caps.max_query_bytes)?,
            transcript: read("--transcript", &args.transcript, caps.max_transcript_bytes)?,
            golden: read("--golden", &args.golden, caps.max_text_bytes)?,
        };
        if let Some(dir) = &args.replay
            && !std::fs::metadata(dir).is_ok_and(|m| m.is_dir())
        {
            return Err(format!("--replay {}: not a directory", safe_path(dir)));
        }
        Ok(inputs)
    }
}

/// The message for a paid client that could not be built: the "how to run live" hint only when
/// the live gate or one of the variables it names is missing; any other setup error is printed
/// as itself, with its causes (D53 b).
pub(crate) fn live_setup_error(e: &LlmError) -> String {
    let gate = matches!(
        e,
        LlmError::Setup(SetupError::NotLive | SetupError::MissingKey)
            | LlmError::Budget(BudgetError::NoRunCap)
    );
    if gate {
        format!(
            "live runs need ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD (or pass --replay \
             DIR for a free replayed build): {}",
            safe_chain(e)
        )
    } else {
        format!("live client: {}", safe_chain(e))
    }
}

/// The live build's opt-in to compiling model-written Rust on this machine (D58 b).
const HOST_BUILD_ENV: &str = "ARC_ALLOW_HOST_BUILD";

/// Printed (stderr) before a live build that `ARC_ALLOW_HOST_BUILD=1` let through (D58 b).
pub(crate) const HOST_BUILD_WARNING: &str = "warning: ARC_ALLOW_HOST_BUILD=1: this live build \
    compiles model-written Rust on this machine, without the container build environment (M5)";

/// The host-build opt-in of a live build (D58 b), checked before the client: `1` lets it
/// through with [`HOST_BUILD_WARNING`], `0` or unset refuses, any other value is an error
/// (never read as either). A replayed build (`replay`) never reads the variable. A stopgap
/// until the M5 container build environment.
pub(crate) fn host_build_gate(
    replay: bool,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<&'static str>, String> {
    if replay {
        return Ok(None);
    }
    match lookup(HOST_BUILD_ENV).as_deref() {
        Some("1") => Ok(Some(HOST_BUILD_WARNING)),
        None | Some("0") => Err("a live build compiles model-written Rust on this machine, \
             without the container build environment (M5); set ARC_ALLOW_HOST_BUILD=1 to \
             accept that, or pass --replay DIR for a free replayed build"
            .to_owned()),
        Some(_) => Err(format!(
            "{HOST_BUILD_ENV} must be 0 or 1 (1 allows a live build on this machine; 0 or unset \
             refuses it)"
        )),
    }
}

/// The one client of the build (D53 b): replay with `--replay`, else the paid client, which
/// only the live gating can construct.
pub(crate) fn client(
    replay: Option<&Path>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Arc<LlmClient>, String> {
    let client = match replay {
        Some(dir) => {
            let roles = RoleConfigs::resolve(lookup)
                .map_err(|e| format!("model roles: {}", safe_chain(&e)))?;
            LlmClient::replay(roles, dir)
        }
        None => LlmClient::live_from_env(lookup).map_err(|e| live_setup_error(&e))?,
    };
    Ok(Arc::new(client))
}

/// A config whose toolchain cannot be used is refused before the build: otherwise B would be
/// paid for Phases 1–4 and a first candidate that can never compile (D53 b).
pub(crate) fn check_toolchain(function_build: &FunctionBuildConfig) -> Result<(), String> {
    function_build.toolchain().map(|_| ()).map_err(|e| {
        format!(
            "the guest toolchain cannot be used, so no function could be built (nothing was \
             sent): {}",
            safe_chain(e)
        )
    })
}

/// Why `arc build` failed, and its exit code: 1 for a setup or build failure, 130 after an
/// interrupt.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RunError {
    pub(crate) message: String,
    pub(crate) code: u8,
}

impl From<String> for RunError {
    fn from(message: String) -> Self {
        Self { message, code: 1 }
    }
}

impl From<&str> for RunError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// The exit code after SIGINT or SIGTERM, cleaned up or not.
pub(crate) const INTERRUPTED: u8 = 130;

/// Printed as soon as the first signal arrives.
pub(crate) const STOPPING: &str =
    "arc build: stopping: cleaning up the build; press Ctrl-C again to exit now";

/// `arc build` in the order of D53 (amended by D58 b): inputs, store path, host-build opt-in
/// (live only), client, toolchain, store key, build.
pub(crate) fn run(
    args: &BuildArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(), RunError> {
    let inputs = Inputs::read(args)?;
    let store_dir = match &args.store {
        Some(dir) => dir.clone(),
        None => default_store_dir(
            &state_base()
                .ok_or("no state or data directory for the default store; pass --store DIR")?,
            &inputs.query,
        ),
    };
    check_store_path(&store_dir, state_base().as_deref())?;
    if let Some(warning) = host_build_gate(args.replay.is_some(), lookup)? {
        note(warning);
    }
    let client = client(args.replay.as_deref(), lookup)?;
    let function_build = FunctionBuildConfig::new(&store_dir);
    check_toolchain(&function_build)?;
    let key = StoreKey::user().map_err(|e| format!("store key: {}", safe(&e)))?;
    let had_manifest = store_dir.join(MANIFEST_FILE).exists();
    let first_signal = watch_signals().map_err(|e| format!("signal handlers: {}", safe(&e)))?;
    // A multi-thread runtime: the driver refuses a current-thread one with primitives (D46 d).
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {}", safe(&e)))?;
    let mut stdout = io::stdout().lock();
    let outcome = runtime.block_on(async {
        let stop = async move {
            match first_signal.await {
                Ok(signal) => signal,
                // The signal thread is gone: nothing can stop the build any more.
                Err(_) => std::future::pending().await,
            }
        };
        let build = execute(
            args,
            &inputs,
            &store_dir,
            client,
            key,
            function_build,
            &mut stdout,
        );
        until_stopped(Box::pin(build), stop).await
    });
    // Dropping the runtime waits for its blocking tasks: a guest build still running after an
    // interrupt ends under its own timeout and watchdog, not orphaned (a second signal exits
    // at once instead, `watch_signals`).
    drop(runtime);
    match outcome {
        Ok(result) => result.map_err(RunError::from),
        Err(signal) => Err(interrupted(signal, &store_dir, had_manifest)),
    }
}

/// The error after an interrupt, once the runtime has drained: the save may have finished
/// even though the build future was dropped (D46 e), so the store is looked at.
pub(crate) fn interrupted(signal: &str, store_dir: &Path, had_manifest: bool) -> RunError {
    let message = if !had_manifest && store_dir.join(MANIFEST_FILE).exists() {
        format!(
            "interrupted ({signal}) after the cache was saved in {}",
            safe_path(store_dir)
        )
    } else {
        format!("interrupted ({signal}); the build was stopped and its new components removed")
    };
    RunError {
        message,
        code: INTERRUPTED,
    }
}

/// Installs the SIGINT and SIGTERM handlers on a thread of their own (with its own
/// current-thread runtime, so it keeps listening while the build's runtime drains or is blocked)
/// and returns a receiver that gets the first signal's name. The first signal prints
/// [`STOPPING`] at once; a second one exits the process with [`INTERRUPTED`] immediately,
/// skipping the remaining cleanup (like `kill`: the store's lock file and swept components may
/// be left behind).
pub(crate) fn watch_signals() -> io::Result<tokio::sync::oneshot::Receiver<&'static str>> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<io::Result<()>>();
    let (first_tx, first_rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("arc-signals".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            runtime.block_on(async move {
                use tokio::signal::unix::{SignalKind, signal};
                let (mut interrupt, mut terminate) = match (
                    signal(SignalKind::interrupt()),
                    signal(SignalKind::terminate()),
                ) {
                    (Ok(i), Ok(t)) => (i, t),
                    (Err(e), _) | (_, Err(e)) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                let next =
                    async |interrupt: &mut tokio::signal::unix::Signal,
                           terminate: &mut tokio::signal::unix::Signal| {
                        tokio::select! {
                            Some(()) = interrupt.recv() => "SIGINT",
                            Some(()) = terminate.recv() => "SIGTERM",
                            else => std::future::pending().await,
                        }
                    };
                let first = next(&mut interrupt, &mut terminate).await;
                note(STOPPING);
                let _ = first_tx.send(first);
                let second = next(&mut interrupt, &mut terminate).await;
                note(&format!(
                    "arc build: {second} again: exiting now without cleanup; the store's lock \
                     file and new components may be left behind, and a running guest build \
                     may keep going in the background, bounded by its CPU limit"
                ));
                std::process::exit(i32::from(INTERRUPTED));
            });
        })?;
    ready_rx
        .recv()
        .map_err(|_| io::Error::other("the signal thread ended"))??;
    Ok(first_rx)
}

/// `build`, unless `stop` completes first (checked first): then the build future is dropped
/// (the driver releases the store lock and removes the components it created, D46 e) and the
/// signal's name is returned.
pub(crate) async fn until_stopped(
    build: impl Future<Output = Result<(), String>>,
    stop: impl Future<Output = &'static str>,
) -> Result<Result<(), String>, &'static str> {
    tokio::select! {
        biased;
        signal = stop => Err(signal),
        result = build => Ok(result),
    }
}

/// Builds and prints: the outcome on `out`, or the failure as the error (D53 f). The client is
/// ended after the build, so a recording that could not be written is an error.
pub(crate) async fn execute(
    args: &BuildArgs,
    inputs: &Inputs,
    store_dir: &Path,
    client: Arc<LlmClient>,
    key: StoreKey,
    function_build: FunctionBuildConfig,
    out: &mut dyn Write,
) -> Result<(), String> {
    let env = build_env(Arc::clone(&client), function_build, args.primitives)
        .map_err(|e| e.to_string())?;
    note(EMBEDDER_NOTICE);
    note(&format!("building into {}", safe_path(store_dir)));
    let texts = RootTexts {
        query: &inputs.query,
        transcript: &inputs.transcript,
        golden: &inputs.golden,
    };
    let result = build_cache(texts, store_dir, key, &env).await;
    drop(env);
    let finished = finish(client).await;
    match result {
        Ok(outcome) => {
            let written = match write_outcome(&outcome, out) {
                // The reader went away (`arc build … | head`): nothing left to tell it.
                Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
                    Err(format!("writing the outcome failed: {}", safe(&e)))
                }
                _ => Ok(()),
            };
            finished
                .and(written)
                .map_err(|e| unfinished(Ok(&outcome.store_dir), &e))
        }
        Err(failure) => {
            let text = failure_text(&failure);
            Err(match finished {
                Ok(()) => text,
                Err(e) => unfinished(Err(&text), &e),
            })
        }
    }
}

/// Ends the run of the build's one client: every other handle was dropped with the build
/// environment. A free client ends with nothing to report.
pub(crate) async fn finish(client: Arc<LlmClient>) -> Result<(), String> {
    let client = Arc::try_unwrap(client).map_err(|_| {
        "internal error: the model client is still in use after the build, so the run could \
         not be ended (a recording may be incomplete)"
            .to_owned()
    })?;
    client
        .finish()
        .await
        .map(|_| ())
        .map_err(|e| finish_error(&e))
}

/// Why ending the run failed.
pub(crate) fn finish_error(e: &LlmError) -> String {
    match e {
        LlmError::Record { .. } => format!("the recording is incomplete: {}", safe_chain(e)),
        _ => format!("ending the run failed: {}", safe_chain(e)),
    }
}

/// The error when something failed after the build: `build` is the saved store, or the
/// build's own failure text.
pub(crate) fn unfinished(build: Result<&Path, &str>, error: &str) -> String {
    match build {
        Ok(store) => format!("the cache was saved in {}, but {error}", safe_path(store)),
        Err(failure) => format!("{failure}\nalso: {error}"),
    }
}

fn write_outcome(o: &BuildOutcome, out: &mut dyn Write) -> io::Result<()> {
    write_outcome_lines(
        &o.store_dir,
        &o.entry_keys,
        &o.functions,
        o.attempts,
        o.spent,
        out,
    )
}

/// The success lines (D53 f), every untrusted string escaped.
pub(crate) fn write_outcome_lines(
    store_dir: &Path,
    entry_keys: &[String],
    functions: &[String],
    attempts: u8,
    spent: MicroUsd,
    out: &mut dyn Write,
) -> io::Result<()> {
    writeln!(out, "cache built (paper §2.2.1)")?;
    writeln!(out, "store: {}", safe_path(store_dir))?;
    for key in entry_keys {
        writeln!(out, "entry key: {}", display_safe(key))?;
    }
    for description in functions {
        writeln!(out, "function: {}", display_safe(description))?;
    }
    writeln!(out, "attempts: {attempts}")?;
    writeln!(out, "spent: {spent} (bundled prices)")?;
    out.flush()
}

/// The failure (06a's escaping `Display`, never `Debug`, D46 g) and, for a refused store, how to
/// proceed (D53 d).
pub(crate) fn failure_text(failure: &BuildFailure) -> String {
    let hint = match &failure.error {
        BuildError::ManifestExists { dir } => format!(
            "\nto proceed, pass another --store DIR, or remove {} to rebuild it",
            safe_path(dir)
        ),
        BuildError::Locked { .. } => "\nanother build is using this store: wait for it to \
            finish, or pass another --store DIR"
            .to_owned(),
        BuildError::StoreDir(_) => "\npass another --store DIR (a directory you own that is not \
            group or world writable), or remove this one"
            .to_owned(),
        _ => String::new(),
    };
    format!("{failure}{hint}")
}

#[cfg(test)]
mod tests;

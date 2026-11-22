//! `arc build` (D53): input files, then the client (the live gate refuses here), then the store
//! key, then [`build_cache`] (paper §2.2.1, via the 06a driver, D46). So an argument, input or
//! client error leaves no store directory and no key file behind.
//!
//! The only paid path is [`LlmClient::live_from_env`] (the M2 guard, D48) passed into
//! [`build_cache`], whose D43 cap applies on top; `--replay` builds [`LlmClient::replay`] and
//! never reads `ARC_LIVE`. No flag changes either cap.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_build::{
    BuildEnv, BuildError, BuildFailure, BuildOutcome, BuilderConfig, RootTexts, StoreKey,
    build_cache, display_safe,
};
use arc_embed::{EMBEDDING_DIM, Embedder, FakeEmbedder};
use arc_host::{FunctionBuildConfig, LlmPrimitivesConfig};
use arc_llm::{LlmClient, RoleConfigs};
use sha2::{Digest as _, Sha256};

use crate::args::BuildArgs;
use crate::input::read_bounded;

/// Printed (stderr) before every build (D53 e).
pub const EMBEDDER_NOTICE: &str = "note: until M5 the embedder is a fake (D33): B's reuse \
    search ranks the library by noise, and the loader re-embeds every description";

fn safe(e: &impl std::fmt::Display) -> String {
    display_safe(&e.to_string())
}

fn safe_path(path: &Path) -> String {
    display_safe(&path.display().to_string())
}

/// The base of the default store directory: the state dir `StoreKey::user` and the D18 ledger
/// use (`dirs::state_dir()`, else `dirs::data_dir()`).
pub fn state_base() -> Option<PathBuf> {
    dirs::state_dir().or_else(dirs::data_dir)
}

/// `<base>/reasoning-cache/caches/<first 16 lower hex of sha256(query)>` (D53 d): it depends only
/// on the query bytes.
pub fn default_store_dir(base: &Path, query: &str) -> PathBuf {
    let digest = hex::encode(Sha256::digest(query.as_bytes()));
    let name = digest.get(..16).unwrap_or(&digest);
    base.join("reasoning-cache").join("caches").join(name)
}

/// The build environment `arc build` uses (D53 b, c, e): `client` serves B, J and T; with
/// `primitives` it also serves the dispatched functions' `lm`/`extract`/`smart-convert`
/// (metered by the build cap, D46 f); the embedder is a [`FakeEmbedder`] until M5 (D33).
///
/// # Errors
/// The fake embedder could not be made (never with its fixed dimension).
pub fn build_env(
    client: Arc<LlmClient>,
    function_build: FunctionBuildConfig,
    primitives: bool,
) -> Result<BuildEnv, String> {
    let embedder: Arc<dyn Embedder> =
        Arc::new(FakeEmbedder::new(EMBEDDING_DIM).map_err(|e| format!("embedder: {}", safe(&e)))?);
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

/// The one client of the build (D53 b): replay with `--replay`, else the paid client, which
/// only the live gating can construct.
pub(crate) fn client(
    replay: Option<&Path>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Arc<LlmClient>, String> {
    let client = match replay {
        Some(dir) => {
            let roles =
                RoleConfigs::resolve(lookup).map_err(|e| format!("model roles: {}", safe(&e)))?;
            LlmClient::replay(roles, dir)
        }
        None => LlmClient::live_from_env(lookup).map_err(|e| {
            format!(
                "live runs need ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD (or pass \
                 --replay DIR for a free replayed build): {}",
                safe(&e)
            )
        })?,
    };
    Ok(Arc::new(client))
}

/// `arc build` in the order of D53: inputs, client, store key, build.
pub(crate) fn run(args: &BuildArgs, lookup: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
    let inputs = Inputs::read(args)?;
    let store_dir = match &args.store {
        Some(dir) => dir.clone(),
        None => default_store_dir(
            &state_base()
                .ok_or("no state or data directory for the default store; pass --store DIR")?,
            &inputs.query,
        ),
    };
    let client = client(args.replay.as_deref(), lookup)?;
    let key = StoreKey::user().map_err(|e| format!("store key: {}", safe(&e)))?;
    // A multi-thread runtime: the driver refuses a current-thread one with primitives (D46 d).
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {}", safe(&e)))?;
    let function_build = FunctionBuildConfig::new(&store_dir);
    let mut stdout = std::io::stdout().lock();
    runtime.block_on(execute(
        args,
        &inputs,
        &store_dir,
        client,
        key,
        function_build,
        &mut stdout,
    ))
}

/// Builds and prints: the outcome on `out`, or the failure as the error (D53 f).
#[allow(clippy::print_stderr, reason = "the D53 e notice goes to stderr")]
pub(crate) async fn execute(
    args: &BuildArgs,
    inputs: &Inputs,
    store_dir: &Path,
    client: Arc<LlmClient>,
    key: StoreKey,
    function_build: FunctionBuildConfig,
    out: &mut dyn Write,
) -> Result<(), String> {
    let env = build_env(client, function_build, args.primitives)?;
    eprintln!("{EMBEDDER_NOTICE}");
    eprintln!("building into {}", safe_path(store_dir));
    let texts = RootTexts {
        query: &inputs.query,
        transcript: &inputs.transcript,
        golden: &inputs.golden,
    };
    match build_cache(texts, store_dir, key, &env).await {
        Ok(outcome) => {
            write_outcome(&outcome, out).map_err(|e| format!("writing the outcome: {}", safe(&e)))
        }
        Err(failure) => Err(failure_text(&failure)),
    }
}

/// The success lines (D53 f), every untrusted string escaped.
fn write_outcome(o: &BuildOutcome, out: &mut dyn Write) -> std::io::Result<()> {
    writeln!(out, "cache built (paper §2.2.1)")?;
    writeln!(out, "store: {}", safe_path(&o.store_dir))?;
    for key in &o.entry_keys {
        writeln!(out, "entry key: {}", display_safe(key))?;
    }
    for description in &o.functions {
        writeln!(out, "function: {}", display_safe(description))?;
    }
    writeln!(out, "attempts: {}", o.attempts)?;
    writeln!(out, "spent: {} (bundled prices)", o.spent)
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

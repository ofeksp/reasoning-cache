//! The embedder of `arc build` (D63; paper §3.4 EmbeddingGemma, used by §2.1 `do`/`load`,
//! §2.2.1 Phase 5's reuse search and §2.2.2 IS1's entry points).
//!
//! - `--embedder gemma`: EmbeddingGemma v1 from the local weights in `ARC_GEMMA_DIR` (else
//!   `models/embeddinggemma-300m` in the working directory), checked against the pins compiled
//!   into `arc-embed` (`GemmaConfig::pinned`); nothing at run time can add or change a pin, and
//!   nothing is downloaded. With `--record-embeddings DIR` every vector is recorded there.
//! - `--embedder recorded`: the real vectors recorded in `<replay DIR>/embeddings/`
//!   ([`RecordedEmbedder`]), so a replayed build needs no weights.
//!
//! There is no fake and no fallback: a setup failure stops the run before anything is sent.
//! The real model is compiled in only with the default `gemma` feature, and never on aarch64
//! Linux, where candle's `gemm-f16` does not compile (D63 h; `Cargo.toml` gates the dependency
//! the same way).

use std::path::PathBuf;
use std::sync::Arc;

use arc_build::display_safe;
use arc_embed::{EmbedError, Embedder, EmbeddingProfile, RecordError, RecordedEmbedder};

use crate::args::{BuildArgs, EmbedderSource};
use crate::build::{safe_chain, safe_path};

/// The weight directory's variable (the name `scripts/fetch-model.sh` and the real-weight tests
/// use, D63 b, i).
pub(crate) const GEMMA_DIR_ENV: &str = "ARC_GEMMA_DIR";

/// The weight directory when [`GEMMA_DIR_ENV`] is unset, relative to the working directory.
pub(crate) const DEFAULT_GEMMA_DIR: &str = "models/embeddinggemma-300m";

/// The records directory inside a replay directory (D63 e).
pub(crate) const EMBEDDINGS_DIR: &str = "embeddings";

/// The embedder of a run and the stderr line that names it (D63 d).
pub(crate) struct Selected {
    pub(crate) embedder: Arc<dyn Embedder>,
    pub(crate) line: String,
}

/// Sets up the run's embedder: [`setup`] in `arc build`; tests inject one (a fake that loads,
/// a slow loader).
pub(crate) type Setup<'a> =
    &'a dyn Fn(&BuildArgs, &dyn Fn(&str) -> Option<String>) -> Result<Selected, String>;

/// The embedder `args` select (D63 a, g). Errors are escaped messages; the caller exits 1.
pub(crate) fn setup(
    args: &BuildArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Selected, String> {
    match args.embedder {
        EmbedderSource::Recorded => recorded(args),
        EmbedderSource::Gemma => {
            let (dir, shown) = gemma_dir(lookup)?;
            real::gemma(args, &dir, &shown)
        }
    }
}

/// An embedder setup error, escaped. A path is escaped (and cut, D46 g) on its own, so a long
/// path never cuts the profile ids or the problem that follow it (B6 names both ids).
pub(crate) fn embed_error(e: &EmbedError) -> String {
    match e {
        EmbedError::Record(RecordError::ProfileMismatch {
            file,
            expected,
            found,
        }) => format!(
            "{} is of embedding profile {}, this embedder's is {}",
            display_safe(file),
            display_safe(found),
            display_safe(expected)
        ),
        EmbedError::Record(RecordError::Directory { dir, problem }) => format!(
            "embeddings directory {}: {}",
            display_safe(dir),
            safe_chain(problem)
        ),
        EmbedError::Record(
            RecordError::File { file, .. }
            | RecordError::Invalid { file, .. }
            | RecordError::Write { file, .. },
        ) => {
            // The problem without the file: `Display` puts the file first.
            let whole = e.to_string();
            let quoted = format!("{file:?}");
            let rest = whole.strip_prefix(&quoted).unwrap_or(&whole);
            format!("{}{}", display_safe(file), display_safe(rest))
        }
        _ => safe_chain(e),
    }
}

/// `--embedder recorded`: `<replay DIR>/embeddings/` under the pinned profile of the dimension.
fn recorded(args: &BuildArgs) -> Result<Selected, String> {
    let replay = args
        .replay
        .as_deref()
        .ok_or("--embedder recorded needs --replay DIR")?;
    let profile = EmbeddingProfile::pinned_gemma(args.embedding_dim)
        .map_err(|e| format!("embedding profile: {}", safe_chain(&e)))?;
    let dir = replay.join(EMBEDDINGS_DIR);
    let embedder = RecordedEmbedder::open(&dir, &profile).map_err(|e| {
        format!(
            "--embedder recorded: {}; a replayed build reads the real vectors recorded next to \
             its fixtures (record them with --embedder gemma --record-embeddings DIR)",
            embed_error(&e)
        )
    })?;
    let line = format!(
        "embedder: recorded vectors from {} (profile {}, dim {})",
        safe_path(&dir),
        profile.id().short(),
        args.embedding_dim
    );
    Ok(Selected {
        embedder: Arc::new(embedder),
        line,
    })
}

/// The weight directory (D63 b, i): `ARC_GEMMA_DIR` (empty is an error, not "unset"), else
/// [`DEFAULT_GEMMA_DIR`]; and how messages show it: joined to the working directory, escaped,
/// not canonicalised. A non-UTF-8 value never gets here (the environment check refuses it).
pub(crate) fn gemma_dir(
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(PathBuf, String), String> {
    let dir = match lookup(GEMMA_DIR_ENV) {
        Some(value) if value.is_empty() => {
            return Err(format!(
                "{GEMMA_DIR_ENV} is set but empty: point it at the EmbeddingGemma weights, or \
                 unset it to use {DEFAULT_GEMMA_DIR}; nothing was sent"
            ));
        }
        Some(value) => PathBuf::from(value),
        None => PathBuf::from(DEFAULT_GEMMA_DIR),
    };
    let shown = std::env::current_dir().map_or_else(|_| dir.clone(), |cwd| cwd.join(&dir));
    Ok((dir, safe_path(&shown)))
}

/// The real embedder (D63 b, f).
#[cfg(all(
    feature = "gemma",
    not(all(target_arch = "aarch64", target_os = "linux"))
))]
mod real {
    use std::path::Path;
    use std::sync::Arc;

    use arc_build::display_safe;
    use arc_embed::{Embedder, GemmaConfig, GemmaEmbedder, MODEL_ID, RecordingEmbedder};

    use super::{DEFAULT_GEMMA_DIR, GEMMA_DIR_ENV, Selected};
    use crate::args::BuildArgs;
    use crate::build::{safe_chain, safe_path};

    /// `--embedder gemma`: loads the pinned weights from `dir` (shown as `shown`), then wraps
    /// them in a recorder with `--record-embeddings`.
    pub(super) fn gemma(args: &BuildArgs, dir: &Path, shown: &str) -> Result<Selected, String> {
        // Only the compiled-in pins (D63 b): never `with_checksum_file` or `with_sha256`.
        let config = GemmaConfig::pinned()
            .and_then(|c| c.with_dim(args.embedding_dim))
            .map_err(|e| format!("embedder config: {}", safe_chain(&e)))?;
        let start = std::time::Instant::now();
        let model = GemmaEmbedder::from_dir(dir, config).map_err(|e| {
            format!(
                "--embedder gemma: the EmbeddingGemma weights in {shown} cannot be used: {}; \
                 fetch them with scripts/fetch-model.sh or point {GEMMA_DIR_ENV} at them (default \
                 {DEFAULT_GEMMA_DIR} in the working directory); a replayed build can use \
                 --embedder recorded instead; nothing was sent",
                safe_chain(&e)
            )
        })?;
        let elapsed = start.elapsed();
        let profile = model.profile();
        let (embedder, recording): (Arc<dyn Embedder>, String) = match &args.record_embeddings {
            None => (Arc::new(model), String::new()),
            Some(records) => {
                create_records_dir(records)?;
                let recorder = RecordingEmbedder::gemma(&model, records).map_err(|e| {
                    format!(
                        "--record-embeddings {}: {}",
                        safe_path(records),
                        super::embed_error(&e)
                    )
                })?;
                (
                    Arc::new(recorder),
                    format!(", recording into {}", safe_path(records)),
                )
            }
        };
        let line = format!(
            "embedder: gemma {MODEL_ID} (profile {}, dim {}) from {shown}, loaded in {:.2} \
             s{recording}",
            profile.id().short(),
            args.embedding_dim,
            elapsed.as_secs_f64()
        );
        Ok(Selected { embedder, line })
    }

    /// Creates the `--record-embeddings` directory (and its parents, `0700`) if nothing is at
    /// its path; the recorder then refuses a symlink or a non-directory (D63 f).
    fn create_records_dir(dir: &Path) -> Result<(), String> {
        use std::os::unix::fs::DirBuilderExt as _;
        if std::fs::symlink_metadata(dir).is_ok() {
            return Ok(());
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| {
                format!(
                    "--record-embeddings {}: cannot create it: {}",
                    safe_path(dir),
                    display_safe(&e.to_string())
                )
            })
    }
}

/// A binary without the real embedder (D63 h).
#[cfg(not(all(
    feature = "gemma",
    not(all(target_arch = "aarch64", target_os = "linux"))
)))]
mod real {
    use std::path::Path;

    use super::Selected;
    use crate::args::BuildArgs;

    /// `--embedder gemma` is refused, naming the feature (and, on aarch64 Linux, why).
    pub(super) fn gemma(_args: &BuildArgs, _dir: &Path, _shown: &str) -> Result<Selected, String> {
        let why = if cfg!(all(target_arch = "aarch64", target_os = "linux")) {
            "on aarch64 Linux the real embedder is left out even with the `gemma` feature, \
             because candle's gemm-f16 does not compile there"
        } else {
            "it was built without the `gemma` feature (--no-default-features)"
        };
        Err(format!(
            "--embedder gemma: this arc has no real embedder: {why}; every live build needs it. \
             A replayed build can use --embedder recorded; nothing was sent"
        ))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::path::Path;

    use super::*;

    fn args(source: EmbedderSource, replay: Option<&Path>) -> BuildArgs {
        BuildArgs {
            query: "q".into(),
            transcript: "t".into(),
            golden: "g".into(),
            store: None,
            replay: replay.map(Path::to_path_buf),
            primitives: false,
            embedder: source,
            embedding_dim: 768,
            record_embeddings: None,
        }
    }

    fn err(result: Result<Selected, String>) -> String {
        match result {
            Ok(selected) => panic!("unexpected success: {}", selected.line),
            Err(e) => e,
        }
    }

    /// D63 i: an empty `ARC_GEMMA_DIR` is an error, not "unset"; a relative value and the
    /// default are shown joined to the working directory, escaped, not canonicalised.
    #[test]
    fn the_weight_directory_rules() {
        let e = gemma_dir(&|k| (k == GEMMA_DIR_ENV).then(String::new)).unwrap_err();
        assert!(e.contains("ARC_GEMMA_DIR is set but empty"), "{e}");
        let e = err(setup(&args(EmbedderSource::Gemma, None), &|k| {
            (k == GEMMA_DIR_ENV).then(String::new)
        }));
        assert!(e.contains("ARC_GEMMA_DIR is set but empty"), "{e}");
        let cwd = std::env::current_dir().unwrap();
        let (dir, shown) = gemma_dir(&|_| None).unwrap();
        assert_eq!(dir, Path::new(DEFAULT_GEMMA_DIR));
        assert_eq!(shown, cwd.join(DEFAULT_GEMMA_DIR).display().to_string());
        let (dir, shown) = gemma_dir(&|_| Some("w/../x\u{1b}".to_owned())).unwrap();
        assert_eq!(dir, Path::new("w/../x\u{1b}"));
        assert_eq!(
            shown,
            format!("{}/w/../x\\u{{1b}}", cwd.display()),
            "joined, escaped, `..` kept"
        );
        let (_, shown) = gemma_dir(&|_| Some("/abs/w".to_owned())).unwrap();
        assert_eq!(shown, "/abs/w");
    }

    /// `recorded` opens `<replay>/embeddings` under the pinned profile and names it.
    #[test]
    fn recorded_reads_the_embeddings_directory_of_the_replay() {
        let dir = tempfile::tempdir().unwrap();
        let e = err(setup(
            &args(EmbedderSource::Recorded, Some(dir.path())),
            &|_| None,
        ));
        assert!(e.contains("embeddings") && e.contains("missing"), "{e}");
        std::fs::create_dir(dir.path().join(EMBEDDINGS_DIR)).unwrap();
        let selected = setup(&args(EmbedderSource::Recorded, Some(dir.path())), &|_| None).unwrap();
        let id = EmbeddingProfile::pinned_gemma(768).unwrap().id();
        assert!(selected.line.contains(id.short()), "{}", selected.line);
        assert!(
            selected.line.starts_with("embedder: recorded"),
            "{}",
            selected.line
        );
        assert_eq!(selected.embedder.dim(), 768);
    }

    /// D63 h, B7: a binary without the real embedder refuses `gemma`, naming the feature.
    #[cfg(not(all(
        feature = "gemma",
        not(all(target_arch = "aarch64", target_os = "linux"))
    )))]
    #[test]
    fn b7_without_gemma_the_real_embedder_is_refused() {
        let e = err(setup(&args(EmbedderSource::Gemma, None), &|_| None));
        assert!(e.contains("`gemma` feature"), "{e}");
    }
}

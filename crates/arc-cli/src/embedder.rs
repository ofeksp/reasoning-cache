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

use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_build::{EmbedderIdentity, display_safe};
use arc_embed::{
    EmbedError, Embedder, EmbeddingProfile, PROFILE_MARKER, RecordError, RecordedEmbedder,
};

use crate::args::{BuildArgs, EmbedderSource};
use crate::build::{canonical_prefix, safe_chain, safe_path};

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
    /// Its identity, recorded in the manifest (D67 b): the profile the line names.
    pub(crate) identity: EmbedderIdentity,
    pub(crate) line: String,
}

/// The flags that select an embedder (D63 a): `arc build`'s, `arc calibrate`'s and
/// `arc serve`'s (M5/08g G1; it records only with `--record-fixtures`, M5/10b2 B7).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Choice<'a> {
    /// `--embedder`, resolved.
    pub(crate) source: EmbedderSource,
    /// `--replay DIR`.
    pub(crate) replay: Option<&'a Path>,
    /// `--embedding-dim`.
    pub(crate) dim: usize,
    /// `--record-embeddings DIR` (`arc build`, `arc calibrate`, and `arc serve` with
    /// `--record-fixtures`).
    pub(crate) record: Option<&'a Path>,
}

impl<'a> From<&'a BuildArgs> for Choice<'a> {
    fn from(args: &'a BuildArgs) -> Self {
        Self {
            source: args.embedder,
            replay: args.replay.as_deref(),
            dim: args.embedding_dim,
            record: args.record_embeddings.as_deref(),
        }
    }
}

/// Sets up the run's embedder for a build into the store directory: [`setup`] in `arc build`;
/// tests inject one (a fake that loads, a slow loader).
pub(crate) type Setup<'a> =
    &'a dyn Fn(&BuildArgs, &Path, &dyn Fn(&str) -> Option<String>) -> Result<Selected, String>;

/// Sets up `arc serve`'s embedder for the store `store_dir` (M5/08g G1, D63): [`setup_serve`];
/// tests inject one.
pub(crate) type ServeSetup<'a> =
    &'a dyn Fn(&Choice<'_>, &Path, &dyn Fn(&str) -> Option<String>) -> Result<Selected, String>;

/// The embedder `args` select (D63 a, g) for a build into `store_dir`. Errors are escaped
/// messages; the caller adds that nothing was sent and exits 1.
pub(crate) fn setup(
    args: &BuildArgs,
    store_dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Selected, String> {
    select(&Choice::from(args), Some(store_dir), lookup)
}

/// The embedder of `arc serve` on the store `store_dir` (D63 as for `arc build`; recording
/// only with `--record-embeddings`, which the parser accepts only with `--record-fixtures`,
/// M5/10b2 B7, checked against the weights and the store as a build's).
pub(crate) fn setup_serve(
    choice: &Choice<'_>,
    store_dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Selected, String> {
    select(choice, Some(store_dir), lookup)
}

/// Sets up `arc calibrate`'s embedder (M5/10b2 B6): [`setup_calibrate`]; tests inject one.
pub(crate) type CalibrateSetup<'a> =
    &'a dyn Fn(&Choice<'_>, &Path, &dyn Fn(&str) -> Option<String>) -> Result<Selected, String>;

/// The embedder of `arc calibrate` on the store `store_dir` (D63 as for `arc build`, recording
/// included: `--record-embeddings` is checked against the weights and the store as a build's).
pub(crate) fn setup_calibrate(
    choice: &Choice<'_>,
    store_dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Selected, String> {
    select(choice, Some(store_dir), lookup)
}

/// [`setup`]'s rule; `store_dir` is checked against `--record-embeddings` when recording.
fn select(
    choice: &Choice<'_>,
    store_dir: Option<&Path>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Selected, String> {
    match choice.source {
        EmbedderSource::Recorded => recorded(choice),
        EmbedderSource::Gemma => {
            let (dir, shown) = gemma_dir(lookup)?;
            if let (Some(records), Some(store_dir)) = (choice.record, store_dir) {
                check_records_location(records, &dir, store_dir)?;
            }
            real::gemma(choice, &dir, &shown)
        }
    }
}

/// A `--record-embeddings` directory must not be the weight directory or inside it (the loader
/// refuses unknown files there, and records must not mix with what they are computed from),
/// nor inside the store directory (Codex r1 M2). Compared after resolving symlinks of the parts
/// that exist, before anything is created.
pub(crate) fn check_records_location(
    records: &Path,
    weights: &Path,
    store: &Path,
) -> Result<(), String> {
    // An empty path is not a directory, and a `..` component would make the comparison below
    // lexical rather than the kernel's (as `check_store_path` refuses it for the store).
    if records.as_os_str().is_empty() {
        return Err("--record-embeddings: the directory is empty; name a directory".to_owned());
    }
    if records
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(format!(
            "--record-embeddings {}: the path has a `..` component; name the directory without it",
            safe_path(records)
        ));
    }
    let resolve =
        |p: &Path| canonical_prefix(&std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
    let (r, w, s) = (resolve(records), resolve(weights), resolve(store));
    let why = if r.starts_with(&w) {
        "is or is inside the weight directory"
    } else if r.starts_with(&s) {
        "is or is inside the store directory"
    } else {
        return Ok(());
    };
    Err(format!(
        "--record-embeddings {}: {why}; record into a directory of its own",
        safe_path(records)
    ))
}

/// An embedder setup error, escaped. Built from each record error's fields, every path and
/// message escaped (and cut, D46 g) on its own, so a long path never cuts the profile ids or
/// the problem that follow it (B6 names both ids).
pub(crate) fn embed_error(e: &EmbedError) -> String {
    let EmbedError::Record(record) = e else {
        return safe_chain(e);
    };
    let s = |text: &str| display_safe(text);
    match record {
        RecordError::Directory { dir, problem } => {
            format!(
                "embeddings directory {}: {}",
                s(dir),
                s(&problem.to_string())
            )
        }
        RecordError::ProfileMismatch {
            file,
            expected,
            found,
        } => format!(
            "{} is of embedding profile {}, this embedder's is {}",
            s(file),
            s(found),
            s(expected)
        ),
        RecordError::File { file, problem } => format!("{}: {}", s(file), s(&problem.to_string())),
        RecordError::Invalid { file, problem } => {
            format!("{} is invalid: {}", s(file), s(&problem.to_string()))
        }
        RecordError::Oversize { file, size, max } => format!(
            "record {} would be {size} bytes, over the cap of {max}",
            s(file)
        ),
        RecordError::UnsupportedFileSystem { dir } => format!(
            "embeddings directory {}: the file system cannot publish without replacing (no \
             RENAME_NOREPLACE); record on a local file system",
            s(dir)
        ),
        RecordError::UnboundRecords { dir } => format!(
            "embeddings directory {} holds records but no {PROFILE_MARKER:?} marker; record \
             into an empty directory",
            s(dir)
        ),
        RecordError::NotEmpty { dir } => format!(
            "embeddings directory {} already holds a profile marker or records; a live build \
             records only into a directory without them",
            s(dir)
        ),
        RecordError::Write { file, message } => {
            format!("cannot write {}: {}", s(file), s(message))
        }
        _ => safe_chain(e),
    }
}

/// `--embedder recorded`: `<replay DIR>/embeddings/` under the pinned profile of the dimension.
fn recorded(args: &Choice<'_>) -> Result<Selected, String> {
    let replay = args
        .replay
        .ok_or("--embedder recorded needs --replay DIR")?;
    let profile = EmbeddingProfile::pinned_gemma(args.dim)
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
        args.dim
    );
    Ok(Selected {
        embedder: Arc::new(embedder),
        identity: EmbedderIdentity::of(&profile),
        line,
    })
}

/// Whether a recording run reuses existing records (D63 f amended): only a replayed (free)
/// build does; a live (paid) build's recorder is write-only, so nothing in the directory can
/// steer it.
#[cfg_attr(
    not(all(
        feature = "gemma",
        not(all(target_arch = "aarch64", target_os = "linux"))
    )),
    allow(
        dead_code,
        reason = "only the real embedder records; its unit test runs in every build"
    )
)]
pub(crate) fn recording_reuses_records(args: &Choice<'_>) -> bool {
    args.replay.is_some()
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
                 unset it to use {DEFAULT_GEMMA_DIR}"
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

    use super::{Choice, DEFAULT_GEMMA_DIR, GEMMA_DIR_ENV, Selected};
    use crate::build::{safe_chain, safe_path};

    /// `--embedder gemma`: loads the pinned weights from `dir` (shown as `shown`), then wraps
    /// them in a recorder with `--record-embeddings`.
    pub(super) fn gemma(args: &Choice<'_>, dir: &Path, shown: &str) -> Result<Selected, String> {
        // Only the compiled-in pins (D63 b): never `with_checksum_file` or `with_sha256`.
        let config = GemmaConfig::pinned()
            .and_then(|c| c.with_dim(args.dim))
            .map_err(|e| format!("embedder config: {}", safe_chain(&e)))?;
        let start = std::time::Instant::now();
        let model = GemmaEmbedder::from_dir(dir, config).map_err(|e| {
            format!(
                "--embedder gemma: the EmbeddingGemma weights in {shown} cannot be used: {}; \
                 fetch them with scripts/fetch-model.sh or point {GEMMA_DIR_ENV} at them (default \
                 {DEFAULT_GEMMA_DIR} in the working directory); a replayed build can use \
                 --embedder recorded instead",
                safe_chain(&e)
            )
        })?;
        let elapsed = start.elapsed();
        let profile = model.profile();
        let (embedder, recording): (Arc<dyn Embedder>, String) = match args.record {
            None => (Arc::new(model), String::new()),
            Some(records) => {
                create_records_dir(records)?;
                let recorder = if super::recording_reuses_records(args) {
                    RecordingEmbedder::gemma(&model, records)
                } else {
                    RecordingEmbedder::gemma_write_only(&model, records)
                };
                let recorder = recorder.map_err(|e| {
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
            args.dim,
            elapsed.as_secs_f64()
        );
        let identity = arc_build::EmbedderIdentity::of(&profile);
        Ok(Selected {
            embedder,
            identity,
            line,
        })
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

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used)]

        use std::os::unix::fs::PermissionsExt as _;

        use super::*;

        /// Tests m3: a missing records directory is created with its missing parents, each
        /// `0700`; an existing entry (here a file) is left as it is for the recorder to refuse.
        #[test]
        fn the_records_directory_is_created_private() {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("a/b/records");
            create_records_dir(&dir).unwrap();
            for d in [tmp.path().join("a"), tmp.path().join("a/b"), dir.clone()] {
                let mode = std::fs::metadata(&d).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o700, "{}", d.display());
            }
            create_records_dir(&dir).unwrap();
            let file = tmp.path().join("file");
            std::fs::write(&file, b"x").unwrap();
            create_records_dir(&file).unwrap();
            assert!(file.is_file());
        }
    }
}

/// A binary without the real embedder (D63 h).
#[cfg(not(all(
    feature = "gemma",
    not(all(target_arch = "aarch64", target_os = "linux"))
)))]
mod real {
    use std::path::Path;

    use super::{Choice, Selected};

    /// `--embedder gemma` is refused, naming the feature (and, on aarch64 Linux, why).
    pub(super) fn gemma(_args: &Choice<'_>, _dir: &Path, _shown: &str) -> Result<Selected, String> {
        let why = if cfg!(all(target_arch = "aarch64", target_os = "linux")) {
            "on aarch64 Linux the real embedder is left out even with the `gemma` feature, \
             because candle's gemm-f16 does not compile there"
        } else {
            "it was built without the `gemma` feature (--no-default-features)"
        };
        Err(format!(
            "--embedder gemma: this arc has no real embedder: {why}; every live build needs it. \
             A replayed build can use --embedder recorded"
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
            trace: None,
            source_model: None,
            print_tests: false,
            judge_committee: 1,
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
        let e = err(setup(
            &args(EmbedderSource::Gemma, None),
            Path::new("s"),
            &|k| (k == GEMMA_DIR_ENV).then(String::new),
        ));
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
            Path::new("s"),
            &|_| None,
        ));
        assert!(e.contains("embeddings") && e.contains("missing"), "{e}");
        std::fs::create_dir(dir.path().join(EMBEDDINGS_DIR)).unwrap();
        let selected = setup(
            &args(EmbedderSource::Recorded, Some(dir.path())),
            Path::new("s"),
            &|_| None,
        )
        .unwrap();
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
        let e = err(setup(
            &args(EmbedderSource::Gemma, None),
            Path::new("s"),
            &|_| None,
        ));
        assert!(e.contains("`gemma` feature"), "{e}");
    }

    /// Codex r1 M2: a recording directory equal to or inside the weight directory, or inside
    /// the store, is refused (symlinks of existing parts resolved); a sibling is accepted.
    #[test]
    fn the_records_directory_is_kept_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let (w, s) = (tmp.path().join("weights"), tmp.path().join("store"));
        std::fs::create_dir(&w).unwrap();
        let link = tmp.path().join("link-to-weights");
        std::os::unix::fs::symlink(&w, &link).unwrap();
        for (records, why) in [
            (w.clone(), "inside the weight directory"),
            (w.join("rec"), "inside the weight directory"),
            (link.join("rec"), "inside the weight directory"),
            (s.clone(), "inside the store directory"),
            (s.join("a/rec"), "inside the store directory"),
        ] {
            let e = check_records_location(&records, &w, &s).unwrap_err();
            assert!(e.contains(why), "{}: {e}", records.display());
        }
        check_records_location(&tmp.path().join("rec"), &w, &s).unwrap();
        // The weights `w2` share a name prefix, not a directory.
        check_records_location(&tmp.path().join("weights2"), &w, &s).unwrap();
    }

    /// Tests r2 major, rust/security r2 m1: a `..` component cannot route the records into
    /// the weights or the store past the location check (the kernel would follow a symlink
    /// before the `..`, a lexical comparison would not): any `..` is refused, for both targets.
    #[test]
    fn rt_dotdot_does_not_bypass_the_location_check() {
        let tmp = tempfile::tempdir().unwrap();
        let (w, s) = (tmp.path().join("weights"), tmp.path().join("store"));
        for d in [&w, &s] {
            std::fs::create_dir(d).unwrap();
        }
        // `hop` is a symlink into a deeper directory, so `hop/..` is not what it looks like.
        let deep = w.join("a");
        std::fs::create_dir(&deep).unwrap();
        let hop = tmp.path().join("hop");
        std::os::unix::fs::symlink(&deep, &hop).unwrap();
        for records in [
            hop.join("../rec"),
            tmp.path().join("other/../weights/rec"),
            tmp.path().join("other/../store/rec"),
            s.join("x/../rec"),
        ] {
            let e = check_records_location(&records, &w, &s).unwrap_err();
            assert!(
                e.contains("has a `..` component"),
                "{}: {e}",
                records.display()
            );
        }
    }

    /// Rust r2 m2: an empty `--record-embeddings` is refused, never the working directory.
    #[test]
    fn an_empty_records_directory_is_refused() {
        let e = check_records_location(Path::new(""), Path::new("w"), Path::new("s")).unwrap_err();
        assert!(e.contains("the directory is empty"), "{e}");
    }

    /// D63 f amended: only a replayed build's recorder reuses records; a live one is
    /// write-only.
    #[test]
    fn only_a_replayed_recording_reuses_records() {
        let mut a = args(EmbedderSource::Gemma, None);
        assert!(!recording_reuses_records(&Choice::from(&a)));
        a.replay = Some("r".into());
        assert!(recording_reuses_records(&Choice::from(&a)));
    }

    /// Rust r1 minor, tests m1: each record error is printed from its own fields, every path
    /// escaped on its own: a long path does not cut what follows it, and nothing is garbled.
    #[test]
    fn each_record_error_is_printed_from_its_fields() {
        let long = format!("/{}/x\u{1b}", "d".repeat(300));
        let id = |c: char| c.to_string().repeat(64);
        let cases: Vec<(RecordError, &str)> = vec![
            (
                RecordError::Directory {
                    dir: long.clone(),
                    problem: arc_embed::DirProblem::Symlink,
                },
                ": is a symlink",
            ),
            (
                RecordError::UnsupportedProfile(id('a')),
                "cannot be recorded (unsupported dimension or batch limit)",
            ),
            (
                RecordError::Missing {
                    key: id('b'),
                    text_bytes: 7,
                },
                "(for a text of 7 bytes)",
            ),
            (
                RecordError::ProfileMismatch {
                    file: long.clone(),
                    expected: id('c'),
                    found: id('d'),
                },
                "",
            ),
            (
                RecordError::File {
                    file: long.clone(),
                    problem: arc_embed::ModelFileProblem::Symlink,
                },
                ": is a symlink",
            ),
            (
                RecordError::Invalid {
                    file: long.clone(),
                    problem: arc_embed::RecordProblem::Hex,
                },
                " is invalid: vector is not hex",
            ),
            (
                RecordError::BatchTooLarge { got: 9, max: 8 },
                "exceeds the profile's max_batch 8",
            ),
            (
                RecordError::Oversize {
                    file: long.clone(),
                    size: 9000,
                    max: 8192,
                },
                " would be 9000 bytes, over the cap of 8192",
            ),
            (
                RecordError::UnsupportedFileSystem { dir: long.clone() },
                "record on a local file system",
            ),
            (
                RecordError::UnboundRecords { dir: long.clone() },
                "record into an empty directory",
            ),
            (
                RecordError::NotEmpty { dir: long.clone() },
                "a live build records only into a directory without them",
            ),
            (
                RecordError::Write {
                    file: long.clone(),
                    message: "disk \u{7} full".to_owned(),
                },
                ": disk \\u{7} full",
            ),
        ];
        for (record, tail) in cases {
            let text = embed_error(&EmbedError::Record(record.clone()));
            assert!(text.ends_with(tail), "{record:?}: {text}");
            assert!(!text.chars().any(char::is_control), "{text}");
            assert!(!text.contains("\"{"), "no Debug quoting: {text}");
            if let RecordError::ProfileMismatch { .. } = record {
                assert!(
                    text.ends_with(&format!("{}, this embedder's is {}", id('d'), id('c'))),
                    "{text}"
                );
            }
            if let RecordError::Write { .. } = record {
                assert!(text.starts_with("cannot write /"), "{text}");
            }
        }
        // Not a record error: the error and its causes.
        assert_eq!(
            embed_error(&EmbedError::InvalidDimension(3)),
            "invalid embedding dimension 3"
        );
    }
}

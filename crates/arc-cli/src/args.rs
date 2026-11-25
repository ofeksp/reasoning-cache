//! Argument parsing (D53 a). Arguments are taken as OS strings: a non-UTF-8 value is a usage
//! error, never a panic. Argument text echoed in an error is escaped ([`display_safe`]).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use arc_build::display_safe;
use arc_embed::{EMBEDDING_DIM, MATRYOSHKA_DIMS};
use lexopt::Arg;

/// Top-level usage, printed after a usage error and by `arc --help`.
pub(crate) const USAGE: &str = "\
usage:
  arc                 print the model role table
  arc build --query FILE --transcript FILE --golden FILE [--store DIR] [--replay DIR] [--primitives]
            [--embedder gemma|recorded] [--embedding-dim 768|512|256|128] [--record-embeddings DIR]
            [--trace error|warn|info|debug|trace]
  arc build --help    explain the build options
  arc container-context DIR
                      write the container build image's context into DIR (a new directory)
                      and print its inputs label (used by scripts/container-image)

A build without --replay is paid and compiles model-written Rust in a container: it needs a
container runtime (docker or podman; macOS: colima) with the image from scripts/container-image,
and ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD. It embeds with EmbeddingGemma from local,
pinned weights (ARC_GEMMA_DIR, else models/embeddinggemma-300m; scripts/fetch-model.sh). The
do/load and entry-point similarity thresholds (0.5) are not yet calibrated for it (D8).
";

/// `arc build --help` (D53).
pub(crate) const BUILD_HELP: &str = "\
arc build: build a reasoning cache from one solved example (paper §2.2.1)

usage: arc build --query FILE --transcript FILE --golden FILE [--store DIR] [--replay DIR] [--primitives]
                 [--embedder gemma|recorded] [--embedding-dim 768|512|256|128]
                 [--record-embeddings DIR] [--trace LEVEL]

  --query FILE       the user input (UTF-8, at most the builder's max_query_bytes)
  --transcript FILE  the source model's visible solution (at most max_transcript_bytes)
  --golden FILE      the golden label J judges against (at most max_text_bytes)
  --store DIR        where the cache is saved (default: <state dir>/reasoning-cache/caches/
                     <first 16 hex of sha256(query)>); a directory that already holds a cache
                     is refused
  --replay DIR       free: answer every model call from the fixtures in DIR; a missing
                     fixture is an error, never a live call
  --primitives       let built functions call lm/extract/smart-convert through the same
                     client, metered by the build's cost cap (off: they get `unsupported`)
  --embedder SOURCE  what turns descriptions into vectors (B's reuse search, entry points,
                     the store loader, `do`/`load` of the built functions):
                       gemma     EmbeddingGemma v1 on the CPU from local, pinned weights
                                 (default without --replay)
                       recorded  the real vectors recorded in <replay DIR>/embeddings/ (default
                                 with --replay; only with --replay); a text with no record is
                                 an error, never computed
                     there is no fallback and no noise embedder
  --embedding-dim N  768 (default), 512, 256 or 128 (Matryoshka truncation); recorded vectors
                     of another dimension are refused
  --record-embeddings DIR
                     with --embedder gemma: record every vector the build embeds into DIR
                     (created if missing; record into an empty directory), the format
                     <replay DIR>/embeddings/ replays. Records hold no text, but a record name
                     is an unsalted hash of its text and vectors can be partly inverted:
                     record only test inputs meant to be committed
  --trace LEVEL      print the build's spans and events (phases, functions and their tries,
                     model calls with tokens and cost, root validation, the save; each span's
                     time when it closes) to stderr at LEVEL: error, warn, info, debug or
                     trace. ARC_TRACE=LEVEL does the same; the flag wins. Off by default. Only
                     ids, counts, durations and fixed names: never prompts, replies or keys

Without --replay the build is paid: it needs ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD
(the budget guard), and the build's own cost cap applies on top. It compiles model-written Rust
in a fresh container (D60), so it also needs a local container runtime and the build image:
  Linux: docker or podman (rootless podman needs delegated memory, pids and cpu cgroups)
  macOS: colima with enough memory (`colima start --memory 8`) and the docker CLI, or
         Docker Desktop
  then:  scripts/container-image   (builds and labels the image; the only step online)
docker is searched for, then podman, in /usr/local/bin, /opt/homebrew/bin, /usr/bin, /bin and
/opt/local/bin; ARC_CONTAINER_RUNTIME=/absolute/path picks another. Every check runs before
anything is sent. A live build then first removes the exited build containers an `arc` that
was killed left behind (labelled, creator gone; an engine error is only a warning), D60 d. A
--replay build compiles on the host as before and needs no container runtime.

After every build that reached a model call, a summary goes to stderr: each function's tries,
the phase times and the stop rule's verdict (D66: stop when the median tries per function is
above 3, or more than 30% of an attempt's planned functions failed or needed more than 5 tries).
The second arm also ends a build early, as soon as it trips.

Exit status: 0 on success, 1 when the build or its setup failed, 2 on a usage error, 3 when the
stop rule ended the build early or says stop for a saved cache (it stays saved), 130 after
Ctrl-C or SIGTERM. The host compiles each component natively under a watchdog (D60 c): if one
compile runs longer than 600 s, or grows this process's resident memory by more than 4 GiB, the
process is killed by SIGKILL (shell status 137) right after one line on stderr naming the limit;
running host builds are killed first, nothing else is cleaned up. Where `arc` runs as PID 1 of a
container (no --init), Linux ignores that signal and it ends with SIGABRT (status 134) ~1 s later.

Embeddings (D63): --embedder gemma reads the eight model files from ARC_GEMMA_DIR (a relative
path is taken against the working directory; empty is an error), else models/embeddinggemma-300m
in the working directory. Each file must match the SHA-256 pin compiled into arc; arc never
downloads anything: scripts/fetch-model.sh fetches the files. The loader re-embeds every
description when the cache is loaded. The similarity thresholds (do/load and entry points, 0.5)
are not yet calibrated for the real embedder (D8).
";

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    /// `arc`: print the role table.
    Roles,
    /// `arc --help`.
    Help,
    /// `arc build --help`.
    BuildHelp,
    /// `arc build …`.
    Build(BuildArgs),
    /// `arc container-context DIR` (D60).
    ContainerContext(PathBuf),
}

/// The arguments of `arc build` (D53 a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuildArgs {
    /// `--query FILE`.
    pub(crate) query: PathBuf,
    /// `--transcript FILE`.
    pub(crate) transcript: PathBuf,
    /// `--golden FILE`.
    pub(crate) golden: PathBuf,
    /// `--store DIR`; `None`: the default store directory.
    pub(crate) store: Option<PathBuf>,
    /// `--replay DIR`; `None`: the paid client, behind the live gating.
    pub(crate) replay: Option<PathBuf>,
    /// `--primitives`.
    pub(crate) primitives: bool,
    /// `--embedder`, resolved: `gemma` without `--replay`, `recorded` with it (D63 a).
    pub(crate) embedder: EmbedderSource,
    /// `--embedding-dim`: one of [`MATRYOSHKA_DIMS`], default [`EMBEDDING_DIM`] (D63 c).
    pub(crate) embedding_dim: usize,
    /// `--record-embeddings DIR` (only with `gemma`, D63 f).
    pub(crate) record_embeddings: Option<PathBuf>,
    /// `--trace LEVEL` (D66); `ARC_TRACE` is read only when it is absent.
    pub(crate) trace: Option<tracing::Level>,
}

/// Where `arc build`'s vectors come from (D63 a). The fake has no spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmbedderSource {
    /// EmbeddingGemma v1 from local, pinned weights.
    Gemma,
    /// The real vectors recorded in `<replay DIR>/embeddings/` (only with `--replay`).
    Recorded,
}

/// A usage error; its text is already escaped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub(crate) struct UsageError(String);

#[derive(Debug, Clone, Copy)]
enum Flag {
    Query,
    Transcript,
    Golden,
    Store,
    Replay,
    Embedder,
    EmbeddingDim,
    RecordEmbeddings,
    Trace,
}

impl Flag {
    fn name(self) -> &'static str {
        match self {
            Self::Query => "--query",
            Self::Transcript => "--transcript",
            Self::Golden => "--golden",
            Self::Store => "--store",
            Self::Replay => "--replay",
            Self::Embedder => "--embedder",
            Self::EmbeddingDim => "--embedding-dim",
            Self::RecordEmbeddings => "--record-embeddings",
            Self::Trace => "--trace",
        }
    }
}

fn usage(message: String) -> UsageError {
    UsageError(message)
}

fn safe_os(text: &OsStr) -> String {
    display_safe(&text.to_string_lossy())
}

#[allow(clippy::needless_pass_by_value, reason = "the `map_err` callback")]
fn lex(e: lexopt::Error) -> UsageError {
    usage(display_safe(&e.to_string()))
}

fn unexpected(arg: &Arg<'_>) -> UsageError {
    usage(match arg {
        Arg::Long(name) => format!("unknown flag --{}", display_safe(name)),
        Arg::Short(c) => format!("unknown flag -{}", display_safe(&c.to_string())),
        Arg::Value(v) => format!("unexpected argument {}", safe_os(v)),
    })
}

/// Parses `arc`'s arguments (without the program name).
///
/// # Errors
/// An unknown subcommand or flag, a missing or repeated flag, a missing or non-UTF-8 value.
pub(crate) fn parse(args: Vec<OsString>) -> Result<Command, UsageError> {
    let mut p = lexopt::Parser::from_args(args);
    match p.next().map_err(lex)? {
        None => Ok(Command::Roles),
        Some(Arg::Long("help") | Arg::Short('h')) => Ok(Command::Help),
        Some(Arg::Value(v)) if v == "build" => parse_build(&mut p),
        Some(Arg::Value(v)) if v == "container-context" => {
            let dir = match p.next().map_err(lex)? {
                Some(Arg::Value(dir)) => dir
                    .into_string()
                    .map_err(|v| usage(format!("DIR is not valid UTF-8: {}", safe_os(&v))))?,
                Some(other) => return Err(unexpected(&other)),
                None => return Err(usage("missing container-context DIR".to_owned())),
            };
            match p.next().map_err(lex)? {
                None => Ok(Command::ContainerContext(PathBuf::from(dir))),
                Some(other) => Err(unexpected(&other)),
            }
        }
        Some(Arg::Value(v)) => Err(usage(format!("unknown subcommand {}", safe_os(&v)))),
        Some(arg) => Err(unexpected(&arg)),
    }
}

/// A separated value (`--store DIR`). One that looks like a flag is refused: `--store --replay
/// DIR` must not take `--replay` as the store and silently drop the replay (the paid client
/// would be chosen). A value that starts with `--` is given attached: `--store=--replay`.
fn separated_value(p: &mut lexopt::Parser, flag: Flag) -> Result<OsString, UsageError> {
    let value = p.value().map_err(lex)?;
    let text = value.to_string_lossy();
    if text.starts_with("--") || text == "-h" {
        return Err(usage(format!(
            "{name}: the value {} looks like a flag; give {name} a value, or write \
             {name}=VALUE for a value that starts with --",
            safe_os(&value),
            name = flag.name(),
        )));
    }
    Ok(value)
}

fn parse_build(p: &mut lexopt::Parser) -> Result<Command, UsageError> {
    let (mut query, mut transcript, mut golden, mut store, mut replay) =
        (None, None, None, None, None);
    let (mut embedder, mut dim, mut record, mut trace) = (None, None, None, None);
    let mut primitives = false;
    while let Some(arg) = p.next().map_err(lex)? {
        let flag = match arg {
            Arg::Long("query") => Flag::Query,
            Arg::Long("transcript") => Flag::Transcript,
            Arg::Long("golden") => Flag::Golden,
            Arg::Long("store") => Flag::Store,
            Arg::Long("replay") => Flag::Replay,
            Arg::Long("embedder") => Flag::Embedder,
            Arg::Long("embedding-dim") => Flag::EmbeddingDim,
            Arg::Long("record-embeddings") => Flag::RecordEmbeddings,
            Arg::Long("trace") => Flag::Trace,
            Arg::Long("primitives") => {
                if primitives {
                    return Err(usage("--primitives given more than once".to_owned()));
                }
                primitives = true;
                continue;
            }
            Arg::Long("help") | Arg::Short('h') => return Ok(Command::BuildHelp),
            other => return Err(unexpected(&other)),
        };
        let value = match p.optional_value() {
            // `--store=--x`: an attached value is taken as is.
            Some(value) => value,
            None => separated_value(p, flag)?,
        };
        let value = value.into_string().map_err(|v| {
            usage(format!(
                "{}: the value is not valid UTF-8: {}",
                flag.name(),
                safe_os(&v)
            ))
        })?;
        let slot = match flag {
            Flag::Query => &mut query,
            Flag::Transcript => &mut transcript,
            Flag::Golden => &mut golden,
            Flag::Store => &mut store,
            Flag::Replay => &mut replay,
            Flag::Embedder => &mut embedder,
            Flag::EmbeddingDim => &mut dim,
            Flag::RecordEmbeddings => &mut record,
            Flag::Trace => &mut trace,
        };
        if slot.replace(PathBuf::from(value)).is_some() {
            return Err(usage(format!("{} given more than once", flag.name())));
        }
    }
    let required = |value: Option<PathBuf>, flag: Flag| {
        value.ok_or_else(|| usage(format!("missing {} FILE", flag.name())))
    };
    let query = required(query, Flag::Query)?;
    let transcript = required(transcript, Flag::Transcript)?;
    let golden = required(golden, Flag::Golden)?;
    let embedder = embedder_source(embedder.as_deref(), replay.is_some())?;
    let embedding_dim = embedding_dim(dim.as_deref())?;
    let trace = trace_level(trace.as_deref())?;
    if record.is_some() && embedder != EmbedderSource::Gemma {
        return Err(usage(
            "--record-embeddings records what the real model computes, so it needs --embedder \
             gemma (with --replay the default is recorded)"
                .to_owned(),
        ));
    }
    Ok(Command::Build(BuildArgs {
        query,
        transcript,
        golden,
        store,
        replay,
        primitives,
        embedder,
        embedding_dim,
        record_embeddings: record,
        trace,
    }))
}

/// `--trace`: one of the five lowercase level names (D66).
fn trace_level(value: Option<&Path>) -> Result<Option<tracing::Level>, UsageError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let text = value.to_str().unwrap_or_default();
    crate::trace::parse_level(text).map(Some).ok_or_else(|| {
        usage(format!(
            "--trace: unknown level {}; use {}",
            display_safe(text),
            crate::trace::LEVELS
        ))
    })
}

/// `--embedder`, or its default: `gemma` for a live build, `recorded` with `--replay` (D63 a).
fn embedder_source(value: Option<&Path>, replay: bool) -> Result<EmbedderSource, UsageError> {
    let source = match value.map(|v| v.to_str().unwrap_or_default()) {
        None if replay => EmbedderSource::Recorded,
        None | Some("gemma") => EmbedderSource::Gemma,
        Some("recorded") => EmbedderSource::Recorded,
        Some(other) => {
            return Err(usage(format!(
                "--embedder: unknown source {}; use gemma or recorded",
                display_safe(other)
            )));
        }
    };
    if source == EmbedderSource::Recorded && !replay {
        return Err(usage(
            "--embedder recorded replays <replay DIR>/embeddings/, so it needs --replay DIR"
                .to_owned(),
        ));
    }
    Ok(source)
}

/// `--embedding-dim`: one of [`MATRYOSHKA_DIMS`] in plain decimal, default [`EMBEDDING_DIM`]
/// (D63 c).
fn embedding_dim(value: Option<&Path>) -> Result<usize, UsageError> {
    let Some(value) = value else {
        return Ok(EMBEDDING_DIM);
    };
    let text = value.to_str().unwrap_or_default();
    MATRYOSHKA_DIMS
        .into_iter()
        .find(|d| d.to_string() == text)
        .ok_or_else(|| {
            usage(format!(
                "--embedding-dim: {} is not one of 768, 512, 256, 128",
                display_safe(text)
            ))
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::os::unix::ffi::OsStringExt as _;

    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    fn build(list: &[&str]) -> BuildArgs {
        match parse(args(list)).unwrap() {
            Command::Build(b) => b,
            other => panic!("not a build: {other:?}"),
        }
    }

    fn err(list: Vec<OsString>) -> String {
        parse(list).unwrap_err().to_string()
    }

    const REQUIRED: [&str; 7] = [
        "build",
        "--query",
        "q",
        "--transcript",
        "t",
        "--golden",
        "g",
    ];

    /// D66 A2: `--trace` takes one of the five lowercase levels; anything else, a repeat or a
    /// missing value is a usage error (exit 2), echoed escaped.
    #[test]
    fn trace_takes_a_level() {
        assert_eq!(build(&REQUIRED).trace, None);
        for (text, level) in [
            ("error", tracing::Level::ERROR),
            ("warn", tracing::Level::WARN),
            ("info", tracing::Level::INFO),
            ("debug", tracing::Level::DEBUG),
            ("trace", tracing::Level::TRACE),
        ] {
            let mut list = REQUIRED.to_vec();
            list.extend(["--trace", text]);
            assert_eq!(build(&list).trace, Some(level), "{text}");
            let attached = format!("--trace={text}");
            let mut list = REQUIRED.to_vec();
            list.push(&attached);
            assert_eq!(build(&list).trace, Some(level), "{text}");
        }
        let mut list = REQUIRED.to_vec();
        list.extend(["--trace", "loud\u{7}"]);
        assert_eq!(
            err(args(&list)),
            "--trace: unknown level loud\\u{7}; use error, warn, info, debug or trace"
        );
        let mut list = REQUIRED.to_vec();
        list.extend(["--trace", "INFO"]);
        assert!(err(args(&list)).starts_with("--trace: unknown level INFO"));
        let mut list = REQUIRED.to_vec();
        list.extend(["--trace", "info", "--trace", "debug"]);
        assert_eq!(err(args(&list)), "--trace given more than once");
        let mut list = REQUIRED.to_vec();
        list.push("--trace");
        assert!(parse(args(&list)).is_err());
    }

    #[test]
    fn no_arguments_print_the_roles() {
        assert_eq!(parse(Vec::new()).unwrap(), Command::Roles);
    }

    #[test]
    fn build_takes_every_flag() {
        let mut list = REQUIRED.to_vec();
        list.extend(["--store", "s", "--replay=r", "--primitives"]);
        let b = build(&list);
        assert_eq!(
            b,
            BuildArgs {
                query: "q".into(),
                transcript: "t".into(),
                golden: "g".into(),
                store: Some("s".into()),
                replay: Some("r".into()),
                primitives: true,
                embedder: EmbedderSource::Recorded,
                embedding_dim: EMBEDDING_DIM,
                record_embeddings: None,
                trace: None,
            }
        );
        let mut list = REQUIRED.to_vec();
        list.extend([
            "--embedder",
            "gemma",
            "--embedding-dim=256",
            "--record-embeddings",
            "rec",
        ]);
        let b = build(&list);
        assert_eq!(b.embedder, EmbedderSource::Gemma);
        assert_eq!(b.embedding_dim, 256);
        assert_eq!(b.record_embeddings, Some("rec".into()));
    }

    /// D63 a: the source defaults to `gemma` for a live build and `recorded` with `--replay`;
    /// either can be named explicitly where it is valid.
    #[test]
    fn the_embedder_defaults_follow_the_llm_mode() {
        assert_eq!(build(&REQUIRED).embedder, EmbedderSource::Gemma);
        assert_eq!(build(&REQUIRED).embedding_dim, 768);
        let mut list = REQUIRED.to_vec();
        list.extend(["--replay", "r"]);
        assert_eq!(build(&list).embedder, EmbedderSource::Recorded);
        list.extend(["--embedder", "gemma"]);
        assert_eq!(build(&list).embedder, EmbedderSource::Gemma);
        let mut list = REQUIRED.to_vec();
        list.extend(["--replay", "r", "--embedder", "recorded"]);
        assert_eq!(build(&list).embedder, EmbedderSource::Recorded);
        for dim in ["768", "512", "256", "128"] {
            let mut list = REQUIRED.to_vec();
            list.extend(["--embedding-dim", dim]);
            assert_eq!(build(&list).embedding_dim.to_string(), dim);
        }
    }

    /// B2: each bad embedder combination is a usage error (parsing happens before any input
    /// is read).
    #[test]
    fn b2_embedder_usage_errors() {
        let cases: [(&[&str], &str); 10] = [
            (
                &["--embedder", "recorded"],
                "--embedder recorded replays <replay DIR>/embeddings/, so it needs --replay DIR",
            ),
            // With --replay the default source is `recorded`, so recording needs `gemma` named.
            (
                &["--replay", "r", "--record-embeddings", "d"],
                "--record-embeddings records what the real model computes",
            ),
            (
                &[
                    "--replay",
                    "r",
                    "--embedder",
                    "recorded",
                    "--record-embeddings",
                    "d",
                ],
                "needs --embedder gemma",
            ),
            (&["--embedder", "fake"], "--embedder: unknown source fake"),
            (&["--embedder", "Gemma"], "--embedder: unknown source Gemma"),
            (
                &["--embedding-dim", "384"],
                "--embedding-dim: 384 is not one of",
            ),
            (
                &["--embedding-dim", "+768"],
                "--embedding-dim: +768 is not one of",
            ),
            (
                &["--embedding-dim", "0768"],
                "--embedding-dim: 0768 is not one of",
            ),
            (
                &["--embedder", "gemma", "--embedder", "gemma"],
                "--embedder given more than once",
            ),
            (
                &["--embedding-dim", "768", "--embedding-dim", "768"],
                "--embedding-dim given more than once",
            ),
        ];
        for (extra, needle) in cases {
            let mut list = REQUIRED.to_vec();
            list.extend(extra);
            let e = err(args(&list));
            assert!(e.contains(needle), "{extra:?}: {e}");
        }
        // A live build's default is `gemma`, so it may record.
        let mut list = REQUIRED.to_vec();
        list.extend(["--record-embeddings", "d"]);
        assert_eq!(build(&list).record_embeddings, Some("d".into()));
        let mut list = REQUIRED.to_vec();
        list.extend(["--record-embeddings", "a", "--record-embeddings", "b"]);
        assert_eq!(err(args(&list)), "--record-embeddings given more than once");
        let mut list = REQUIRED.to_vec();
        list.extend(["--embedder", "--replay"]);
        assert!(err(args(&list)).contains("looks like a flag"));
        // Escaped like every echoed argument.
        let mut list = REQUIRED.to_vec();
        list.extend(["--embedder", "g\u{1b}"]);
        assert!(!err(args(&list)).contains('\u{1b}'));
    }

    #[test]
    fn primitives_and_replay_are_off_by_default() {
        let b = build(&REQUIRED);
        assert!(!b.primitives);
        assert_eq!((b.store, b.replay), (None, None));
    }

    #[test]
    fn build_help() {
        assert_eq!(
            parse(args(&["build", "--help"])).unwrap(),
            Command::BuildHelp
        );
        assert!(BUILD_HELP.contains("re-embeds"));
    }

    /// B8: both help texts describe the embedder flags and the weights, the thresholds are
    /// called uncalibrated, and the fake embedder is gone.
    #[test]
    fn b8_help_describes_the_embedder() {
        for needle in [
            "--embedder",
            "--embedding-dim",
            "--record-embeddings",
            "ARC_GEMMA_DIR",
        ] {
            assert!(USAGE.contains(needle), "{needle}: {USAGE}");
        }
        // Codex r1 M5: `arc --help` says the thresholds are uncalibrated too.
        let usage = USAGE.replace('\n', " ");
        assert!(
            usage.contains("not yet calibrated") && usage.contains("(D8)"),
            "{USAGE}"
        );
        let flat = BUILD_HELP.replace('\n', " ");
        for needle in [
            "--embedder SOURCE",
            "gemma ",
            "recorded ",
            "--embedding-dim N",
            "--record-embeddings DIR",
            "ARC_GEMMA_DIR",
            "models/embeddinggemma-300m",
            "scripts/fetch-model.sh",
            "not yet calibrated",
            "(D8)",
        ] {
            assert!(flat.contains(needle), "{needle}: {BUILD_HELP}");
        }
        for text in [USAGE, BUILD_HELP] {
            assert!(!text.contains("fake embedder"), "{text}");
            assert!(!text.contains("until M5"), "{text}");
        }
    }

    /// M5/02c B1: `arc build --help` documents the compile watchdog's exit status and its
    /// limits, which are `HostConfig`'s defaults.
    #[test]
    fn build_help_names_the_watchdog_exit_status() {
        assert!(BUILD_HELP.contains("killed by SIGKILL (shell status 137)"));
        assert!(BUILD_HELP.contains("PID 1") && BUILD_HELP.contains("SIGABRT (status 134)"));
        let limits = arc_host::HostConfig::default();
        let secs = format!("longer than {} s", limits.max_compile_time.as_secs());
        let gib = format!("more than {} GiB", limits.max_compile_rss_growth >> 30);
        assert!(BUILD_HELP.contains(&secs), "{secs}");
        assert!(BUILD_HELP.contains(&gib), "{gib}");
        assert!(BUILD_HELP.contains("130 after\nCtrl-C"));
    }

    /// D66 A10: the usage and the build help name `--trace`, `ARC_TRACE`, the summary and exit
    /// status 3.
    #[test]
    fn help_names_trace_and_the_stop_rule() {
        assert!(
            USAGE.contains("[--trace error|warn|info|debug|trace]"),
            "{USAGE}"
        );
        let flat = BUILD_HELP.replace('\n', " ");
        for needle in [
            "--trace LEVEL",
            "ARC_TRACE=LEVEL",
            "the flag wins",
            "a summary goes to stderr",
            "3 when the stop rule ended the build early",
        ] {
            assert!(flat.contains(needle), "{needle}: {BUILD_HELP}");
        }
    }

    /// M5/02b C2 (A7): neither the usage nor `arc build --help` says live builds are refused
    /// any more; the help names the leftover-container sweep (D2).
    #[test]
    fn help_no_longer_says_live_builds_are_refused() {
        for text in [USAGE, BUILD_HELP] {
            let flat = text.replace('\n', " ");
            for stale in ["refused until", "stay refused", "still refused", "M5/02b"] {
                assert!(!flat.contains(stale), "{stale}: {text}");
            }
        }
        let flat = BUILD_HELP.replace('\n', " ");
        assert!(
            flat.contains("removes the exited build containers"),
            "{BUILD_HELP}"
        );
    }

    #[test]
    fn each_required_flag_is_required() {
        for (i, name) in [(1, "--query"), (3, "--transcript"), (5, "--golden")] {
            let mut list = REQUIRED.to_vec();
            list.drain(i..i + 2);
            assert_eq!(err(args(&list)), format!("missing {name} FILE"));
        }
    }

    #[test]
    fn unknown_flags_subcommands_and_repeats_are_refused() {
        let mut list = REQUIRED.to_vec();
        list.push("--bogus");
        assert_eq!(err(args(&list)), "unknown flag --bogus");
        assert_eq!(err(args(&["frobnicate"])), "unknown subcommand frobnicate");
        let mut list = REQUIRED.to_vec();
        list.extend(["--query", "again"]);
        assert_eq!(err(args(&list)), "--query given more than once");
        let mut list = REQUIRED.to_vec();
        list.extend(["--primitives", "--primitives"]);
        assert_eq!(err(args(&list)), "--primitives given more than once");
        assert!(err(args(&["build", "--query"])).contains("--query"));
    }

    /// `--store --replay DIR` must not take `--replay` as the store (which would leave replay
    /// unset and select the paid client); an attached value that starts with `--` stays allowed.
    #[test]
    fn a_separated_value_that_looks_like_a_flag_is_refused() {
        let mut list = REQUIRED.to_vec();
        list.extend(["--store", "--replay", "r"]);
        assert_eq!(
            err(args(&list)),
            "--store: the value --replay looks like a flag; give --store a value, or write \
             --store=VALUE for a value that starts with --"
        );
        for value in ["--x", "-h", "--primitives"] {
            let mut list = REQUIRED.to_vec();
            list.extend(["--replay", value]);
            assert!(err(args(&list)).contains("looks like a flag"), "{value}");
        }
        let mut list = REQUIRED.to_vec();
        list.extend(["--store=--replay", "--replay=--x", "--golden=-h"]);
        list.retain(|a| !matches!(*a, "--golden" | "g"));
        let b = build(&list);
        assert_eq!(b.store, Some("--replay".into()));
        assert_eq!(b.replay, Some("--x".into()));
        assert_eq!(b.golden, PathBuf::from("-h"));
        // A single-dash value that is not a flag is a plain value.
        let mut list = REQUIRED.to_vec();
        list.extend(["--store", "-"]);
        assert_eq!(build(&list).store, Some("-".into()));
    }

    #[test]
    fn help() {
        assert_eq!(parse(args(&["--help"])).unwrap(), Command::Help);
        assert_eq!(parse(args(&["-h"])).unwrap(), Command::Help);
        assert!(USAGE.contains("arc build --query FILE"));
    }

    #[test]
    fn non_utf8_values_and_control_characters_are_errors_not_panics() {
        let mut list = args(&["build", "--query"]);
        list.push(OsString::from_vec(b"q\xff".to_vec()));
        assert!(err(list).starts_with("--query: the value is not valid UTF-8"));
        let e = err(args(&["fro\u{1b}[31m\u{2028}"]));
        assert_eq!(e, "unknown subcommand fro\\u{1b}[31m\\u{2028}");
        let mut list = REQUIRED.to_vec();
        list.push("--x\u{7}");
        assert_eq!(err(args(&list)), "unknown flag --x\\u{7}");
    }
}

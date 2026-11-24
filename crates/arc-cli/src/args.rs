//! Argument parsing (D53 a). Arguments are taken as OS strings: a non-UTF-8 value is a usage
//! error, never a panic. Argument text echoed in an error is escaped ([`display_safe`]).

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use arc_build::display_safe;
use lexopt::Arg;

/// Top-level usage, printed after a usage error and by `arc --help`.
pub(crate) const USAGE: &str = "\
usage:
  arc                 print the model role table
  arc build --query FILE --transcript FILE --golden FILE [--store DIR] [--replay DIR] [--primitives]
  arc build --help    explain the build options
  arc container-context DIR
                      write the container build image's context into DIR (a new directory)
                      and print its inputs label (used by scripts/container-image)

A build without --replay is paid and compiles model-written Rust in a container: it needs a
container runtime (docker or podman; macOS: colima) with the image from scripts/container-image,
and ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD. Live builds stay refused until slice
M5/02b (build staging and cancellation) lands.
";

/// `arc build --help` (D53).
pub(crate) const BUILD_HELP: &str = "\
arc build: build a reasoning cache from one solved example (paper §2.2.1)

usage: arc build --query FILE --transcript FILE --golden FILE [--store DIR] [--replay DIR] [--primitives]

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

Without --replay the build is paid: it needs ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD
(the budget guard), and the build's own cost cap applies on top. It compiles model-written Rust
in a fresh container (D60), so it also needs a local container runtime and the build image:
  Linux: docker or podman (rootless podman needs delegated memory, pids and cpu cgroups)
  macOS: colima with enough memory (`colima start --memory 8`) and the docker CLI, or
         Docker Desktop
  then:  scripts/container-image   (builds and labels the image; the only step online)
docker is searched for, then podman, in /usr/local/bin, /opt/homebrew/bin, /usr/bin, /bin and
/opt/local/bin; ARC_CONTAINER_RUNTIME=/absolute/path picks another. Every check runs before
anything is sent. A live build is still refused after these checks pass, until slice M5/02b
(build staging and cancellation) lands; the compile bound D55 e asked for is in place (D60 c,
below). A --replay build compiles on the host as before and needs no container runtime.

Exit status: 0 on success, 1 when the build or its setup failed, 2 on a usage error, 130 after
Ctrl-C or SIGTERM. The host compiles each component natively under a watchdog (D60 c): if one
compile runs longer than 600 s, or grows this process's resident memory by more than 4 GiB, the
process is killed by SIGKILL (shell status 137) right after one line on stderr naming the limit;
running host builds are killed first, nothing else is cleaned up. Where `arc` runs as PID 1 of a
container (no --init), Linux ignores that signal and it ends with SIGABRT (status 134) ~1 s later.

Embeddings: until M5 a fake embedder is used, so B's reuse search ranks the library by noise,
and the loader re-embeds every description when the cache is loaded.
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
}

impl Flag {
    fn name(self) -> &'static str {
        match self {
            Self::Query => "--query",
            Self::Transcript => "--transcript",
            Self::Golden => "--golden",
            Self::Store => "--store",
            Self::Replay => "--replay",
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
    let mut primitives = false;
    while let Some(arg) = p.next().map_err(lex)? {
        let flag = match arg {
            Arg::Long("query") => Flag::Query,
            Arg::Long("transcript") => Flag::Transcript,
            Arg::Long("golden") => Flag::Golden,
            Arg::Long("store") => Flag::Store,
            Arg::Long("replay") => Flag::Replay,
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
        };
        if slot.replace(PathBuf::from(value)).is_some() {
            return Err(usage(format!("{} given more than once", flag.name())));
        }
    }
    let required = |value: Option<PathBuf>, flag: Flag| {
        value.ok_or_else(|| usage(format!("missing {} FILE", flag.name())))
    };
    Ok(Command::Build(BuildArgs {
        query: required(query, Flag::Query)?,
        transcript: required(transcript, Flag::Transcript)?,
        golden: required(golden, Flag::Golden)?,
        store,
        replay,
        primitives,
    }))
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
            }
        );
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
        assert!(BUILD_HELP.contains("fake embedder"));
        assert!(BUILD_HELP.contains("re-embeds"));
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

    /// M5/02c (spec m1, Codex m8): the help and the A10 refusal no longer say the native
    /// compile is unbounded; they name 02b as what live builds still wait for.
    #[test]
    fn live_refusal_names_02b_not_an_unbounded_compile() {
        let refusal = crate::build::live_compile_gate().unwrap_err();
        for text in [USAGE, BUILD_HELP, refusal.as_str()] {
            let flat = text.replace('\n', " ");
            assert!(
                flat.contains("M5/02b (build staging and cancellation)"),
                "{text}"
            );
            assert!(!flat.contains("is bounded (D55 e)"), "{text}");
            assert!(!flat.contains("until D55 (e)"), "{text}");
        }
        assert!(refusal.contains("D55 e") && refusal.contains("nothing was sent"));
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

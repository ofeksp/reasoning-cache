//! Argument parsing (D53 a). Arguments are taken as OS strings: a non-UTF-8 value is a usage
//! error, never a panic. Argument text echoed in an error is escaped ([`display_safe`]).

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;

use arc_build::display_safe;
use lexopt::Arg;

/// Top-level usage, printed after a usage error and by `arc --help`.
pub const USAGE: &str = "\
usage:
  arc                 print the model role table
  arc build --query FILE --transcript FILE --golden FILE [--store DIR] [--replay DIR] [--primitives]
  arc build --help    explain the build options
";

/// `arc build --help` (D53).
pub const BUILD_HELP: &str = "\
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
(the budget guard), and the build's own cost cap applies on top.

Embeddings: until M5 a fake embedder is used, so B's reuse search ranks the library by noise,
and the loader re-embeds every description when the cache is loaded.
";

/// What to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `arc`: print the role table.
    Roles,
    /// `arc --help`.
    Help,
    /// `arc build --help`.
    BuildHelp,
    /// `arc build …`.
    Build(BuildArgs),
}

/// The arguments of `arc build` (D53 a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildArgs {
    /// `--query FILE`.
    pub query: PathBuf,
    /// `--transcript FILE`.
    pub transcript: PathBuf,
    /// `--golden FILE`.
    pub golden: PathBuf,
    /// `--store DIR`; `None`: the default store directory.
    pub store: Option<PathBuf>,
    /// `--replay DIR`; `None`: the paid client, behind the live gating.
    pub replay: Option<PathBuf>,
    /// `--primitives`.
    pub primitives: bool,
}

/// A usage error; its text is already escaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError(String);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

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
pub fn parse(args: Vec<OsString>) -> Result<Command, UsageError> {
    let mut p = lexopt::Parser::from_args(args);
    match p.next().map_err(lex)? {
        None => Ok(Command::Roles),
        Some(Arg::Long("help") | Arg::Short('h')) => Ok(Command::Help),
        Some(Arg::Value(v)) if v == "build" => parse_build(&mut p),
        Some(Arg::Value(v)) => Err(usage(format!("unknown subcommand {}", safe_os(&v)))),
        Some(arg) => Err(unexpected(&arg)),
    }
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
        let value = p.value().map_err(lex)?.into_string().map_err(|v| {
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

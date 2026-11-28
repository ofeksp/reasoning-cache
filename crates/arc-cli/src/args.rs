//! Argument parsing (D53 a, amended M5/08a: clap). Arguments are taken as OS strings: a
//! non-UTF-8 value is a usage error, never a panic. clap's own messages are never shown: every
//! clap error becomes our message, and argument text echoed in it is escaped ([`display_safe`]).

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use arc_build::display_safe;
use arc_embed::{EMBEDDING_DIM, MATRYOSHKA_DIMS};
use arc_serve::MaxServeCost;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Arg, ArgAction, ArgMatches, Command as ClapCommand, value_parser};

/// Top-level usage, printed after a usage error and by `arc --help`.
pub(crate) const USAGE: &str = "\
usage:
  arc                 print the model role table
  arc build --query FILE --transcript FILE --golden FILE [--store DIR] [--replay DIR] [--primitives]
            [--embedder gemma|recorded] [--embedding-dim 768|512|256|128] [--record-embeddings DIR]
            [--trace error|warn|info|debug|trace] [--source-model ID] [--print-tests]
            [--judge-committee 1|2]
  arc build --help    explain the build options
  arc serve --question FILE --store DIR --calibration FILE [--replay DIR]
            [--embedder gemma|recorded] [--embedding-dim 768|512|256|128] [--max-serve-cost USD]
            [--log-raw-question] [--trace LEVEL] [--record-fixtures [--record-embeddings DIR]]
                      answer a question from a built cache, or from the source model
  arc serve --help    explain the serve options
  arc calibrate --store DIR --dev FILE --out FILE [--replay DIR] [--embedder gemma|recorded]
            [--embedding-dim 768|512|256|128] [--record-embeddings DIR]
                      write the serve calibration of a one-entry cache from labelled questions
  arc calibrate --help
                      explain the calibration rule and the dev file
  arc solve --question FILE --out FILE [--replay DIR] [--max-cost USD]
                      ask the source model once, as serve's fallback does
  arc solve --help    explain the solve options
  arc show --store DIR
                      print the cache saved in DIR (functions, entry points, provenance)
  arc show --help     explain the output format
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
                 [--record-embeddings DIR] [--trace LEVEL] [--source-model ID]
                 [--print-tests] [--judge-committee N]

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
  --source-model ID  the model that wrote --transcript (S), recorded in the cache's
                     provenance as given (default: unknown); [A-Za-z0-9._:-], 1 to 64
                     characters; refused when it holds an Anthropic key marker (sk-ant-,
                     x-api-key) or a Hugging Face token (hf_ then 20 or more letters or
                     digits); a refused value is not shown
  --print-tests      after the outcome, print each accepted function's Phase 5 test cases
                     on stdout: `function K: ID`, then per case `  test I input: JSON` and
                     `  test I output: JSON` (what J accepted), each value escaped and cut at
                     1 KiB, at most 32 cases per function; a case that may hold a secret (an
                     API key) is printed as `  test I: withheld (secret marker)`. Only for a
                     saved cache. These cases are not in the manifest
  --judge-committee N
                     how many judge members must each pass every check: 1 (default) or 2
                     (D38; each member is a J call)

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
above 3, or more than 30% of the functions of all attempts failed or needed more than 5 tries).

Exit status: 0 on success, 1 when the build or its setup failed, 2 on a usage error, 3 when the
stop rule says stop for a saved cache (the cache stays saved; stdout is unchanged), 130 after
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

/// `arc serve --help` (D67 f, M5/08g G1).
pub(crate) const SERVE_HELP: &str = "\
arc serve: answer a question from a built cache, or from the source model (paper §2.2.2)

usage: arc serve --question FILE --store DIR --calibration FILE [--replay DIR]
                 [--embedder gemma|recorded] [--embedding-dim 768|512|256|128]
                 [--max-serve-cost USD] [--log-raw-question] [--trace LEVEL]
                 [--record-fixtures [--record-embeddings DIR]]

  --question FILE     the question (UTF-8, at most the builder's max_query_bytes)
  --store DIR         the cache `arc build` saved (signed with this user's store key)
  --calibration FILE  the similarity threshold and margin for the embedder's profile
                      (at most 64 KiB). On a live serve the file must be owned by you and
                      not group or world writable, must not be a symlink, and its directory
                      must be owned by you or root and not group or world writable (unless
                      sticky): its values decide which questions reach paid calls
  --replay DIR        free: answer every model call from the fixtures in DIR; a missing
                      fixture is an error, never a live call
  --embedder SOURCE   gemma (default without --replay) or recorded (default with --replay;
                      only with --replay), as for arc build
  --embedding-dim N   768 (default), 512, 256 or 128, as for arc build
  --max-serve-cost USD
                      what one serve may spend in all, the source model included, as a
                      decimal number of dollars (default 0.50; at most 200)
  --log-raw-question  also keep raw text in the serve log: the question, T's extracted
                      values, T's equivalence differences, a cache fault's detail and the
                      source model's answer line (default: only a keyed digest of the
                      question, and none of the rest)
  --trace LEVEL       print the serve's spans to stderr at LEVEL (error, warn, info, debug or
                      trace): at info one per step (serve, match, extract, check, dispatch,
                      equivalence, source) with its outcome and milliseconds, and the model
                      calls with tokens and cost. ARC_TRACE=LEVEL does the same; the flag wins.
                      Off by default. Only ids, counts, durations and fixed names: never the
                      question, values, answer or replies (those are on stdout)
  --record-fixtures   live only (not with --replay): record this serve's model calls into
                      ARC_FIXTURES_DIR (with ARC_RECORD=1), raw question included, for the
                      showcase's replay. Only for a question that is byte for byte one of the
                      committed showcase variants (demo/showcase/variants/*.txt, built into
                      arc); any other question is refused with nothing sent
  --record-embeddings DIR
                      with --record-fixtures and --embedder gemma only: also record every
                      vector the serve embeds into DIR (as arc build's)

Without --replay the serve is paid: it needs ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD
(the budget guard), and --max-serve-cost applies on top. Every check runs before anything is
sent. The store must not be, contain or lie inside the serve log's directory
(<state dir>/reasoning-cache/serve-log).

Output (stdout): `outcome hit` or `outcome fallback reason=<code>`, then one labelled line per
item, every model string escaped. On a not-equivalent or equivalence-uncertain fallback, one
`difference <text>` line per difference the target model listed (at most 8, then `differences
omitted <n>`) follows the outcome line; they are never on stderr or in the serve log's record
without --log-raw-question.

Exit status: 0 when an answer was served (from the cache or the source model), 1 for a setup,
load or source-model error, 2 on a usage error, 130 after Ctrl-C or SIGTERM.
";

/// `arc calibrate --help` (M5/10b2 B6, D69 b).
pub(crate) const CALIBRATE_HELP: &str = "\
arc calibrate: write the serve calibration (IS1's threshold) of a one-entry cache (paper §2.2.2)

usage: arc calibrate --store DIR --dev FILE --out FILE [--replay DIR]
                     [--embedder gemma|recorded] [--embedding-dim 768|512|256|128]
                     [--record-embeddings DIR]

  --store DIR        the cache `arc build` saved, read as `arc show` reads it (nothing is
                     compiled or run); it must have exactly one entry point, built with the
                     embedder chosen here (profile and dimension)
  --dev FILE         labelled questions (UTF-8, at most 64 KiB): a header line
                     `label<TAB>question`, then 1 to 64 lines `pass<TAB>QUESTION` (serve should
                     match the entry) or `miss<TAB>QUESTION` (it should not), at least one of
                     each; a question is not blank, has no tab or CR and is at most the
                     builder's max_query_bytes. An error names the line, never its text
  --out FILE         the calibration file to write (created new, mode 0600, so a live serve
                     trusts it); an existing file is refused, never overwritten
  --replay DIR       free: read the recorded vectors in <replay DIR>/embeddings/
  --embedder SOURCE  gemma (default without --replay) or recorded (default with --replay;
                     only with --replay), as for arc build
  --embedding-dim N  768 (default), 512, 256 or 128, as for arc build
  --record-embeddings DIR
                     with --embedder gemma: record every vector embedded (the entry's keys
                     and the dev questions) into DIR, as for arc build

Each question is scored against the entry's keys (its template and seed query) exactly as
arc serve's IS1 scores it. min_score is the midpoint of the lowest pass score and the highest
miss score, and min_margin is 0 (one entry has no runner-up). The threshold is then checked
with serve's own rule against every question: every pass must meet it and no miss may.
Output: one line per question, `LABEL SCORE QUESTION` (the question escaped), then
`min_score X`, `min_margin 0` and `calibration: FILE`. No model is called and nothing is sent.

Exit status: 0 when the file was written, 1 when it was refused (the scores do not separate
the labels, a store or embedder refusal, a bad dev file; nothing is written), 2 on a usage
error.
";

/// `arc solve --help` (M5/10b2 B8, D69 b).
pub(crate) const SOLVE_HELP: &str = "\
arc solve: ask the source model S once, as arc serve's fallback does (paper §2.2.2)

usage: arc solve --question FILE --out FILE [--replay DIR] [--max-cost USD]

  --question FILE  the question (UTF-8, not blank, at most the builder's max_query_bytes)
  --out FILE       where S's visible text is written (created new, mode 0600); an existing
                   file is refused, never overwritten
  --replay DIR     free: answer the call from the fixtures in DIR; a missing fixture is an
                   error, never a live call
  --max-cost USD   the call's cap, as a decimal number of dollars (default and maximum 0.50);
                   the request's worst case must fit under it before anything is sent (a
                   replay is free and is not capped)

The request and the checks are arc serve's fallback's: S's role config, its system prompt, the
question as the only user turn; the reply must end with end_turn and its visible text be at
most 64 KiB. stdout is one line: `answer X` (S's last `The answer is X` line, escaped) or
`answer none`. Without --replay the call is paid: it needs ARC_LIVE=1, ANTHROPIC_API_KEY and
ARC_BUDGET_USD (the budget guard), and --max-cost applies on top.

Exit status: 0 when S replied within the checks and FILE was written, 1 on any refusal or
error (nothing is written), 2 on a usage error.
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
    /// `arc show …` (M5/10a, D69 a).
    Show(ShowArgs),
    /// `arc serve --help`.
    ServeHelp,
    /// `arc serve …` (M5/08g, D67 f).
    Serve(ServeArgs),
    /// `arc calibrate --help`.
    CalibrateHelp,
    /// `arc calibrate …` (M5/10b2 B6).
    Calibrate(CalibrateArgs),
    /// `arc solve --help`.
    SolveHelp,
    /// `arc solve …` (M5/10b2 B8).
    Solve(SolveArgs),
}

/// The arguments of `arc calibrate` (M5/10b2 B6; D53 a's flag rules).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CalibrateArgs {
    /// `--store DIR`.
    pub(crate) store: PathBuf,
    /// `--dev FILE`.
    pub(crate) dev: PathBuf,
    /// `--out FILE`.
    pub(crate) out: PathBuf,
    /// `--replay DIR`: only where the recorded vectors are (no client exists).
    pub(crate) replay: Option<PathBuf>,
    /// `--embedder`, resolved as for `arc build` (D63 a).
    pub(crate) embedder: EmbedderSource,
    /// `--embedding-dim` (D63 c).
    pub(crate) embedding_dim: usize,
    /// `--record-embeddings DIR` (only with `gemma`, D63 f).
    pub(crate) record_embeddings: Option<PathBuf>,
}

/// The arguments of `arc solve` (M5/10b2 B8; D53 a's flag rules).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SolveArgs {
    /// `--question FILE`.
    pub(crate) question: PathBuf,
    /// `--out FILE`.
    pub(crate) out: PathBuf,
    /// `--replay DIR`; `None`: the paid client, behind the live gating.
    pub(crate) replay: Option<PathBuf>,
    /// `--max-cost USD`, default and maximum [`MAX_SOLVE_COST_USD`].
    pub(crate) max_cost: MaxServeCost,
}

/// `arc solve`'s default and largest per-call cap in dollars (B8: a rule of its own, tighter
/// than E6's maximum).
pub(crate) const MAX_SOLVE_COST_USD: f64 = 0.50;

/// The arguments of `arc serve` (M5/08g G1; D53 a's flag rules).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServeArgs {
    /// `--question FILE`.
    pub(crate) question: PathBuf,
    /// `--store DIR`.
    pub(crate) store: PathBuf,
    /// `--calibration FILE`.
    pub(crate) calibration: PathBuf,
    /// `--replay DIR`; `None`: the paid client, behind the live gating.
    pub(crate) replay: Option<PathBuf>,
    /// `--embedder`, resolved as for `arc build` (D63 a).
    pub(crate) embedder: EmbedderSource,
    /// `--embedding-dim` (D63 c).
    pub(crate) embedding_dim: usize,
    /// `--max-serve-cost USD`, default [`DEFAULT_MAX_SERVE_COST_USD`] (E6).
    pub(crate) max_serve_cost: MaxServeCost,
    /// `--log-raw-question` (F2).
    pub(crate) log_raw_question: bool,
    /// `--trace LEVEL` (M5/10b2 B1, D66); `ARC_TRACE` is read only when it is absent.
    pub(crate) trace: Option<tracing::Level>,
    /// `--record-fixtures` (M5/10b2 B7): lifts D67 d E1's `ARC_RECORD` refusal for this serve,
    /// for a committed showcase question only; never with `--replay`.
    pub(crate) record_fixtures: bool,
    /// `--record-embeddings DIR` (M5/10b2 B7; only with `--record-fixtures` and `gemma`).
    pub(crate) record_embeddings: Option<PathBuf>,
}

/// The default per-serve cap in dollars (E6; the manager, 2026-11-25).
pub(crate) const DEFAULT_MAX_SERVE_COST_USD: f64 = 0.50;

/// `arc show --help`, or `arc show --store DIR`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShowArgs {
    /// `arc show --help`.
    Help,
    /// `arc show --store DIR`.
    Store(PathBuf),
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
    /// `--source-model ID` (M5/08g G3): S's model as declared, checked at parse time
    /// ([`source_model`]); `None`: the provenance says `unknown`.
    pub(crate) source_model: Option<String>,
    /// `--print-tests` (M5/10b2 B5).
    pub(crate) print_tests: bool,
    /// `--judge-committee N` (M5/10b2 B9): J members per check, 1 (default) or 2 (D38).
    pub(crate) judge_committee: u8,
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

/// The value flags of `arc build`, only to register them: [`parse_build`] reads each value by
/// name.
const BUILD_VALUE_FLAGS: [&str; 11] = [
    "query",
    "transcript",
    "golden",
    "store",
    "replay",
    "embedder",
    "embedding-dim",
    "record-embeddings",
    "trace",
    "source-model",
    "judge-committee",
];

/// The value flags of `arc serve` (M5/08g G1), registered like [`BUILD_VALUE_FLAGS`].
const SERVE_VALUE_FLAGS: [&str; 9] = [
    "question",
    "store",
    "calibration",
    "replay",
    "embedder",
    "embedding-dim",
    "max-serve-cost",
    "trace",
    "record-embeddings",
];

/// The value flags of `arc calibrate` (M5/10b2 B6), registered like [`BUILD_VALUE_FLAGS`].
const CALIBRATE_VALUE_FLAGS: [&str; 7] = [
    "store",
    "dev",
    "out",
    "replay",
    "embedder",
    "embedding-dim",
    "record-embeddings",
];

/// The value flags of `arc solve` (M5/10b2 B8), registered like [`BUILD_VALUE_FLAGS`].
const SOLVE_VALUE_FLAGS: [&str; 4] = ["question", "out", "replay", "max-cost"];

/// Value flags whose value is never echoed in a message (M5/08g G3: a source model id may be
/// a pasted credential).
const HIDDEN_VALUE_FLAGS: [&str; 1] = ["source-model"];

/// `value` as a message may show it: escaped, or `(not shown)` for a [`HIDDEN_VALUE_FLAGS`]
/// flag, and for a value that is itself such a flag, its value perhaps attached (`--query
/// --source-model=ID` names `--source-model=ID` as `--query`'s value; 08g Codex r1a 2).
fn shown(name: &str, value: &OsStr) -> String {
    let bytes = value.as_encoded_bytes();
    let hidden_flag = HIDDEN_VALUE_FLAGS
        .iter()
        .any(|h| bytes.starts_with(format!("--{h}").as_bytes()));
    if HIDDEN_VALUE_FLAGS.contains(&name) || hidden_flag {
        "(not shown)".to_owned()
    } else {
        safe_os(value)
    }
}

fn usage(message: String) -> UsageError {
    UsageError(message)
}

fn safe_os(text: &OsStr) -> String {
    display_safe(&text.to_string_lossy())
}

/// Our own `-h`/`--help` and no generated help, version or help subcommand: clap prints
/// nothing (D53 a, amended M5/08a).
fn base(name: &'static str) -> ClapCommand {
    ClapCommand::new(name)
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .arg(
            Arg::new("help")
                .short('h')
                .long("help")
                .action(ArgAction::Count),
        )
}

/// A flag with one value, taken as an OS string. Every use is collected, so a repeat is our
/// error, not clap's; any value that starts with `-` is taken (`-x`, `-`), and the separated
/// ones that look like flags are refused before clap runs ([`check_raw`]).
fn value_flag(name: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .action(ArgAction::Append)
        .num_args(1)
        .allow_hyphen_values(true)
        .value_parser(value_parser!(OsString))
}

/// The parser: one clap command per subcommand. An unknown subcommand is collected (as OS
/// strings) and refused by [`parse`] with its own message.
fn command() -> ClapCommand {
    let build = BUILD_VALUE_FLAGS.into_iter().fold(
        base("build")
            .arg(
                Arg::new("primitives")
                    .long("primitives")
                    .action(ArgAction::Count),
            )
            .arg(
                Arg::new("print-tests")
                    .long("print-tests")
                    .action(ArgAction::Count),
            ),
        |cmd, name| cmd.arg(value_flag(name)),
    );
    let container_context =
        base("container-context").arg(Arg::new("dir").value_parser(value_parser!(OsString)));
    let serve = SERVE_VALUE_FLAGS.into_iter().fold(
        base("serve")
            .arg(
                Arg::new("log-raw-question")
                    .long("log-raw-question")
                    .action(ArgAction::Count),
            )
            .arg(
                Arg::new("record-fixtures")
                    .long("record-fixtures")
                    .action(ArgAction::Count),
            ),
        |cmd, name| cmd.arg(value_flag(name)),
    );
    let calibrate = CALIBRATE_VALUE_FLAGS
        .into_iter()
        .fold(base("calibrate"), |cmd, name| cmd.arg(value_flag(name)));
    let solve = SOLVE_VALUE_FLAGS
        .into_iter()
        .fold(base("solve"), |cmd, name| cmd.arg(value_flag(name)));
    base("arc")
        .no_binary_name(true)
        .allow_external_subcommands(true)
        .external_subcommand_value_parser(value_parser!(OsString))
        .subcommand(build)
        .subcommand(container_context)
        .subcommand(base("show").arg(value_flag("store")))
        .subcommand(serve)
        .subcommand(calibrate)
        .subcommand(solve)
}

/// A clap error as our message (D53 a, amended M5/08a): clap's own text is never shown, only
/// the refused argument, escaped, in one of our fixed forms.
#[allow(clippy::needless_pass_by_value, reason = "the `map_err` callback")]
fn clap_error(e: clap::Error) -> UsageError {
    let arg = match e.get(ContextKind::InvalidArg) {
        Some(ContextValue::String(arg)) => Some(arg.as_str()),
        _ => None,
    };
    usage(match (e.kind(), arg) {
        // A flag needs more than the `-`: a bare `-` is an argument.
        (ErrorKind::UnknownArgument, Some(arg)) if arg.starts_with('-') && arg != "-" => {
            format!("unknown flag {}", display_safe(arg))
        }
        (ErrorKind::UnknownArgument, Some(arg)) => {
            format!("unexpected argument {}", display_safe(arg))
        }
        // `--primitives=x` (or `--log-raw-question=x`): clap names a counted flag
        // `--primitives...`.
        (ErrorKind::TooManyValues, Some(arg)) => format!(
            "{} takes no value",
            display_safe(arg.trim_end_matches("..."))
        ),
        // Defensive: no input reaches another kind with this command definition (the raw
        // check answers missing values and non-UTF-8 subcommands), and clap names the argument
        // in its rendered form (`--store <store>`), which is never shown.
        _ => "invalid arguments".to_owned(),
    })
}

/// The raw arguments, checked before clap (D53 a, amended M5/08a):
/// - A separated value (`--store DIR`) that looks like a flag is refused: `--store --replay
///   DIR` must not take `--replay` as the store and silently drop the replay (the paid client
///   would be chosen). A value that starts with `--` is given attached: `--store=--replay`.
///   clap cannot tell the two apart once parsed. A value flag without a value is refused too.
///   The value flags are taken from the subcommand; the check stops at a `--` after it.
/// - A `--` before the subcommand is refused: clap would take the subcommand after it as an
///   unknown (external) one and drop its arguments. A bare `-` there is refused for the same
///   reason: clap would take it as an unknown subcommand with everything after it as its
///   arguments (`arc - build …` would drop the build).
/// - The first argument before the subcommand that is not a flag must name a subcommand: an
///   unknown one is refused here, named and escaped (clap names no non-UTF-8 one).
/// - A flag before the subcommand that `arc` itself does not take (only `-h`/`--help`) is
///   refused here, naming the flag alone: skipped, its separated value would be taken as the
///   subcommand and named (`arc --source-model TOKEN build` echoed TOKEN, 08g Codex r4 C1).
fn check_raw(cmd: &ClapCommand, args: &[OsString]) -> Result<(), UsageError> {
    let mut cmd = cmd;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let top = cmd.has_subcommands();
        if arg == "--" {
            if top {
                return Err(usage("unexpected argument --".to_owned()));
            }
            break;
        }
        if top && arg == "-" {
            return Err(usage("unexpected argument -".to_owned()));
        }
        if top && !arg.as_encoded_bytes().starts_with(b"-") {
            cmd = cmd
                .find_subcommand(arg)
                .ok_or_else(|| usage(format!("unknown subcommand {}", safe_os(arg))))?;
            continue;
        }
        if top {
            unknown_top_flag(cmd, arg)?;
        }
        let Some(name) = arg.to_str().and_then(|a| a.strip_prefix("--")) else {
            continue;
        };
        let takes_value = cmd
            .get_arguments()
            .any(|a| a.get_long() == Some(name) && a.get_action().takes_values());
        if !takes_value {
            continue;
        }
        let Some(value) = rest.next() else {
            return Err(usage(format!("--{name}: missing value")));
        };
        let text = value.to_string_lossy();
        if text.starts_with("--") || text == "-h" {
            return Err(usage(format!(
                "--{name}: the value {} looks like a flag; give --{name} a value, or write \
                 --{name}=VALUE for a value that starts with --",
                shown(name, value),
            )));
        }
    }
    Ok(())
}

/// `arg` (a flag before the subcommand) refused unless `cmd` takes it: a long flag by its
/// name (before any `=`), a short cluster by each of its letters. Only the flag is named,
/// escaped (as clap would): never an attached value.
fn unknown_top_flag(cmd: &ClapCommand, arg: &OsStr) -> Result<(), UsageError> {
    let text = arg.to_string_lossy();
    if let Some(long) = text.strip_prefix("--") {
        let name = long.split_once('=').map_or(long, |(name, _)| name);
        if cmd.get_arguments().any(|a| a.get_long() == Some(name)) {
            return Ok(());
        }
        return Err(usage(format!("unknown flag --{}", display_safe(name))));
    }
    let shorts = text.strip_prefix('-').unwrap_or_default();
    match shorts
        .chars()
        .find(|c| !cmd.get_arguments().any(|a| a.get_short() == Some(*c)))
    {
        Some(c) => Err(usage(format!(
            "unknown flag -{}",
            display_safe(c.encode_utf8(&mut [0; 4]))
        ))),
        None => Ok(()),
    }
}

/// An id the matches do not hold: a parser bug, an error and never "absent".
#[allow(clippy::needless_pass_by_value, reason = "the `map_err` callback")]
fn lookup_error(_: clap::parser::MatchesError) -> UsageError {
    usage("invalid arguments".to_owned())
}

/// How often a counted flag was given.
fn count(m: &ArgMatches, id: &str) -> Result<u8, UsageError> {
    Ok(m.try_get_one::<u8>(id)
        .map_err(lookup_error)?
        .copied()
        .unwrap_or(0))
}

/// The value of `--name`: given at most once, and UTF-8.
fn single_value(m: &ArgMatches, name: &str) -> Result<Option<String>, UsageError> {
    let mut values = m
        .try_get_raw(name)
        .map_err(lookup_error)?
        .into_iter()
        .flatten();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(usage(format!("--{name} given more than once")));
    }
    value.to_str().map(|v| Some(v.to_owned())).ok_or_else(|| {
        usage(format!(
            "--{name}: the value is not valid UTF-8: {}",
            shown(name, value)
        ))
    })
}

/// Parses `arc`'s arguments (without the program name).
///
/// A usage error always wins over help: `-h`/`--help` are answered only for an otherwise
/// valid command line (every value is checked; only the required flags and DIR are not asked
/// for).
///
/// # Errors
/// An unknown subcommand or flag, a missing or repeated flag, a missing or non-UTF-8 value, a
/// `--` before the subcommand.
pub(crate) fn parse(args: Vec<OsString>) -> Result<Command, UsageError> {
    let cmd = command();
    check_raw(&cmd, &args)?;
    let m = cmd.try_get_matches_from(args).map_err(clap_error)?;
    let help = count(&m, "help")? > 0;
    match m.subcommand() {
        None if help => Ok(Command::Help),
        None => Ok(Command::Roles),
        Some(("build", m)) => parse_build(m, help),
        Some(("serve", m)) => parse_serve(m, help),
        Some(("calibrate", m)) => parse_calibrate(m, help),
        Some(("solve", m)) => parse_solve(m, help),
        Some(("container-context", m)) => {
            let dir = m
                .try_get_one::<OsString>("dir")
                .map_err(lookup_error)?
                .map(|dir| {
                    dir.to_str()
                        .map(PathBuf::from)
                        .ok_or_else(|| usage(format!("DIR is not valid UTF-8: {}", safe_os(dir))))
                })
                .transpose()?;
            if help || count(m, "help")? > 0 {
                return Ok(Command::Help);
            }
            dir.map(Command::ContainerContext)
                .ok_or_else(|| usage("missing container-context DIR".to_owned()))
        }
        Some(("show", m)) => {
            let store = single_value(m, "store")?;
            if help {
                return Ok(Command::Help);
            }
            if count(m, "help")? > 0 {
                return Ok(Command::Show(ShowArgs::Help));
            }
            let store = store.ok_or_else(|| usage("missing --store DIR".to_owned()))?;
            Ok(Command::Show(ShowArgs::Store(PathBuf::from(store))))
        }
        // Not reached: the raw check refuses every unknown subcommand, a `--` and a bare `-`
        // before the subcommand, the inputs clap would take as an external one. Kept as an
        // error so a gap in the raw check is a usage error, never a silent success.
        Some((name, _)) => Err(usage(format!("unknown subcommand {}", display_safe(name)))),
    }
}

/// `arc build …`; `top_help`: `arc -h build …`, answered with the usage.
fn parse_build(m: &ArgMatches, top_help: bool) -> Result<Command, UsageError> {
    let help = count(m, "help")? > 0;
    let query = single_value(m, "query")?;
    let transcript = single_value(m, "transcript")?;
    let golden = single_value(m, "golden")?;
    let store = single_value(m, "store")?;
    let replay = single_value(m, "replay")?;
    let embedder = single_value(m, "embedder")?;
    let dim = single_value(m, "embedding-dim")?;
    let record = single_value(m, "record-embeddings")?;
    let trace = single_value(m, "trace")?;
    let source = single_value(m, "source-model")?;
    let committee = single_value(m, "judge-committee")?;
    let primitives = match count(m, "primitives")? {
        0 => false,
        1 => true,
        _ => return Err(usage("--primitives given more than once".to_owned())),
    };
    let print_tests = match count(m, "print-tests")? {
        0 => false,
        1 => true,
        _ => return Err(usage("--print-tests given more than once".to_owned())),
    };
    let options = || {
        let embedder = embedder_source(embedder.as_deref(), replay.is_some())?;
        let embedding_dim = embedding_dim(dim.as_deref())?;
        let trace = trace_level(trace.as_deref())?;
        source_model(source.as_deref())?;
        judge_committee(committee.as_deref())?;
        if record.is_some() && embedder != EmbedderSource::Gemma {
            return Err(usage(
                "--record-embeddings records what the real model computes, so it needs \
                 --embedder gemma (with --replay the default is recorded)"
                    .to_owned(),
            ));
        }
        Ok((embedder, embedding_dim, trace))
    };
    if top_help || help {
        // A usage error wins over help: every value is checked as for a build.
        options()?;
        return Ok(if top_help {
            Command::Help
        } else {
            Command::BuildHelp
        });
    }
    let required = |value: Option<String>, name: &str| {
        value
            .map(PathBuf::from)
            .ok_or_else(|| usage(format!("missing --{name} FILE")))
    };
    let query = required(query, "query")?;
    let transcript = required(transcript, "transcript")?;
    let golden = required(golden, "golden")?;
    let (embedder, embedding_dim, trace) = options()?;
    let judge_committee = judge_committee(committee.as_deref())?;
    Ok(Command::Build(BuildArgs {
        query,
        transcript,
        golden,
        store: store.map(PathBuf::from),
        replay: replay.map(PathBuf::from),
        primitives,
        embedder,
        embedding_dim,
        record_embeddings: record.map(PathBuf::from),
        trace,
        source_model: source,
        print_tests,
        judge_committee,
    }))
}

/// `arc serve …` (M5/08g G1); `top_help`: `arc -h serve …`, answered with the usage. As for
/// `build`, every value is checked before help is answered.
fn parse_serve(m: &ArgMatches, top_help: bool) -> Result<Command, UsageError> {
    let help = count(m, "help")? > 0;
    let question = single_value(m, "question")?;
    let store = single_value(m, "store")?;
    let calibration = single_value(m, "calibration")?;
    let replay = single_value(m, "replay")?;
    let embedder = single_value(m, "embedder")?;
    let dim = single_value(m, "embedding-dim")?;
    let cost = single_value(m, "max-serve-cost")?;
    let trace = single_value(m, "trace")?;
    let log_raw_question = match count(m, "log-raw-question")? {
        0 => false,
        1 => true,
        _ => return Err(usage("--log-raw-question given more than once".to_owned())),
    };
    let record_fixtures = match count(m, "record-fixtures")? {
        0 => false,
        1 => true,
        _ => return Err(usage("--record-fixtures given more than once".to_owned())),
    };
    let record = single_value(m, "record-embeddings")?;
    let embedder = embedder_source(embedder.as_deref(), replay.is_some())?;
    let embedding_dim = embedding_dim(dim.as_deref())?;
    let max_serve_cost = max_serve_cost(cost.as_deref())?;
    let trace = trace_level(trace.as_deref())?;
    check_serve_recording(record_fixtures, record.is_some(), replay.is_some())?;
    if top_help {
        return Ok(Command::Help);
    }
    if help {
        return Ok(Command::ServeHelp);
    }
    let required = |value: Option<String>, flag: &str| {
        value
            .map(PathBuf::from)
            .ok_or_else(|| usage(format!("missing {flag}")))
    };
    Ok(Command::Serve(ServeArgs {
        question: required(question, "--question FILE")?,
        store: required(store, "--store DIR")?,
        calibration: required(calibration, "--calibration FILE")?,
        replay: replay.map(PathBuf::from),
        embedder,
        embedding_dim,
        max_serve_cost,
        log_raw_question,
        trace,
        record_fixtures,
        record_embeddings: record.map(PathBuf::from),
    }))
}

/// M5/10b2 B7's flag rules: `--record-fixtures` records a live serve, so not with `--replay`;
/// `--record-embeddings` only with it. That leaves gemma (D63 f): `--embedder recorded` needs
/// `--replay`.
fn check_serve_recording(
    record_fixtures: bool,
    record_embeddings: bool,
    replay: bool,
) -> Result<(), UsageError> {
    if record_fixtures && replay {
        return Err(usage(
            "--record-fixtures records a live serve's model calls, so it cannot be used with \
             --replay"
                .to_owned(),
        ));
    }
    if record_embeddings && !record_fixtures {
        return Err(usage(
            "--record-embeddings on arc serve is accepted only with --record-fixtures".to_owned(),
        ));
    }
    Ok(())
}

/// `arc calibrate …` (M5/10b2 B6); `top_help`: `arc -h calibrate …`. As for `build`, every
/// value is checked before help is answered.
fn parse_calibrate(m: &ArgMatches, top_help: bool) -> Result<Command, UsageError> {
    let help = count(m, "help")? > 0;
    let store = single_value(m, "store")?;
    let dev = single_value(m, "dev")?;
    let out = single_value(m, "out")?;
    let replay = single_value(m, "replay")?;
    let embedder = single_value(m, "embedder")?;
    let dim = single_value(m, "embedding-dim")?;
    let record = single_value(m, "record-embeddings")?;
    let embedder = embedder_source(embedder.as_deref(), replay.is_some())?;
    let embedding_dim = embedding_dim(dim.as_deref())?;
    if record.is_some() && embedder != EmbedderSource::Gemma {
        return Err(usage(
            "--record-embeddings records what the real model computes, so it needs \
             --embedder gemma (with --replay the default is recorded)"
                .to_owned(),
        ));
    }
    if top_help {
        return Ok(Command::Help);
    }
    if help {
        return Ok(Command::CalibrateHelp);
    }
    let required = |value: Option<String>, flag: &str| {
        value
            .map(PathBuf::from)
            .ok_or_else(|| usage(format!("missing {flag}")))
    };
    Ok(Command::Calibrate(CalibrateArgs {
        store: required(store, "--store DIR")?,
        dev: required(dev, "--dev FILE")?,
        out: required(out, "--out FILE")?,
        replay: replay.map(PathBuf::from),
        embedder,
        embedding_dim,
        record_embeddings: record.map(PathBuf::from),
    }))
}

/// `arc solve …` (M5/10b2 B8); `top_help`: `arc -h solve …`. As for `build`, every value is
/// checked before help is answered.
fn parse_solve(m: &ArgMatches, top_help: bool) -> Result<Command, UsageError> {
    let help = count(m, "help")? > 0;
    let question = single_value(m, "question")?;
    let out = single_value(m, "out")?;
    let replay = single_value(m, "replay")?;
    let cost = single_value(m, "max-cost")?;
    let max_cost = max_solve_cost(cost.as_deref())?;
    if top_help {
        return Ok(Command::Help);
    }
    if help {
        return Ok(Command::SolveHelp);
    }
    let required = |value: Option<String>, flag: &str| {
        value
            .map(PathBuf::from)
            .ok_or_else(|| usage(format!("missing {flag}")))
    };
    Ok(Command::Solve(SolveArgs {
        question: required(question, "--question FILE")?,
        out: required(out, "--out FILE")?,
        replay: replay.map(PathBuf::from),
        max_cost,
    }))
}

/// `--max-serve-cost USD` (M5/08g; E6): a plain decimal number of dollars ([`dollars`]) that
/// [`MaxServeCost::from_usd`] accepts; default [`DEFAULT_MAX_SERVE_COST_USD`].
fn max_serve_cost(value: Option<&str>) -> Result<MaxServeCost, UsageError> {
    cap("max-serve-cost", value, DEFAULT_MAX_SERVE_COST_USD, None)
}

/// `--max-cost USD` (M5/10b2 B8): parsed as `--max-serve-cost` is, default and maximum
/// [`MAX_SOLVE_COST_USD`].
fn max_solve_cost(value: Option<&str>) -> Result<MaxServeCost, UsageError> {
    cap(
        "max-cost",
        value,
        MAX_SOLVE_COST_USD,
        Some((
            MAX_SOLVE_COST_USD,
            "it must be at most 0.50, arc solve's cap",
        )),
    )
}

/// A cap flag `--flag USD`: a plain decimal number of dollars (digits, optionally a `.` and
/// more digits: no sign, exponent, `inf` or `nan`) that [`MaxServeCost::from_usd`] accepts and,
/// with `most`, at most its amount; `default` when absent.
fn cap(
    flag: &str,
    value: Option<&str>,
    default: f64,
    most: Option<(f64, &str)>,
) -> Result<MaxServeCost, UsageError> {
    let refused = |text: &str, why: &str| {
        usage(format!(
            "--{flag}: {} is refused: {}",
            display_safe(text),
            display_safe(why)
        ))
    };
    let Some(text) = value else {
        return MaxServeCost::from_usd(default).map_err(|e| refused("the default", &e.to_string()));
    };
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let usd = (digits(whole) && digits(fraction))
        .then(|| text.parse::<f64>().ok())
        .flatten()
        .ok_or_else(|| {
            usage(format!(
                "--{flag}: {} is not a decimal number of dollars (such as 0.50)",
                display_safe(text)
            ))
        })?;
    if let Some((most, why)) = most
        && usd > most
    {
        return Err(refused(text, why));
    }
    MaxServeCost::from_usd(usd).map_err(|e| refused(text, &e.to_string()))
}

/// Fewest characters after `hf_` that make a Hugging Face token (F2's format, as the serve
/// log's scan: theirs have 34).
const HF_MIN_TAIL: usize = 20;

/// `--source-model ID` (M5/08g G3): D67 b's id pattern `[A-Za-z0-9._:-]{1,64}`, and nothing
/// that may hold a credential (`arc-llm`'s markers, or `hf_` followed by at least
/// [`HF_MIN_TAIL`] letters or digits, F2's formats). The value is never echoed. The driver's
/// own provenance check stays for library callers.
fn source_model(value: Option<&str>) -> Result<(), UsageError> {
    let Some(id) = value else {
        return Ok(());
    };
    let pattern = (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b));
    if !pattern {
        return Err(usage(
            "--source-model: the value (not shown) is not a model id of the form \
             [A-Za-z0-9._:-]{1,64}"
                .to_owned(),
        ));
    }
    let bytes = id.as_bytes();
    let hf_token = (0..bytes.len()).any(|i| {
        bytes
            .get(i..i + 3)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"hf_"))
            && (bytes.get(i + 3..i + 3 + HF_MIN_TAIL))
                .is_some_and(|t| t.iter().all(u8::is_ascii_alphanumeric))
    });
    if arc_llm::has_secret_marker(id) || hf_token {
        return Err(usage(
            "--source-model: the value (not shown) may hold a credential (an API key or \
             token); pass the model's id"
                .to_owned(),
        ));
    }
    Ok(())
}

/// `--judge-committee N` (M5/10b2 B9): `1` (the default, so existing fixtures replay) or `2`,
/// the J members that must each pass every check (D38's `judge_committee_size`).
fn judge_committee(value: Option<&str>) -> Result<u8, UsageError> {
    match value {
        None | Some("1") => Ok(1),
        Some("2") => Ok(2),
        Some(other) => Err(usage(format!(
            "--judge-committee: {} is not 1 or 2",
            display_safe(other)
        ))),
    }
}

/// `--trace`: one of the five lowercase level names (D66).
fn trace_level(value: Option<&str>) -> Result<Option<tracing::Level>, UsageError> {
    let Some(text) = value else {
        return Ok(None);
    };
    crate::trace::parse_level(text).map(Some).ok_or_else(|| {
        usage(format!(
            "--trace: unknown level {}; use {}",
            display_safe(text),
            crate::trace::LEVELS
        ))
    })
}

/// `--embedder`, or its default: `gemma` for a live build, `recorded` with `--replay` (D63 a).
fn embedder_source(value: Option<&str>, replay: bool) -> Result<EmbedderSource, UsageError> {
    let source = match value {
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
fn embedding_dim(value: Option<&str>) -> Result<usize, UsageError> {
    let Some(text) = value else {
        return Ok(EMBEDDING_DIM);
    };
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
                source_model: None,
                print_tests: false,
                judge_committee: 1,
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
            "3 when the stop rule says stop for a saved cache",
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

    fn os(bytes: &[u8]) -> OsString {
        OsString::from_vec(bytes.to_vec())
    }

    /// Phrases of clap's own error and help rendering; none may reach a message (M5/08a A2).
    const CLAP_PHRASES: [&str; 9] = [
        "error:",
        "unexpected argument '",
        "' found",
        "For more information",
        "Usage:",
        "tip:",
        "a value is required",
        "cannot be used multiple times",
        "invalid UTF-8",
    ];

    /// M5/08a A2: every parse error, whichever part of clap refuses it, is our escaped message,
    /// never clap's text.
    #[test]
    fn a_clap_error_is_never_printed_raw() {
        let with = |extra: &[&str]| {
            let mut list = args(&REQUIRED);
            list.extend(extra.iter().map(OsString::from));
            list
        };
        let mut non_utf8_value = with(&["--store"]);
        non_utf8_value.push(os(b"s\xff"));
        let mut non_utf8_attached = args(&REQUIRED);
        non_utf8_attached.push(os(b"--replay=r\xff"));
        let cases: Vec<(Vec<OsString>, &str)> = vec![
            (with(&["--bogus"]), "unknown flag --bogus"),
            (with(&["--bogus=1"]), "unknown flag --bogus"),
            (with(&["-x"]), "unknown flag -x"),
            (args(&["--bogus"]), "unknown flag --bogus"),
            (args(&["-x"]), "unknown flag -x"),
            (args(&["build", "--query"]), "--query: missing value"),
            (
                with(&["--store", "a", "--store=b"]),
                "--store given more than once",
            ),
            (with(&["--primitives=yes"]), "--primitives takes no value"),
            (with(&["extra"]), "unexpected argument extra"),
            (with(&["--", "extra"]), "unexpected argument extra"),
            (
                non_utf8_value,
                "--store: the value is not valid UTF-8: s\u{fffd}",
            ),
            (non_utf8_attached, "--replay: the value is not valid UTF-8"),
            (vec![os(b"bu\xff")], "unknown subcommand bu\u{fffd}"),
            (vec![os(b"--\xff")], "unknown flag --\u{fffd}"),
            (
                args(&["container-context"]),
                "missing container-context DIR",
            ),
            (
                args(&["container-context", "a", "b"]),
                "unexpected argument b",
            ),
            (args(&["container-context", "--x"]), "unknown flag --x"),
            (
                vec![OsString::from("container-context"), os(b"d\xff")],
                "DIR is not valid UTF-8: d\u{fffd}",
            ),
            (args(&["--help=1"]), "--help takes no value"),
            // T-M1 (r2): a non-UTF-8 subcommand after a flag or `--` (clap: `InvalidUtf8`
            // with no argument named).
            (vec![os(b"-h"), os(b"\xff")], "unknown subcommand \u{fffd}"),
            (vec![os(b"--"), os(b"\xff")], "unexpected argument --"),
            (
                vec![os(b"--help"), os(b"bu\xffild")],
                "unknown subcommand bu\u{fffd}ild",
            ),
        ];
        for (list, expected) in cases {
            let shown = format!("{list:?}");
            let e = err(list);
            assert!(e.starts_with(expected), "{shown}: {e}");
            for phrase in CLAP_PHRASES {
                assert!(!e.contains(phrase), "{shown}: {phrase}: {e}");
            }
        }
    }

    /// D53 a (M5/08a A2): every value flag, separated or attached, refuses a non-UTF-8 value
    /// as a usage error naming the flag.
    #[test]
    fn every_value_flag_refuses_non_utf8() {
        for flag in [
            "--query",
            "--transcript",
            "--golden",
            "--store",
            "--replay",
            "--embedder",
            "--embedding-dim",
            "--record-embeddings",
            "--trace",
            "--source-model",
        ] {
            let mut list = args(&["build"]);
            list.extend([OsString::from(flag), os(b"\xfe")]);
            let e = err(list);
            assert!(
                e.starts_with(&format!("{flag}: the value is not valid UTF-8")),
                "{e}"
            );
            let mut list = args(&["build"]);
            list.push(os(&[flag.as_bytes(), b"=\xfe"].concat()));
            let e = err(list);
            assert!(
                e.starts_with(&format!("{flag}: the value is not valid UTF-8")),
                "{e}"
            );
        }
    }

    /// D53 a (M5/08a A2): every flag given twice is refused, whether each use is separated or
    /// attached.
    #[test]
    fn every_flag_given_twice_is_refused() {
        for flag in [
            "--query",
            "--transcript",
            "--golden",
            "--store",
            "--replay",
            "--embedder",
            "--embedding-dim",
            "--record-embeddings",
            "--trace",
            "--source-model",
        ] {
            let attached = format!("{flag}=b");
            let mut list = vec!["build"];
            list.extend([flag, "a", &attached]);
            assert_eq!(err(args(&list)), format!("{flag} given more than once"));
        }
    }

    /// D53 a (M5/08a A2): only a separated value that starts with `--` or is `-h` is refused;
    /// another value that starts with `-` is a plain value, and the check stops at `--`.
    #[test]
    fn only_double_dash_and_dash_h_values_are_refused() {
        let mut list = REQUIRED.to_vec();
        list.extend(["--store", "-x", "--replay", "-"]);
        let b = build(&list);
        assert_eq!(b.store, Some("-x".into()));
        assert_eq!(b.replay, Some("-".into()));
        let mut list = REQUIRED.to_vec();
        list.extend(["--", "--store", "--x"]);
        let e = err(args(&list));
        assert!(
            e.ends_with(" --store") && !e.contains("looks like a flag"),
            "{e}"
        );
        // A refused value is escaped like every echoed argument.
        let mut list = REQUIRED.to_vec();
        list.extend(["--store", "--\u{1b}"]);
        assert!(err(args(&list)).starts_with("--store: the value --\\u{1b} looks like a flag"));
    }

    /// `-h`/`--help` win wherever they stand among valid flags; the required flags are not
    /// asked for.
    #[test]
    fn help_wins_among_valid_flags() {
        for list in [
            &["build", "--query", "q", "-h"][..],
            &["build", "--primitives", "--help"],
            &["build", "-h", "--store", "s"],
        ] {
            assert_eq!(parse(args(list)).unwrap(), Command::BuildHelp, "{list:?}");
        }
        assert_eq!(parse(args(&["-h", "build"])).unwrap(), Command::Help);
        assert_eq!(
            parse(args(&["container-context", "d"])).unwrap(),
            Command::ContainerContext("d".into())
        );
    }

    /// T-M1 (r2): the clap paths with no argument named give our exact message, naming it.
    #[test]
    fn a_non_utf8_subcommand_after_a_flag_is_named() {
        assert_eq!(
            err(vec![os(b"-h"), os(b"\xff")]),
            "unknown subcommand \u{fffd}"
        );
        assert_eq!(
            err(vec![os(b"--help"), os(b"bu\xffild")]),
            "unknown subcommand bu\u{fffd}ild"
        );
        assert_eq!(err(vec![os(b"--"), os(b"\xff")]), "unexpected argument --");
    }

    /// T-m1 (r2): `-h`/`--help` after `container-context`, with or without DIR, is help.
    #[test]
    fn container_context_help() {
        assert_eq!(
            parse(args(&["container-context", "-h"])).unwrap(),
            Command::Help
        );
        assert_eq!(
            parse(args(&["container-context", "d", "--help"])).unwrap(),
            Command::Help
        );
    }

    /// T-m2 (r2): a `--` before the subcommand is refused; it would make clap take the
    /// subcommand as an unknown (external) one and drop its arguments.
    #[test]
    fn a_double_dash_before_the_subcommand_is_refused() {
        for list in [
            &[
                "--",
                "build",
                "--query",
                "q",
                "--transcript",
                "t",
                "--golden",
                "g",
            ][..],
            &["--", "build", "--help"],
            &["--", "container-context", "d"],
            &["--"],
            &["-h", "--", "build"],
        ] {
            assert_eq!(err(args(list)), "unexpected argument --", "{list:?}");
        }
        // After the subcommand, `--` is unchanged.
        let mut list = REQUIRED.to_vec();
        list.extend(["--", "extra"]);
        assert_eq!(err(args(&list)), "unexpected argument extra");
    }

    /// T-m3 (r2): a usage error always wins over help; help is answered only for an
    /// otherwise valid command line (missing required flags aside).
    #[test]
    fn a_usage_error_wins_over_help() {
        for (list, expected) in [
            (
                &["build", "--query", "a", "--query", "b", "--help"][..],
                "--query given more than once",
            ),
            (&["build", "--help", "--query"], "--query: missing value"),
            (&["build", "--help", "--bogus"], "unknown flag --bogus"),
            (&["build", "--help", "extra"], "unexpected argument extra"),
            (&["--help", "--bogus"], "unknown flag --bogus"),
            (
                &["build", "-h", "--primitives", "--primitives"],
                "--primitives given more than once",
            ),
            (
                &["build", "-h", "--embedder", "fake"],
                "--embedder: unknown source fake; use gemma or recorded",
            ),
            (
                &["build", "-h", "--embedder", "recorded"],
                "--embedder recorded replays <replay DIR>/embeddings/, so it needs --replay DIR",
            ),
            (
                &["build", "-h", "--embedding-dim", "7"],
                "--embedding-dim: 7 is not one of 768, 512, 256, 128",
            ),
            (
                &["build", "-h", "--trace", "loud"],
                "--trace: unknown level loud; use error, warn, info, debug or trace",
            ),
            (
                &["-h", "build", "--store", "a", "--store", "b"],
                "--store given more than once",
            ),
            (&["-h", "frobnicate"], "unknown subcommand frobnicate"),
            (
                &["container-context", "a", "b", "-h"],
                "unexpected argument b",
            ),
        ] {
            assert_eq!(err(args(list)), expected, "{list:?}");
        }
        let mut list = args(&["build", "--help", "--store"]);
        list.push(os(b"s\xff"));
        assert_eq!(
            err(list),
            "--store: the value is not valid UTF-8: s\u{fffd}"
        );
        let list = vec![os(b"container-context"), os(b"d\xff"), os(b"-h")];
        assert_eq!(err(list), "DIR is not valid UTF-8: d\u{fffd}");
        // Valid values and a missing required flag still give help.
        assert_eq!(
            parse(args(&[
                "build",
                "-h",
                "--replay",
                "r",
                "--embedder",
                "recorded"
            ]))
            .unwrap(),
            Command::BuildHelp
        );
        assert_eq!(
            parse(args(&["-h", "build", "--store", "s"])).unwrap(),
            Command::Help
        );
    }

    /// m1 (r3): a top-level help before `container-context` is answered as help, never by
    /// writing the build context into DIR.
    #[test]
    fn top_level_help_before_container_context_is_help() {
        assert_eq!(
            parse(args(&["-h", "container-context", "d"])).unwrap(),
            Command::Help
        );
        assert_eq!(
            parse(args(&["--help", "container-context"])).unwrap(),
            Command::Help
        );
    }

    /// m2 (r3): a bare `-` before the subcommand is refused by the raw check, before clap
    /// could take it as an unknown subcommand and drop everything after it.
    #[test]
    fn a_top_level_bare_dash_is_refused() {
        assert_eq!(err(args(&["-"])), "unexpected argument -");
        assert_eq!(err(args(&["-h", "-"])), "unexpected argument -");
        assert_eq!(
            err(args(&[
                "-",
                "build",
                "--query",
                "q",
                "--transcript",
                "t",
                "--golden",
                "g"
            ])),
            "unexpected argument -"
        );
    }

    /// T-N1 (r2): a bare `-` is an argument, not a flag.
    #[test]
    fn a_bare_dash_is_an_unexpected_argument() {
        let mut list = REQUIRED.to_vec();
        list.push("-");
        assert_eq!(err(args(&list)), "unexpected argument -");
    }

    /// T-N3 (r2): a clap error is shown only through our own fixed texts; the fallback arms
    /// never render clap's form of the argument.
    #[test]
    fn the_fallback_message_is_fixed() {
        let e = ClapCommand::new("x")
            .arg(Arg::new("store").long("store").num_args(1))
            .no_binary_name(true)
            .try_get_matches_from(["--store"])
            .unwrap_err();
        assert!(e.get(ContextKind::InvalidArg).is_some());
        assert_eq!(clap_error(e).to_string(), "invalid arguments");
    }

    /// R-1 (r2): looking up an id the matches do not hold is an error, never "absent".
    #[test]
    fn a_lookup_of_an_unknown_id_is_an_error() {
        let m = ClapCommand::new("x")
            .no_binary_name(true)
            .try_get_matches_from(Vec::<OsString>::new())
            .unwrap();
        assert!(count(&m, "nope").is_err());
        assert!(single_value(&m, "nope").is_err());
    }

    /// M5/10a A4/A5: `arc show --store DIR`, its help, and its usage errors.
    #[test]
    fn show_takes_one_store_and_its_help() {
        let show = |list: &[&str]| parse(args(list)).unwrap();
        let store = Command::Show(ShowArgs::Store(PathBuf::from("dir")));
        assert_eq!(show(&["show", "--store", "dir"]), store);
        assert_eq!(show(&["show", "--store=dir"]), store);
        assert_eq!(show(&["show", "--help"]), Command::Show(ShowArgs::Help));
        assert_eq!(show(&["show", "-h"]), Command::Show(ShowArgs::Help));
        assert_eq!(
            show(&["show", "--store", "dir", "-h"]),
            Command::Show(ShowArgs::Help)
        );
        assert_eq!(show(&["-h", "show", "--store", "dir"]), Command::Help);
        assert_eq!(err(args(&["show"])), "missing --store DIR");
        assert_eq!(
            err(args(&["show", "--store", "a", "--store", "b"])),
            "--store given more than once"
        );
        assert_eq!(err(args(&["show", "--store"])), "--store: missing value");
        assert_eq!(
            err(args(&["show", "--store", "d", "--replay", "x"])),
            "unknown flag --replay"
        );
        assert_eq!(
            err(args(&["show", "--store", "d", "x"])),
            "unexpected argument x"
        );
        assert!(err(args(&["show", "--store", "--help"])).contains("looks like a flag"));
        // A usage error wins over help.
        assert_eq!(
            err(args(&["show", "-h", "--store", "a", "--store", "b"])),
            "--store given more than once"
        );
        let bad = OsString::from_vec(b"d\xff".to_vec());
        let e = parse(vec!["show".into(), "--store".into(), bad]).unwrap_err();
        assert!(e.to_string().contains("not valid UTF-8"), "{e}");
        assert!(USAGE.contains("arc show --store DIR"));
    }

    const SERVE: [&str; 7] = [
        "serve",
        "--question",
        "q",
        "--store",
        "s",
        "--calibration",
        "c",
    ];

    fn serve(list: &[&str]) -> ServeArgs {
        match parse(args(list)).unwrap() {
            Command::Serve(s) => s,
            other => panic!("not a serve: {other:?}"),
        }
    }

    /// M5/08g G1: the serve's flags, defaults and D53 a's rules (usage errors, exit 2).
    #[test]
    fn serve_usage_errors() {
        let s = serve(&SERVE);
        assert_eq!(s.question, PathBuf::from("q"));
        assert_eq!(s.store, PathBuf::from("s"));
        assert_eq!(s.calibration, PathBuf::from("c"));
        assert_eq!(s.replay, None);
        assert_eq!(s.embedder, EmbedderSource::Gemma);
        assert_eq!(s.embedding_dim, EMBEDDING_DIM);
        assert_eq!(s.max_serve_cost.get().0, 500_000);
        assert!(!s.log_raw_question);
        let mut list = SERVE.to_vec();
        list.extend(["--replay", "r", "--embedding-dim=256", "--log-raw-question"]);
        let s = serve(&list);
        assert_eq!(s.replay, Some(PathBuf::from("r")));
        assert_eq!(s.embedder, EmbedderSource::Recorded);
        assert_eq!(s.embedding_dim, 256);
        assert!(s.log_raw_question);
        // Each required flag is required.
        for (i, flag) in [
            (1, "--question FILE"),
            (3, "--store DIR"),
            (5, "--calibration FILE"),
        ] {
            let mut list = SERVE.to_vec();
            list.drain(i..i + 2);
            assert_eq!(err(args(&list)), format!("missing {flag}"));
        }
        // `--embedder recorded` needs `--replay` (as for build).
        let mut list = SERVE.to_vec();
        list.extend(["--embedder", "recorded"]);
        let e = err(args(&list));
        assert!(e.contains("--replay"), "{e}");
        // Repeats, attached or separated, and non-UTF-8 values.
        for flag in [
            "--question",
            "--store",
            "--calibration",
            "--replay",
            "--embedder",
            "--embedding-dim",
            "--max-serve-cost",
        ] {
            let attached = format!("{flag}=b");
            let mut list = vec!["serve"];
            list.extend([flag, "a", &attached]);
            assert_eq!(err(args(&list)), format!("{flag} given more than once"));
            let mut list = args(&["serve"]);
            list.extend([OsString::from(flag), os(b"\xfe")]);
            let e = err(list);
            assert!(
                e.starts_with(&format!("{flag}: the value is not valid UTF-8")),
                "{e}"
            );
        }
        let mut list = SERVE.to_vec();
        list.extend(["--log-raw-question", "--log-raw-question"]);
        assert_eq!(err(args(&list)), "--log-raw-question given more than once");
        let mut list = SERVE.to_vec();
        list.push("--log-raw-question=yes");
        assert_eq!(err(args(&list)), "--log-raw-question takes no value");
        // A separated value that looks like a flag, and a build-only flag.
        let list = ["serve", "--question", "--store", "s", "--calibration", "c"];
        assert!(err(args(&list)).contains("looks like a flag"));
        let mut list = SERVE.to_vec();
        list.extend(["--source-model", "m"]);
        assert_eq!(err(args(&list)), "unknown flag --source-model");
        // Help, after the values are checked.
        assert_eq!(
            parse(args(&["serve", "--help"])).unwrap(),
            Command::ServeHelp
        );
        assert_eq!(parse(args(&["-h", "serve"])).unwrap(), Command::Help);
        let mut list = SERVE.to_vec();
        list.extend(["--embedding-dim", "7", "--help"]);
        assert!(parse(args(&list)).is_err());
    }

    /// M5/10b2 B7: `--record-fixtures` (at most once, no value) is refused with `--replay`.
    #[test]
    fn serve_record_fixtures_flag_rules() {
        let s = serve(&SERVE);
        assert!(!s.record_fixtures);
        assert_eq!(s.record_embeddings, None);
        let mut list = SERVE.to_vec();
        list.push("--record-fixtures");
        assert!(serve(&list).record_fixtures);
        let mut twice = list.clone();
        twice.push("--record-fixtures");
        assert_eq!(err(args(&twice)), "--record-fixtures given more than once");
        let mut valued = SERVE.to_vec();
        valued.push("--record-fixtures=yes");
        assert_eq!(err(args(&valued)), "--record-fixtures takes no value");
        let mut replay = list.clone();
        replay.extend(["--replay", "r"]);
        let e = err(args(&replay));
        assert!(
            e.contains("--record-fixtures") && e.contains("--replay"),
            "{e}"
        );
        // Also when only help was asked for: the values are checked first.
        replay.push("--help");
        assert!(parse(args(&replay)).is_err());
    }

    /// M5/10b2 B7: `--record-embeddings DIR` (gemma only) is accepted only with
    /// `--record-fixtures`.
    #[test]
    fn serve_record_embeddings_needs_flag() {
        let mut list = SERVE.to_vec();
        list.extend(["--record-embeddings", "e"]);
        let e = err(args(&list));
        assert!(e.contains("--record-fixtures"), "{e}");
        list.push("--record-fixtures");
        let s = serve(&list);
        assert!(s.record_fixtures);
        assert_eq!(s.record_embeddings, Some(PathBuf::from("e")));
        // `recorded` needs `--replay`, which `--record-fixtures` refuses: gemma only.
        let mut recorded = list.clone();
        recorded.extend(["--embedder", "recorded"]);
        assert!(parse(args(&recorded)).is_err());
        recorded.extend(["--replay", "r"]);
        assert!(parse(args(&recorded)).is_err());
        let mut twice = list.clone();
        twice.extend(["--record-embeddings", "f"]);
        assert_eq!(
            err(args(&twice)),
            "--record-embeddings given more than once"
        );
        assert!(SERVE_HELP.contains("--record-fixtures"));
        assert!(SERVE_HELP.contains("--record-embeddings DIR"));
        assert!(USAGE.contains("[--record-fixtures [--record-embeddings DIR]]"));
    }

    /// M5/10b2 B1: serve's `--trace` is parsed as build's (same messages, checked before help).
    #[test]
    fn serve_trace_takes_a_level() {
        assert_eq!(serve(&SERVE).trace, None);
        for (text, level) in [
            ("error", tracing::Level::ERROR),
            ("info", tracing::Level::INFO),
            ("trace", tracing::Level::TRACE),
        ] {
            let mut list = SERVE.to_vec();
            list.extend(["--trace", text]);
            assert_eq!(serve(&list).trace, Some(level), "{text}");
        }
        let mut list = SERVE.to_vec();
        list.extend(["--trace", "loud\u{7}"]);
        assert_eq!(
            err(args(&list)),
            "--trace: unknown level loud\\u{7}; use error, warn, info, debug or trace"
        );
        let mut list = SERVE.to_vec();
        list.extend(["--trace", "info", "--trace=debug"]);
        assert_eq!(err(args(&list)), "--trace given more than once");
        let mut list = SERVE.to_vec();
        list.push("--trace");
        assert_eq!(err(args(&list)), "--trace: missing value");
        assert!(parse(args(&["serve", "--trace", "INFO", "--help"])).is_err());
        assert!(SERVE_HELP.contains("--trace LEVEL") && SERVE_HELP.contains("ARC_TRACE"));
        assert!(USAGE.contains("[--log-raw-question] [--trace LEVEL]"));
    }

    /// M5/10b2 B5 and B9: `--print-tests` is a flag given at most once; `--judge-committee N`
    /// is 1 (the default) or 2, given at most once; anything else is a usage error.
    #[test]
    fn build_print_tests_and_judge_committee() {
        let b = build(&REQUIRED);
        assert!(!b.print_tests);
        assert_eq!(b.judge_committee, 1);
        let mut list = REQUIRED.to_vec();
        list.extend(["--print-tests", "--judge-committee", "2"]);
        let b = build(&list);
        assert!(b.print_tests);
        assert_eq!(b.judge_committee, 2);
        let mut list = REQUIRED.to_vec();
        list.push("--judge-committee=1");
        assert_eq!(build(&list).judge_committee, 1);
        let mut list = REQUIRED.to_vec();
        list.extend(["--print-tests", "--print-tests"]);
        assert_eq!(err(args(&list)), "--print-tests given more than once");
        let mut list = REQUIRED.to_vec();
        list.push("--print-tests=yes");
        assert_eq!(err(args(&list)), "--print-tests takes no value");
        for bad in ["0", "3", "x", "", "01", "+1", "2\u{1b}"] {
            let attached = format!("--judge-committee={bad}");
            let mut list = REQUIRED.to_vec();
            list.push(&attached);
            let e = err(args(&list));
            assert!(e.starts_with("--judge-committee: "), "{bad:?}: {e}");
            assert!(e.contains("is not 1 or 2"), "{bad:?}: {e}");
            assert!(!e.contains('\u{1b}'), "{e}");
        }
        let mut list = REQUIRED.to_vec();
        list.extend(["--judge-committee", "1", "--judge-committee", "2"]);
        assert_eq!(err(args(&list)), "--judge-committee given more than once");
        let mut list = REQUIRED.to_vec();
        list.extend(["--judge-committee", "3", "--help"]);
        assert!(parse(args(&list)).is_err());
        for needle in ["--print-tests", "--judge-committee N"] {
            assert!(BUILD_HELP.contains(needle), "{needle}");
            assert!(
                USAGE.contains(needle.split(' ').next().unwrap()),
                "{needle}"
            );
        }
    }

    #[test]
    fn serve_help_names_its_flags_and_rules() {
        for needle in [
            "--question FILE",
            "--store DIR",
            "--calibration FILE",
            "--replay DIR",
            "--max-serve-cost USD",
            "--log-raw-question",
            "default 0.50",
            "must not be a symlink",
            "ARC_LIVE=1",
            "serve log",
            "130",
        ] {
            assert!(SERVE_HELP.contains(needle), "{needle}");
        }
        assert!(USAGE.contains("arc serve --question FILE --store DIR --calibration FILE"));
        assert!(BUILD_HELP.contains("--source-model ID"));
    }

    /// M5/13c C1: the help names the `difference` lines, where they are printed, and stays true
    /// about the trace and the serve log.
    #[test]
    fn serve_help_names_the_difference_lines() {
        for needle in [
            "On a not-equivalent or equivalence-uncertain fallback, one\n`difference <text>` line",
            "(at most 8, then `differences\nomitted <n>`)",
            "never on stderr or in the serve log's record\nwithout --log-raw-question",
            "T's equivalence differences",
            "never the question, values, answer or replies (those are on stdout)",
        ] {
            assert!(SERVE_HELP.contains(needle), "{needle}");
        }
    }

    /// M5/08g G1, E6: `--max-serve-cost USD` is a plain decimal number that
    /// `MaxServeCost::from_usd` accepts; anything else is a usage error.
    #[test]
    fn max_serve_cost_usage_errors() {
        for (text, micro) in [
            ("0.5", 500_000),
            ("1", 1_000_000),
            ("200", 200_000_000),
            ("0.000001", 1),
            ("12.25", 12_250_000),
        ] {
            let mut list = SERVE.to_vec();
            list.extend(["--max-serve-cost", text]);
            assert_eq!(serve(&list).max_serve_cost.get().0, micro, "{text}");
        }
        for text in [
            "abc", "-1", "+1", "1e-3", "1E2", "inf", "nan", ".5", "5.", "", " 1", "1 ", "0x10",
            "1.2.3", "1,5",
        ] {
            let attached = format!("--max-serve-cost={text}");
            let mut list = SERVE.to_vec();
            list.push(&attached);
            let e = err(args(&list));
            assert!(
                e.starts_with("--max-serve-cost:") && e.contains("not a decimal number"),
                "{text:?}: {e}"
            );
        }
        for text in ["0", "0.0", "0.0000001", "200.000001", "1000"] {
            let mut list = SERVE.to_vec();
            list.extend(["--max-serve-cost", text]);
            let e = err(args(&list));
            assert!(
                e.starts_with(&format!("--max-serve-cost: {text} is refused:")),
                "{text}: {e}"
            );
        }
        let mut list = SERVE.to_vec();
        list.extend(["--max-serve-cost", "1", "--max-serve-cost", "2"]);
        assert_eq!(err(args(&list)), "--max-serve-cost given more than once");
        let mut list = SERVE.to_vec();
        list.extend(["--max-serve-cost", "1\u{1b}[31m"]);
        assert!(!err(args(&list)).contains('\u{1b}'));
    }

    /// M5/08g G3: `--source-model` is D67 b's id pattern and never credential-shaped; a
    /// refused value is never echoed, whatever the reason.
    #[test]
    fn source_model_is_checked_and_never_echoed() {
        let mut list = REQUIRED.to_vec();
        list.extend(["--source-model", "claude-opus-4-1:2025.08_x"]);
        assert_eq!(
            build(&list).source_model.as_deref(),
            Some("claude-opus-4-1:2025.08_x")
        );
        assert_eq!(build(&REQUIRED).source_model, None);
        let long = "m".repeat(65);
        let at_cap = "m".repeat(64);
        let mut list = REQUIRED.to_vec();
        list.extend(["--source-model", &at_cap]);
        assert_eq!(build(&list).source_model.as_deref(), Some(at_cap.as_str()));
        let hf = format!("hf_{}", "a1B2".repeat(5));
        let hf_long = format!("model-HF_{}", "x".repeat(34));
        for bad in [
            "a b",
            "",
            long.as_str(),
            "m\u{7}",
            "mod\u{e8}le",
            "x/y",
            "sk-ant-api03-abc",
            "x-api-key",
            hf.as_str(),
            hf_long.as_str(),
        ] {
            let attached = format!("--source-model={bad}");
            let mut list = REQUIRED.to_vec();
            list.push(&attached);
            let e = err(args(&list));
            assert!(
                e.starts_with("--source-model: the value (not shown)"),
                "{bad:?}: {e}"
            );
            if !bad.is_empty() {
                assert!(!e.contains(bad), "{bad:?} echoed: {e}");
            }
        }
        // Short `hf_` names are not tokens.
        let mut list = REQUIRED.to_vec();
        list.extend(["--source-model", "hf_model-7b"]);
        assert_eq!(build(&list).source_model.as_deref(), Some("hf_model-7b"));
        // The `hf_` boundary, after a prefix (08g review T-m5): 19 letters or digits pass,
        // 20 are a token (literal lengths: the help text documents 20; r5 Codex 3).
        let short = format!("model-hf_{}", "a".repeat(19));
        let mut list = REQUIRED.to_vec();
        list.extend(["--source-model", &short]);
        assert_eq!(build(&list).source_model.as_deref(), Some(short.as_str()));
        let token = format!("model-hf_{}", "a".repeat(20));
        let mut list = REQUIRED.to_vec();
        list.extend(["--source-model", &token]);
        let e = err(args(&list));
        assert!(e.contains("may hold a credential"), "{e}");
        assert!(!e.contains(&token), "{e}");
        // Not echoed as another flag's missing value (08g Codex r1a 2), nor in another
        // subcommand where the flag is unknown, nor before the subcommand, attached or
        // separated (08g Codex r4 C1: the value was taken as the subcommand and named).
        for list in [
            vec!["--source-model", "SYNTHETIC_SENTINEL", "build"],
            vec!["--source-model", "SYNTHETIC_SENTINEL"],
            vec!["--store", "SYNTHETIC_SENTINEL", "serve"],
            vec!["-s", "SYNTHETIC_SENTINEL", "build"],
            vec!["--help", "--source-model", "SYNTHETIC_SENTINEL", "build"],
            vec!["build", "--query", "--source-model=SYNTHETIC_SENTINEL"],
            vec!["build", "--store", "--source-model", "SYNTHETIC_SENTINEL"],
            vec!["serve", "--source-model=SYNTHETIC_SENTINEL"],
            vec!["show", "--source-model=SYNTHETIC_SENTINEL"],
            vec!["--source-model=SYNTHETIC_SENTINEL"],
        ] {
            let e = err(args(&list));
            assert!(!e.contains("SYNTHETIC_SENTINEL"), "{list:?}: {e}");
        }
        // Not echoed when it looks like a flag or is not UTF-8 either.
        let mut list = REQUIRED.to_vec();
        list.extend(["--source-model", "--sk-ant-secret"]);
        let e = err(args(&list));
        assert!(!e.contains("sk-ant-secret"), "{e}");
        let mut list = args(&REQUIRED);
        list.extend([OsString::from("--source-model"), os(b"sk-ant-\xfe")]);
        let e = err(list);
        assert!(!e.contains("sk-ant"), "{e}");
        // Checked before help is answered.
        let mut list = REQUIRED.to_vec();
        list.extend(["--source-model", "a b", "--help"]);
        assert!(parse(args(&list)).is_err());
    }

    const CALIBRATE: [&str; 7] = ["calibrate", "--store", "s", "--dev", "d", "--out", "o"];

    /// M5/10b2 B6: `arc calibrate`'s flags, defaults and D53 a's rules (usage errors, exit 2).
    #[test]
    fn calibrate_usage_errors() {
        let Command::Calibrate(c) = parse(args(&CALIBRATE)).unwrap() else {
            panic!("not a calibrate");
        };
        assert_eq!(
            (c.store, c.dev, c.out),
            ("s".into(), "d".into(), "o".into())
        );
        assert_eq!((c.replay, c.embedder), (None, EmbedderSource::Gemma));
        assert_eq!(
            (c.embedding_dim, c.record_embeddings),
            (EMBEDDING_DIM, None)
        );
        let mut list = CALIBRATE.to_vec();
        list.extend(["--replay", "r", "--embedding-dim", "256"]);
        let Command::Calibrate(c) = parse(args(&list)).unwrap() else {
            panic!("not a calibrate");
        };
        assert_eq!(c.replay, Some(PathBuf::from("r")));
        assert_eq!(
            (c.embedder, c.embedding_dim),
            (EmbedderSource::Recorded, 256)
        );
        let mut list = CALIBRATE.to_vec();
        list.extend(["--record-embeddings", "e"]);
        let Command::Calibrate(c) = parse(args(&list)).unwrap() else {
            panic!("not a calibrate");
        };
        assert_eq!(c.record_embeddings, Some(PathBuf::from("e")));
        for (i, flag) in [(1, "--store DIR"), (3, "--dev FILE"), (5, "--out FILE")] {
            let mut list = CALIBRATE.to_vec();
            list.drain(i..i + 2);
            assert_eq!(err(args(&list)), format!("missing {flag}"));
        }
        let mut list = CALIBRATE.to_vec();
        list.extend(["--replay", "r", "--record-embeddings", "e"]);
        assert!(err(args(&list)).contains("--embedder gemma"));
        let mut list = CALIBRATE.to_vec();
        list.extend(["--embedder", "recorded"]);
        assert!(err(args(&list)).contains("--replay"));
        let mut list = CALIBRATE.to_vec();
        list.extend(["--max-cost", "1"]);
        assert_eq!(err(args(&list)), "unknown flag --max-cost");
        for flag in CALIBRATE_VALUE_FLAGS.map(|f| format!("--{f}")) {
            let attached = format!("{flag}=b");
            let list = ["calibrate", flag.as_str(), "a", attached.as_str()];
            assert_eq!(err(args(&list)), format!("{flag} given more than once"));
            let mut list = args(&["calibrate"]);
            list.extend([OsString::from(&flag), os(b"\xfe")]);
            assert!(err(list).starts_with(&format!("{flag}: the value is not valid UTF-8")));
        }
        assert_eq!(
            parse(args(&["calibrate", "--help"])).unwrap(),
            Command::CalibrateHelp
        );
        assert_eq!(parse(args(&["-h", "calibrate"])).unwrap(), Command::Help);
        // A usage error wins over help.
        assert!(parse(args(&["calibrate", "--help", "--embedding-dim", "7"])).is_err());
    }

    const SOLVE: [&str; 5] = ["solve", "--question", "q", "--out", "o"];

    fn solve(list: &[&str]) -> SolveArgs {
        match parse(args(list)).unwrap() {
            Command::Solve(s) => s,
            other => panic!("not a solve: {other:?}"),
        }
    }

    /// M5/10b2 B8: `arc solve`'s flags; `--max-cost` is parsed as `--max-serve-cost`, default
    /// and maximum $0.50 (`0.51` exit 2).
    #[test]
    fn solve_usage_errors() {
        let s = solve(&SOLVE);
        assert_eq!((s.question, s.out), ("q".into(), "o".into()));
        assert_eq!(s.replay, None);
        assert_eq!(s.max_cost.get().0, 500_000);
        let mut list = SOLVE.to_vec();
        list.extend(["--replay", "r", "--max-cost", "0.25"]);
        let s = solve(&list);
        assert_eq!(s.replay, Some(PathBuf::from("r")));
        assert_eq!(s.max_cost.get().0, 250_000);
        let mut list = SOLVE.to_vec();
        list.extend(["--max-cost=0.5"]);
        assert_eq!(solve(&list).max_cost.get().0, 500_000);
        for (value, want) in [
            (
                "0.51",
                "--max-cost: 0.51 is refused: it must be at most 0.50, arc solve's cap",
            ),
            (
                "1",
                "--max-cost: 1 is refused: it must be at most 0.50, arc solve's cap",
            ),
            (
                "0",
                "--max-cost: 0 is refused: max_serve_cost: it must be a finite amount of at least one micro-dollar",
            ),
            (
                "-1",
                "--max-cost: -1 is not a decimal number of dollars (such as 0.50)",
            ),
            (
                "1e-1",
                "--max-cost: 1e-1 is not a decimal number of dollars (such as 0.50)",
            ),
            (
                "nan",
                "--max-cost: nan is not a decimal number of dollars (such as 0.50)",
            ),
        ] {
            let mut list = SOLVE.to_vec();
            let flag = format!("--max-cost={value}");
            list.push(&flag);
            assert_eq!(err(args(&list)), want, "{value}");
        }
        for (i, flag) in [(1, "--question FILE"), (3, "--out FILE")] {
            let mut list = SOLVE.to_vec();
            list.drain(i..i + 2);
            assert_eq!(err(args(&list)), format!("missing {flag}"));
        }
        for flag in SOLVE_VALUE_FLAGS.map(|f| format!("--{f}")) {
            let attached = format!("{flag}=b");
            let list = ["solve", flag.as_str(), "a", attached.as_str()];
            assert_eq!(err(args(&list)), format!("{flag} given more than once"));
            let mut list = args(&["solve"]);
            list.extend([OsString::from(&flag), os(b"\xfe")]);
            assert!(err(list).starts_with(&format!("{flag}: the value is not valid UTF-8")));
        }
        let mut list = SOLVE.to_vec();
        list.extend(["--embedder", "gemma"]);
        assert_eq!(err(args(&list)), "unknown flag --embedder");
        assert_eq!(parse(args(&["solve", "-h"])).unwrap(), Command::SolveHelp);
        assert!(parse(args(&["solve", "-h", "--max-cost", "0.6"])).is_err());
    }

    /// The usage and both helps name the new subcommands' flags.
    #[test]
    fn calibrate_and_solve_help() {
        for flag in [
            "arc calibrate --store DIR --dev FILE --out FILE",
            "arc solve --question FILE --out FILE",
        ] {
            assert!(USAGE.contains(flag), "{flag}");
        }
        for flag in CALIBRATE_VALUE_FLAGS {
            assert!(CALIBRATE_HELP.contains(&format!("--{flag}")), "{flag}");
        }
        for flag in SOLVE_VALUE_FLAGS {
            assert!(SOLVE_HELP.contains(&format!("--{flag}")), "{flag}");
        }
        assert!(CALIBRATE_HELP.contains("midpoint") && CALIBRATE_HELP.contains("0600"));
        assert!(SOLVE_HELP.contains("ARC_LIVE=1") && SOLVE_HELP.contains("0600"));
    }
}

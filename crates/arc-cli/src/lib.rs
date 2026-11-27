//! `arc`: the CPU-ARC demo CLI (D53).
//!
//! - `arc` prints the resolved role → model table.
//! - `arc build` runs the construction pipeline of paper §2.2.1 ([`arc_build::build_cache`]) on
//!   three input files, on the free replay client (`--replay DIR`) or, only through the live
//!   gating of the M2 budget guard, on the paid client, and prints the outcome or the failure
//!   with every untrusted string escaped ([`arc_build::display_safe`]).
//! - `arc show --store DIR` prints a saved cache without running it (M5/10a, D69 a).
//!
//! `main.rs` only hands the arguments and the environment to [`run`]. Output never panics: a
//! closed stdout or stderr (`arc | head`) is ignored, so the exit code stays 0, 1, 2, 3 or 130.

mod args;
mod build;
mod calibrate;
mod embedder;
mod env;
mod input;
mod serve;
mod show;
mod solve;
mod trace;

use std::ffi::OsString;
use std::io::Write as _;
use std::process::ExitCode;

use arc_build::display_safe;

use crate::args::{BUILD_HELP, CALIBRATE_HELP, Command, SERVE_HELP, SOLVE_HELP, USAGE, parse};
pub use crate::build::build_env;
pub use crate::env::Env;

/// Writes `text` to stdout. A write error (a closed pipe) is ignored: there is nobody left to
/// tell, and it must not become a panic.
fn say(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

/// Writes `text` and a newline to stderr, ignoring a write error as [`say`] does.
pub(crate) fn note(text: &str) {
    let _ = writeln!(std::io::stderr().lock(), "{text}");
}

/// Runs `arc` on `args` (without the program name) and the environment `env`, printing to
/// stdout and stderr. Exit code 0 on success, 1 when a build or its setup failed (or an
/// `ARC_*`/`ANTHROPIC_*` variable is not UTF-8, or `ARC_TRACE` is not a level), 2 on a usage
/// error, 3 when the stop rule says stop for a saved cache (D66), 130 after SIGINT/SIGTERM.
/// A native compile past the compile watchdog's limits does not return: `arc-host` ends the
/// process with SIGKILL (D60 c).
pub fn run(args: Vec<OsString>, env: &Env) -> ExitCode {
    let command = match parse(args) {
        Ok(command) => command,
        Err(e) => {
            note(&format!("arc: {e}\n{USAGE}"));
            return ExitCode::from(2);
        }
    };
    let lookup = |k: &str| env.get(k);
    match command {
        Command::Help => say(USAGE),
        Command::BuildHelp => say(BUILD_HELP),
        Command::ContainerContext(dir) => match arc_host::container::write_context(&dir) {
            Ok(label) => say(&format!(
                "image {}\nlabel {label}\n",
                arc_host::container::IMAGE
            )),
            Err(e) => {
                note(&format!(
                    "arc container-context: {}",
                    display_safe(&e.to_string())
                ));
                return ExitCode::from(1);
            }
        },
        Command::Roles => {
            if let Err(e) = env.check() {
                note(&format!("arc: {e}"));
                return ExitCode::from(1);
            }
            say(&roles(&lookup));
        }
        Command::Build(mut build_args) => {
            let result = env
                .check()
                .and_then(|()| trace::level(build_args.trace, &lookup))
                .map_err(build::RunError::from)
                .and_then(|level| {
                    // D66: the flag, else `ARC_TRACE`; the build's runtime traces at it.
                    build_args.trace = level;
                    build::run(&build_args, &lookup)
                });
            if let Err(e) = result {
                note(&format!("arc build: {}", e.message));
                return ExitCode::from(e.code);
            }
        }
        Command::ServeHelp => say(SERVE_HELP),
        Command::Serve(mut serve_args) => {
            let result = env
                .check()
                .and_then(|()| trace::level(serve_args.trace, &lookup))
                .map_err(build::RunError::from)
                .and_then(|level| {
                    // M5/10b2 B1: as for build, the flag, else `ARC_TRACE`.
                    serve_args.trace = level;
                    serve::run(&serve_args, &lookup)
                });
            if let Err(e) = result {
                note(&format!("arc serve: {}", e.message));
                return ExitCode::from(e.code);
            }
        }
        Command::CalibrateHelp => say(CALIBRATE_HELP),
        Command::Calibrate(calibrate_args) => {
            let result = (env.check().map_err(build::RunError::from))
                .and_then(|()| calibrate::run(&calibrate_args, &lookup));
            if let Err(e) = result {
                note(&format!("arc calibrate: {}", e.message));
                return ExitCode::from(e.code);
            }
        }
        Command::SolveHelp => say(SOLVE_HELP),
        Command::Solve(solve_args) => {
            let result = (env.check().map_err(build::RunError::from))
                .and_then(|()| solve::run(&solve_args, &lookup));
            if let Err(e) = result {
                note(&format!("arc solve: {}", e.message));
                return ExitCode::from(e.code);
            }
        }
        Command::Show(show_args) => {
            let checked = match show_args {
                args::ShowArgs::Help => Ok(()),
                args::ShowArgs::Store(_) => env.check(),
            };
            if let Err(e) = checked.and_then(|()| show::run(&show_args)) {
                note(&format!("arc show: {e}"));
                return ExitCode::from(1);
            }
        }
    }
    ExitCode::SUCCESS
}

/// The role table; model names come from the environment and are escaped.
fn roles(lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let mut lines = vec!["CPU-ARC demo: model roles".to_owned()];
    for role in arc_llm::Role::ALL {
        let model = display_safe(&role.resolve_model(lookup));
        lines.push(format!("  {role} ({role:?}): {model}"));
    }
    lines.push(String::new());
    lines.join("\n")
}

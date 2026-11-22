//! `arc`: the CPU-ARC demo CLI (D53).
//!
//! - `arc` prints the resolved role → model table.
//! - `arc build` runs the construction pipeline of paper §2.2.1 ([`arc_build::build_cache`]) on
//!   three input files, on the free replay client (`--replay DIR`) or, only through the live
//!   gating of the M2 budget guard, on the paid client, and prints the outcome or the failure
//!   with every untrusted string escaped ([`arc_build::display_safe`]).
//!
//! `main.rs` only hands the arguments and the environment to [`run`].

mod args;
mod build;
mod input;

use std::ffi::OsString;
use std::process::ExitCode;

pub use args::{BUILD_HELP, BuildArgs, Command, USAGE, UsageError, parse};
pub use build::{EMBEDDER_NOTICE, build_env, default_store_dir, state_base};
pub use input::{InputError, read_bounded};

/// Runs `arc` on `args` (without the program name) and the environment `lookup`, printing to
/// stdout and stderr. Exit code 0 on success, 1 when a build or its setup failed, 2 on a usage
/// error.
#[allow(clippy::print_stderr, reason = "a CLI reports its errors on stderr")]
pub fn run(args: Vec<OsString>, lookup: &dyn Fn(&str) -> Option<String>) -> ExitCode {
    match parse(args) {
        Ok(Command::Roles) => {
            print_roles(lookup);
            ExitCode::SUCCESS
        }
        Ok(Command::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::BuildHelp) => {
            print!("{BUILD_HELP}");
            ExitCode::SUCCESS
        }
        Ok(Command::Build(build_args)) => match build::run(&build_args, lookup) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("arc build: {message}");
                ExitCode::from(1)
            }
        },
        Err(e) => {
            eprintln!("arc: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn print_roles(lookup: &dyn Fn(&str) -> Option<String>) {
    println!("CPU-ARC demo: model roles");
    for role in arc_llm::Role::ALL {
        let model = role.resolve_model(lookup);
        println!("  {role} ({role:?}): {model}");
    }
}

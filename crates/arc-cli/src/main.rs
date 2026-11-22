//! `arc`: CPU-ARC demo CLI. The logic lives in the `arc_cli` library; see [`arc_cli::run`].

use std::process::ExitCode;

fn main() -> ExitCode {
    arc_cli::run(
        std::env::args_os().skip(1).collect(),
        &arc_cli::Env::from_process(),
    )
}

//! `arc-live-lite-spend`: prints this UTC calendar month's live-lite spend in micro-dollars, one
//! line of digits on stdout (D64; read by `scripts/live-lite` for its $10 monthly cap).
//!
//! The number is the budget guard's own accounting
//! ([`arc_llm::budget::live_lite_month_spend`]) over the per-user ledger
//! ([`arc_llm::budget::default_ledger_path`]), restricted to run ids with the live-lite mark.
//! Read-only: it takes a shared lock, creates nothing and makes no call. It lives in `arc-llm`
//! (not `arc`) so the wrapper builds only this crate's dependencies before a paid run.
//!
//! Exit codes: 0 printed; 6 the ledger is refused (no state directory, a line the guard refuses,
//! an unsafe file, the lock not obtained within the guard's default timeout, an I/O error),
//! with a one-line message on stderr; 64 any argument; 1 stdout could not be written.

use std::io::{self, Write as _};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut err = io::stderr().lock();
    if std::env::args_os().len() > 1 {
        let _ = writeln!(err, "usage: arc-live-lite-spend (takes no arguments)");
        return ExitCode::from(64);
    }
    match arc_llm::budget::live_lite_month_spend() {
        Ok(spent) => match writeln!(io::stdout().lock(), "{}", spent.0) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        Err(e) => {
            let msg = arc_llm::escape::escape_untrusted(&e.to_string());
            let _ = writeln!(err, "arc-live-lite-spend: {msg}");
            ExitCode::from(6)
        }
    }
}

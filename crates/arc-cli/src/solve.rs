//! `arc solve` (M5/10b2 B8, D69 b): one call to the source model S, the request and checks of
//! `arc serve`'s fallback (paper §2.2.2, Figure 1's `serve` falling back to S; D67 d E5), so
//! the showcase can show what S answers before any cache exists.
//!
//! It reuses serve's S path, not a copy: [`ServeBudget`] builds S's request from the client's S
//! role config (the production system prompt, the question as the only user turn), prices its
//! worst case under the cap (E6's check, with B8's own cap of at most $0.50) and sends it once
//! through the client, so a paid call goes through the M2 guard; its reply checks are E5's
//! (`end_turn`, visible text at most 64 KiB, not blank, the answer line rule). A replay is free
//! and not capped by B8's $0.50 (E6's largest cap is used). Nothing is written unless S's reply passed.

use std::io::{self, Write};
use std::path::Path;

use arc_build::BuilderConfig;
use arc_serve::{MaxServeCost, ServeBudget};

use crate::args::SolveArgs;
use crate::build::{RunError, safe_chain, safe_path, settle};
use crate::input::read_bounded;
use crate::serve::{escaped_cut, serve_error_message};

/// Most escaped bytes of the `answer` line's `X` (G2's line cap).
const MAX_ANSWER_LINE: usize = 1024;
/// The cap of a replay: E6's largest (`--max-serve-cost`'s maximum). A replay costs nothing,
/// so B8's $0.50 does not apply to it (spec: replay ignores the cap's money).
const REPLAY_CAP_USD: f64 = 200.0;

/// `arc solve`, printing the answer line on stdout.
pub(crate) fn run(
    args: &SolveArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(), RunError> {
    run_with(args, lookup, &mut io::stdout().lock())
}

/// [`run`] with the answer line written to `out`.
pub(crate) fn run_with(
    args: &SolveArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
    out: &mut dyn Write,
) -> Result<(), RunError> {
    let config = BuilderConfig::default();
    let question = read_bounded(&args.question, config.max_query_bytes).map_err(|e| {
        format!(
            "--question {}: {e}; nothing was sent",
            safe_path(&args.question)
        )
    })?;
    if question.trim().is_empty() {
        return Err(RunError::from(format!(
            "--question {}: the question is blank; nothing was sent",
            safe_path(&args.question)
        )));
    }
    if let Some(dir) = &args.replay
        && !std::fs::metadata(dir).is_ok_and(|m| m.is_dir())
    {
        return Err(RunError::from(format!(
            "--replay {}: not a directory; nothing was sent",
            safe_path(dir)
        )));
    }
    if std::fs::symlink_metadata(&args.out).is_ok() {
        return Err(RunError::from(format!(
            "--out {}: it already exists; it is never overwritten; nothing was sent",
            safe_path(&args.out)
        )));
    }
    // A transcript that could not be written would waste a paid S call (Codex r1 5).
    if !std::fs::metadata(out_parent(&args.out)).is_ok_and(|m| m.is_dir()) {
        return Err(RunError::from(format!(
            "--out {}: its parent is not an existing directory; nothing was sent",
            safe_path(&args.out)
        )));
    }
    let client = crate::build::client(args.replay.as_deref(), lookup)
        .map_err(|e| format!("{e}; nothing was sent"))?;
    // A replay costs nothing: the cap guards money only.
    let cap = match &args.replay {
        Some(_) => MaxServeCost::from_usd(REPLAY_CAP_USD),
        None => Ok(args.max_cost),
    }
    .map_err(|e| serve_error_message(&e))?;
    let budget = ServeBudget::new(cap, &question, &client, &config)
        .map_err(|e| format!("{}; nothing was sent", serve_error_message(&e)))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {}; nothing was sent", safe_chain(&e)))?;
    let answer = runtime.block_on(budget.send_source());
    // The run ends before anything is written, so a recording that could not be saved is an
    // error (as `arc build`), not a transcript that cannot be replayed.
    let finished = runtime.block_on(crate::build::finish(client));
    // Both are reported when both failed (rust r1 m2).
    let answer = settle(
        answer.map_err(|e| format!("the source model: {}", serve_error_message(&e))),
        finished,
        |e| format!("{e}; nothing was written"),
    )?;
    write_new(&args.out, answer.text.as_bytes())
        .map_err(|e| format!("--out {}: {}", safe_path(&args.out), safe_chain(&e)))?;
    let line = match &answer.answer {
        Some(x) => format!("answer {}\n", escaped_cut(x, MAX_ANSWER_LINE)),
        None => "answer none\n".to_owned(),
    };
    match out.write_all(line.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            // Exit 1 leaves nothing behind (B8), so a retry is not refused by `--out`.
            let _ = std::fs::remove_file(&args.out);
            Err(RunError::from(format!(
                "writing the answer failed: {}; nothing was written",
                safe_chain(&e)
            )))
        }
        _ => Ok(()),
    }
}

/// The directory `--out` is created in: its parent, or the current directory for a bare file
/// name (whose `Path::parent()` is `""`, which no `metadata` call accepts).
fn out_parent(out: &Path) -> &Path {
    match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

/// Creates `path` new (`0600`, never following or replacing anything) with `bytes`; a file
/// that could not be written whole is removed.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .inspect_err(|_| {
            let _ = std::fs::remove_file(path);
        })
}

#[cfg(test)]
pub(crate) mod tests;

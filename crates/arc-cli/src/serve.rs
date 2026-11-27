//! `arc serve` (M5/08g, D67 f): answer a question from a built cache (paper §2.2.2 IS1–IS4,
//! Figure 1's `serve`), or from the source model S on a fallback.
//!
//! G1's order: the question and the calibration bytes are read (D53 a; a live serve's
//! calibration through [`read_trusted_bytes`]), `--replay` must be a directory, then D53 d's
//! store-path check and G5's serve-log check; then the embedder (D63), the calibration parsed
//! against the embedder's profile (spec review M3), the client (the live gate, or the free
//! replay client, where a miss is an error), the store key, D58 c's store-vs-key check,
//! [`ServeSession::open`] and [`ServeSession::serve`]. The client and `open` read the same
//! environment lookup (the environment `arc` received), so the `ARC_RECORD` and run cap that
//! `open` checks are the ones the client was built from. Every refusal before the serve sends
//! nothing.
//!
//! G2: the answer goes to stdout ([`output`]); an error to stderr, exit 1; 130 after SIGINT or
//! SIGTERM (D53's handlers; the serve future is dropped). G5's logging: the session logs every
//! serve (F1; raw text only with `--log-raw-question`); an error after the store-path checks
//! and before the serve (the signal handlers, the embedder, the calibration's profile, the
//! client, the store key, the runtime, a refused open) is one `arc_serve::error_record`, with the question's digest only once the
//! store key was read. A store-path refusal (D53 d, G5, D58 c, `open`'s overlap check) writes
//! no record, nor does a usage, environment or input-file error. A log that cannot be written
//! is printed on stderr and changes neither the answer nor the exit code (F3, F4).

mod demo;
mod output;

use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use arc_build::{BuilderConfig, CacheStore, StoreKey, display_safe};
use arc_core::ContextConfig;
use arc_host::HostConfig;
use arc_serve::{
    Calibration, CalibrationError, LogSetting, Logged, OpenError, ServeEnv, ServeLog, ServeSession,
    Serving, error_record,
};

use crate::args::ServeArgs;
use crate::build::{
    INTERRUPTED, RunError, SignalText, Signals, check_store_holds_no_key, check_store_path,
    check_store_vs_serve_log, safe_chain, safe_path, until_stopped,
};
use crate::embedder::{Choice, ServeSetup};
use crate::input::{read_bounded, read_bounded_bytes, read_trusted_bytes};
use crate::note;
use output::{Report, write_report};
pub(crate) use output::{escaped_cut, serve_error_message};

/// What `arc serve` read before the store-path checks.
#[derive(Debug)]
pub(crate) struct ServeInputs {
    /// The question (at most the builder's `max_query_bytes`).
    pub(crate) question: String,
    /// The calibration file's bytes (at most `arc_serve::MAX_CALIBRATION_BYTES`), parsed only
    /// once the embedder's profile is known (spec review M3).
    pub(crate) calibration: Vec<u8>,
}

/// What [`run_with`] runs with besides the arguments and the environment: the serve log's
/// directory (`None`: no state directory, no log), the store-key step, the signal source and
/// the embedder setup. [`run`] passes this user's; tests a temp directory, a key in a temp
/// directory (never the user's), a scripted first signal and an embedder without weights.
pub(crate) struct Hooks<'a> {
    pub(crate) serve_log: Option<&'a Path>,
    pub(crate) key: &'a dyn Fn() -> Result<StoreKey, String>,
    pub(crate) signals: Signals<'a>,
    pub(crate) embedder: ServeSetup<'a>,
}

/// `arc serve`'s signal lines (D53's handlers).
const SERVE_SIGNALS: SignalText = SignalText {
    stopping: "arc serve: stopping; press Ctrl-C again to exit now",
    again: serve_again,
};

fn serve_again(second: &str) -> String {
    format!(
        "arc serve: {second} again: exiting now; a running guest may keep going in the \
         background until its limits stop it"
    )
}

/// `arc serve` in G1's order, with this user's serve-log directory, store key, signal
/// handlers and embedder, printing the answer on stdout.
pub(crate) fn run(
    args: &ServeArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(), RunError> {
    let log = crate::build::user_serve_log_dir();
    let key = || StoreKey::user().map_err(|e| format!("store key: {}", safe_chain(&e)));
    let signals = || crate::build::watch_signals_with(SERVE_SIGNALS);
    let hooks = Hooks {
        serve_log: log.as_deref(),
        key: &key,
        signals: &signals,
        embedder: &crate::embedder::setup_serve,
    };
    run_with(args, lookup, &hooks, &mut io::stdout())
}

/// Where G5's error records go: the serve log, unless G5 found it unresolvable (or there is
/// none), and the question they describe.
struct ErrorLog<'a> {
    log: Option<ServeLog>,
    question: &'a str,
}

impl ErrorLog<'_> {
    /// `message` as the run's error after appending one error record with `code` (the digest
    /// when `key` was read); a record that cannot be written is printed and changes nothing.
    fn refuse(&self, code: &'static str, key: Option<&StoreKey>, message: String) -> RunError {
        if let Some(log) = &self.log {
            let max = BuilderConfig::default().max_query_bytes;
            if let Err(e) = log.append(&error_record(code, self.question, key, max)) {
                note(&log_failure_line(&e));
            }
        }
        RunError::from(message)
    }
}

/// The stderr line of a log that could not be written (F4): escaped, never `Debug`.
fn log_failure_line(e: &arc_serve::LogError) -> String {
    format!(
        "arc serve: the serve log was not written: {}",
        safe_chain(e)
    )
}

/// What the runtime part of the serve ended with.
enum Ran {
    /// `open` refused.
    Refused(OpenError),
    /// The serve ran (answered or not); with `--record-fixtures`, how ending the client's run
    /// went (a fixture that could not be written fails the serve, B7).
    Served(Box<Serving>, Result<(), String>),
}

/// [`run`] with its hooks injected, the answer written to `out`.
pub(crate) fn run_with(
    args: &ServeArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
    hooks: &Hooks<'_>,
    out: &mut dyn Write,
) -> Result<(), RunError> {
    let inputs = read_inputs(args)?;
    if args.record_fixtures {
        check_recording_env(lookup)?;
        note(RECORD_FIXTURES_WARNING);
    }
    check_store_path(&args.store)?;
    // G5: a proven overlap, a `..` or an unresolvable store refuses (no log record); a log
    // path that cannot be resolved means serving without a log (F3, F4; Codex spec M2).
    let log_failure = check_store_vs_serve_log(&args.store, hooks.serve_log)?;
    if let Some(why) = &log_failure {
        note(&format!("arc serve: the serve log is not written: {why}"));
    }
    let log = match (&log_failure, hooks.serve_log) {
        (None, Some(dir)) => Some(ServeLog::in_dir(dir)),
        _ => None,
    };
    let errors = ErrorLog {
        log: log.clone(),
        question: &inputs.question,
    };
    let signals = (hooks.signals)().map_err(|e| {
        let message = format!("signal handlers: {}; nothing was sent", safe_chain(&e));
        errors.refuse("signals", None, message)
    })?;
    let first_signal = Mutex::new(signals);
    let poll = || {
        let mut rx = first_signal.lock().unwrap_or_else(PoisonError::into_inner);
        rx.try_recv().ok()
    };
    // A first signal that arrived during a later setup step wins over that step's error
    // (exit 130, D53), once the error's record is written.
    let or_interrupted = |e: RunError| match poll() {
        Some(name) => RunError {
            message: format!("interrupted ({name}) during the setup; nothing was sent"),
            code: INTERRUPTED,
        },
        None => e,
    };
    // D63: the embedder first, so missing or tampered weights stop the serve with nothing sent.
    let choice = Choice {
        source: args.embedder,
        replay: args.replay.as_deref(),
        dim: args.embedding_dim,
        record: args.record_embeddings.as_deref(),
    };
    let selected = (hooks.embedder)(&choice, &args.store, lookup);
    if let Some(name) = poll() {
        return Err(RunError {
            message: format!(
                "interrupted ({name}) while the embedder was set up; nothing was sent"
            ),
            code: INTERRUPTED,
        });
    }
    let selected =
        selected.map_err(|e| errors.refuse("embedder", None, format!("{e}; nothing was sent")))?;
    note(&selected.line);
    // D1 against the loaded embedder's profile, before the client (spec review M3).
    let calibration = Calibration::parse(&inputs.calibration, selected.identity.profile())
        .map_err(|e| {
            let message = format!(
                "--calibration {}: {}; nothing was sent",
                safe_path(&args.calibration),
                display_safe(&e.to_string())
            );
            if matches!(e, CalibrationError::ProfileMismatch { .. }) {
                errors.refuse("calibration-profile", None, message)
            } else {
                RunError::from(message)
            }
        })
        .map_err(or_interrupted)?;
    let client = crate::build::client(args.replay.as_deref(), lookup)
        .map_err(|e| errors.refuse("client", None, format!("{e}; nothing was sent")))
        .map_err(or_interrupted)?;
    let key = (hooks.key)()
        .map_err(|e| errors.refuse("store-key", None, format!("{e}; nothing was sent")))
        .map_err(or_interrupted)?;
    check_store_holds_no_key(&args.store, &key)
        .map_err(RunError::from)
        .map_err(or_interrupted)?;
    let env = ServeEnv {
        client,
        embedder: selected.embedder,
        embedder_identity: selected.identity,
        host: HostConfig::default(),
        context: ContextConfig::default(),
        config: BuilderConfig::default(),
        calibration,
        max_serve_cost: args.max_serve_cost,
        log: log.map(|log| LogSetting {
            log,
            raw: args.log_raw_question,
        }),
        record_fixtures: args.record_fixtures,
    };
    let first_signal = first_signal
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    let opened = Opened {
        env,
        key,
        first_signal,
    };
    open_serve_print(args, lookup, opened, &errors, out)
}

/// What the serve opens with once every check before `open` passed.
struct Opened {
    env: ServeEnv,
    key: StoreKey,
    first_signal: tokio::sync::oneshot::Receiver<&'static str>,
}

/// `open` and the serve on a runtime of their own, until the first signal (then exit 130),
/// then G2's output or error.
fn open_serve_print(
    args: &ServeArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
    opened: Opened,
    errors: &ErrorLog<'_>,
    out: &mut dyn Write,
) -> Result<(), RunError> {
    let Opened {
        env,
        key,
        first_signal,
    } = opened;
    // M5/10b2 B1 (D66): `--trace` / `ARC_TRACE` for this invocation only, on the calling
    // thread and every thread of its runtime (workers and blocking tasks: IS1's scoring, a
    // dispatch), as `arc build`'s.
    let dispatch = crate::trace::dispatch(args.trace);
    let runtime = crate::trace::runtime(dispatch.clone()).map_err(|e| {
        let message = format!("tokio runtime: {}; nothing was sent", safe_chain(&e));
        errors.refuse("runtime", Some(&key), message)
    })?;
    let store = CacheStore::new(&args.store, key.clone());
    let ran = crate::trace::scoped(dispatch.as_ref(), || {
        runtime.block_on(async {
            let stop = async move {
                match first_signal.await {
                    Ok(signal) => signal,
                    // The signal thread is gone: nothing can stop the serve any more.
                    Err(_) => std::future::pending().await,
                }
            };
            let serve = open_and_serve(store, env, lookup, errors.question, args.record_fixtures);
            until_stopped(Box::pin(serve), stop).await
        })
    });
    // Waits for the serve's blocking tasks (a guest run ends under its own limits).
    drop(runtime);
    match ran {
        Err(signal) => Err(RunError {
            message: format!("interrupted ({signal})"),
            code: INTERRUPTED,
        }),
        Ok(Ran::Refused(e)) => {
            let message = format!(
                "opening the cache in {}: {}; nothing was sent",
                safe_path(&args.store),
                safe_chain(&e)
            );
            // `open`'s own store-vs-log refusal is a store-path refusal: no record (G5).
            Err(match e {
                OpenError::LogStore(_) => RunError::from(message),
                e => errors.refuse(e.code(), Some(&key), message),
            })
        }
        Ok(Ran::Served(serving, finished)) => finish(*serving, finished, out),
    }
}

/// Opens the session and serves the question once (E1, E2). With `record` (B7), the client's
/// run is ended once the session is dropped, so a fixture that could not be written is an error.
async fn open_and_serve(
    store: CacheStore,
    env: ServeEnv,
    lookup: &dyn Fn(&str) -> Option<String>,
    question: &str,
    record: bool,
) -> Ran {
    let client = record.then(|| Arc::clone(&env.client));
    let session = match ServeSession::open(store, env, |k: &str| lookup(k)).await {
        Ok(session) => session,
        Err(e) => return Ran::Refused(e),
    };
    if session.source_differs() {
        note(
            "arc serve: note: the source model (or its fallback chain) differs from the one the \
             cache's manifest declares (or the manifest declares none)",
        );
    }
    let serving = session.serve(question).await;
    drop(session);
    let finished = match client {
        Some(client) => crate::build::finish(client).await,
        None => Ok(()),
    };
    Ran::Served(Box::new(serving), finished)
}

/// G2 and F4: the log's outcome on stderr (never the exit code's business), then the answer
/// on `out` (exit 0) or the error (exit 1). The serve's [`arc_serve::Trace`] is never printed
/// (A16); `--trace` prints only the content-free spans (B1).
fn finish(
    serving: Serving,
    finished: Result<(), String>,
    out: &mut dyn Write,
) -> Result<(), RunError> {
    // The log's note comes first, whatever the recording's end says (rust r1 m1).
    if let Logged::Failed(e) = &serving.log {
        note(&log_failure_line(e));
    }
    let served = crate::build::settle(
        serving.result.map_err(|e| serve_error_message(&e)),
        finished,
        |e| format!("the answer is not printed: {e}"),
    )?;
    match write_report(&Report::from(&served), out) {
        // The reader went away (`arc serve … | head`): nothing left to tell it.
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(RunError::from(format!(
            "writing the answer failed: {}",
            safe_chain(&e)
        ))),
        _ => Ok(()),
    }
}

/// M5/10b2 B7 (D67 d E1's amendment): `--record-fixtures` records only a committed showcase
/// question, byte for byte ([`demo::DEMO_QUESTIONS`], compiled in). Any other question is
/// refused right after the question is read, before anything else is read or sent, and never
/// echoed.
fn check_record_fixtures(question: &str) -> Result<(), String> {
    if demo::is_demo_question(question.as_bytes()) {
        return Ok(());
    }
    Err(
        "--record-fixtures records only the committed showcase questions \
         (demo/showcase/variants/*.txt, built into arc), byte for byte; this question is not \
         one of them; nothing was sent"
            .to_owned(),
    )
}

/// B7: `--record-fixtures` is for recording, so it needs `ARC_RECORD=1` (Codex r2a 5: without
/// it the serve would run paid and record nothing).
fn check_recording_env(lookup: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
    if lookup(arc_llm::client::RECORD_ENV)
        .as_deref()
        .map(str::trim)
        == Some("1")
    {
        return Ok(());
    }
    Err("--record-fixtures needs ARC_RECORD=1 (and ARC_FIXTURES_DIR); nothing was sent".to_owned())
}

/// B7's stderr warning, printed once when `--record-fixtures` is accepted.
const RECORD_FIXTURES_WARNING: &str = "arc serve: warning: --record-fixtures: this serve records \
     its model calls, raw question included, into ARC_FIXTURES_DIR (and with \
     --record-embeddings its vectors); the serve log's raw part still follows \
     --log-raw-question alone";

/// Reads the question and the calibration (D53 a: bounded, regular files) and checks that
/// `--replay` names a directory. A live serve reads the calibration through
/// [`read_trusted_bytes`] (G1 calibration trust; Codex spec M6, B5); a replay serve, free,
/// skips those checks.
fn read_inputs(args: &ServeArgs) -> Result<ServeInputs, String> {
    let question = read_bounded(&args.question, BuilderConfig::default().max_query_bytes)
        .map_err(|e| format!("--question {}: {e}", safe_path(&args.question)))?;
    if args.record_fixtures {
        check_record_fixtures(&question)?;
    }
    let cap = arc_serve::MAX_CALIBRATION_BYTES;
    let calibration = match &args.replay {
        Some(_) => read_bounded_bytes(&args.calibration, cap),
        None => read_trusted_bytes(&args.calibration, cap),
    }
    .map_err(|e| {
        let trust = if e.is_trust() {
            " (a live serve trusts the calibration only when nobody else could have written \
             it)"
        } else {
            ""
        };
        format!(
            "--calibration {}: {e}{trust}; nothing was sent",
            safe_path(&args.calibration)
        )
    })?;
    if let Some(dir) = &args.replay
        && !std::fs::metadata(dir).is_ok_and(|m| m.is_dir())
    {
        return Err(format!("--replay {}: not a directory", safe_path(dir)));
    }
    Ok(ServeInputs {
        question,
        calibration,
    })
}

#[cfg(test)]
mod tests;

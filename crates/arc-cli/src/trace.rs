//! `arc build --trace <level>`, `arc serve --trace <level>` (M5/10b2 B1) and
//! `ARC_TRACE=<level>` (D66): the one `tracing` subscriber,
//! installed only when asked. It writes the spans and events of the workspace's own crates
//! (`arc_*`) at the chosen level to stderr, without ANSI colour, with each span's busy and idle
//! time on its close line (`FmtSpan::CLOSE`, the per-phase timings); dependencies' events
//! (hyper, reqwest, h2, wasmtime, cranelift) are never shown. Without the flag or the variable
//! nothing is installed and nothing is printed. The subscriber is scoped to one `arc build` or
//! `arc serve` invocation (the calling thread and every thread of its runtime), never process-global.

use tracing::{Dispatch, Level, Subscriber};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::{Layer as _, Registry};

thread_local! {
    /// A runtime thread's default-subscriber guard, dropped when the thread stops.
    static THREAD_DEFAULT: std::cell::RefCell<Option<tracing::dispatcher::DefaultGuard>> =
        const { std::cell::RefCell::new(None) };
}

/// The variable that turns tracing on for `arc build` and `arc serve`.
pub(crate) const TRACE_ENV: &str = "ARC_TRACE";

/// The levels `--trace` and `ARC_TRACE` take, in order.
pub(crate) const LEVELS: &str = "error, warn, info, debug or trace";

/// The crates whose spans and events are shown (the workspace's own; `arc_serve` added by
/// M5/10b2 B1, D69 b).
const OURS: [&str; 7] = [
    "arc_build",
    "arc_cli",
    "arc_core",
    "arc_embed",
    "arc_host",
    "arc_llm",
    "arc_serve",
];

/// A level as `--trace` or `ARC_TRACE` spells it (lowercase only).
pub(crate) fn parse_level(text: &str) -> Option<Level> {
    match text {
        "error" => Some(Level::ERROR),
        "warn" => Some(Level::WARN),
        "info" => Some(Level::INFO),
        "debug" => Some(Level::DEBUG),
        "trace" => Some(Level::TRACE),
        _ => None,
    }
}

/// The level to trace at: `--trace` if given, else `ARC_TRACE` (empty counts as unset), else
/// none. An invalid `ARC_TRACE` is an environment error naming the variable, never its value
/// (D53's environment rule); an invalid flag was already a usage error.
pub(crate) fn level(
    flag: Option<Level>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<Level>, String> {
    if flag.is_some() {
        return Ok(flag);
    }
    match lookup(TRACE_ENV).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(value) => parse_level(&value).map(Some).ok_or_else(|| {
            format!("environment variable {TRACE_ENV} must be one of {LEVELS} (or unset)")
        }),
    }
}

/// The subscriber at `level`, writing to `writer`: targets whose crate (the part before the
/// first `::`) is exactly one of ours, at `level` or above, no ANSI, span close lines with
/// their busy and idle time. The `fmt` layer prints field values as they are: every field must
/// be a fixed name, a count or a checked id (D66 A9).
pub(crate) fn subscriber<W>(level: Level, writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    let ours = filter_fn(move |meta| {
        let krate = meta.target().split("::").next().unwrap_or_default();
        *meta.level() <= level && OURS.contains(&krate)
    });
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .with_span_events(FmtSpan::CLOSE)
        .with_filter(ours);
    Registry::default().with(layer)
}

/// The stderr subscriber at `level`, if one.
pub(crate) fn dispatch(level: Option<Level>) -> Option<Dispatch> {
    level.map(|level| Dispatch::new(subscriber(level, std::io::stderr)))
}

/// A multi-thread runtime whose threads (workers and the blocking pool) trace to `dispatch`
/// for their whole life; without one, they trace nowhere.
pub(crate) fn runtime(dispatch: Option<Dispatch>) -> std::io::Result<tokio::runtime::Runtime> {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.enable_all();
    if let Some(dispatch) = dispatch {
        // The thread's default from its start until it stops with the runtime.
        builder
            .on_thread_start(move || {
                let guard = tracing::dispatcher::set_default(&dispatch);
                THREAD_DEFAULT.with(|g| *g.borrow_mut() = Some(guard));
            })
            .on_thread_stop(|| THREAD_DEFAULT.with(|g| drop(g.borrow_mut().take())));
    }
    builder.build()
}

/// Runs `f` on this thread with `dispatch` as its default, if one.
pub(crate) fn scoped<T>(dispatch: Option<&Dispatch>, f: impl FnOnce() -> T) -> T {
    match dispatch {
        Some(dispatch) => tracing::dispatcher::with_default(dispatch, f),
        None => f(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn captured(level: Level, f: impl FnOnce()) -> String {
        let out = Captured::default();
        let writer = out.clone();
        let sub = subscriber(level, move || writer.clone());
        tracing::subscriber::with_default(sub, f);
        String::from_utf8(out.0.lock().unwrap().clone()).unwrap()
    }

    #[test]
    fn levels_are_the_five_lowercase_names() {
        let ok = [
            ("error", Level::ERROR),
            ("warn", Level::WARN),
            ("info", Level::INFO),
            ("debug", Level::DEBUG),
            ("trace", Level::TRACE),
        ];
        for (text, level) in ok {
            assert_eq!(parse_level(text), Some(level));
        }
        for bad in ["", "INFO", "Info", "loud", "warning", " info", "2"] {
            assert_eq!(parse_level(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_flag_wins_and_an_empty_variable_is_unset() {
        let env = |value: &'static str| move |k: &str| (k == TRACE_ENV).then(|| value.to_owned());
        assert_eq!(level(None, &|_| None), Ok(None));
        assert_eq!(level(None, &env("")), Ok(None));
        assert_eq!(level(None, &env("debug")), Ok(Some(Level::DEBUG)));
        assert_eq!(
            level(Some(Level::INFO), &env("debug")),
            Ok(Some(Level::INFO))
        );
        // The flag wins even over an invalid variable.
        assert_eq!(
            level(Some(Level::WARN), &env("loud")),
            Ok(Some(Level::WARN))
        );
        let e = level(None, &env("loud-SECRET")).unwrap_err();
        assert!(e.contains(TRACE_ENV), "{e}");
        assert!(!e.contains("loud") && !e.contains("SECRET"), "{e}");
    }

    #[test]
    fn only_our_crates_at_the_level_without_ansi_with_close_times() {
        let text = captured(Level::INFO, || {
            let span = tracing::info_span!(target: "arc_build::driver", "build");
            span.in_scope(|| {
                tracing::info!(target: "arc_build::implement", "OURS-INFO");
                tracing::info!(target: "arc_serve::flow", "SERVE-INFO");
                tracing::error!(target: "arc_server", "SERVE-PREFIX-ERROR");
                tracing::debug!(target: "arc_build::implement", "OURS-DEBUG");
                tracing::warn!(target: "hyper::proto", "HYPER-WARN");
                tracing::error!(target: "wasmtime", "WASMTIME-ERROR");
                tracing::error!(target: "reqwest::connect", "REQWEST-ERROR");
                tracing::error!(target: "h2", "H2-ERROR");
                tracing::error!(target: "cranelift_codegen", "CRANELIFT-ERROR");
                tracing::error!(target: "arcane", "OTHER-ERROR");
                // Exact crate names, not prefixes (security n1).
                tracing::error!(target: "arc_llm_evil", "PREFIX-ERROR");
                tracing::error!(target: "arc_buildx::y", "PREFIX-MODULE-ERROR");
            });
            let dep = tracing::error_span!(target: "hyper", "dep_span");
            dep.in_scope(|| {});
        });
        assert!(text.contains("OURS-INFO"), "{text}");
        assert!(text.contains("SERVE-INFO"), "{text}");
        assert!(!text.contains("OURS-DEBUG"), "{text}");
        for theirs in [
            "HYPER-WARN",
            "WASMTIME-ERROR",
            "REQWEST-ERROR",
            "H2-ERROR",
            "CRANELIFT-ERROR",
            "OTHER-ERROR",
            "PREFIX-ERROR",
            "PREFIX-MODULE-ERROR",
            "SERVE-PREFIX-ERROR",
            "dep_span",
        ] {
            assert!(!text.contains(theirs), "{theirs}: {text}");
        }
        let close = text
            .lines()
            .find(|l| l.contains("build: arc_build::driver: close"));
        let close = close.unwrap_or_else(|| panic!("no close line: {text}"));
        assert!(
            close.contains("time.busy=") && close.contains("time.idle="),
            "{close}"
        );
        assert!(!text.contains('\u{1b}'), "ANSI escapes: {text:?}");
        // At `trace`, debug events of ours are shown; dependencies' still are not.
        let text = captured(Level::TRACE, || {
            tracing::debug!(target: "arc_llm::client", "OURS-DEBUG");
            tracing::trace!(target: "arc_host", "OURS-TRACE");
            tracing::error!(target: "hyper", "HYPER-ERROR");
        });
        assert!(
            text.contains("OURS-DEBUG") && text.contains("OURS-TRACE"),
            "{text}"
        );
        assert!(!text.contains("HYPER-ERROR"), "{text}");
    }

    /// Codex 8: each invocation traces at its own level, on the calling thread, the runtime's
    /// workers and its blocking pool, and nothing stays installed for the next one.
    #[test]
    fn each_invocation_traces_at_its_own_level_only() {
        let run = |level: Option<Level>| {
            let out = Captured::default();
            let writer = out.clone();
            let dispatch = level.map(|l| Dispatch::new(subscriber(l, move || writer.clone())));
            let rt = runtime(dispatch.clone()).unwrap();
            scoped(dispatch.as_ref(), || {
                rt.block_on(async {
                    tracing::info!(target: "arc_build", "MAIN-INFO");
                    tracing::warn!(target: "arc_build", "MAIN-WARN");
                    let worker = tokio::spawn(async {
                        tracing::info!(target: "arc_build", "WORKER-INFO");
                    });
                    worker.await.unwrap();
                    let blocking = tokio::task::spawn_blocking(|| {
                        tracing::warn!(target: "arc_build", "BLOCKING-WARN");
                    });
                    blocking.await.unwrap();
                });
            });
            drop(rt);
            out
        };
        let text = |c: &Captured| String::from_utf8(c.0.lock().unwrap().clone()).unwrap();
        let first = run(Some(Level::INFO));
        let shown = text(&first);
        for e in ["MAIN-INFO", "MAIN-WARN", "WORKER-INFO", "BLOCKING-WARN"] {
            assert!(shown.contains(e), "{e}: {shown}");
        }
        let unset = run(None);
        assert!(unset.0.lock().unwrap().is_empty());
        let warn = run(Some(Level::WARN));
        let shown = text(&warn);
        assert!(
            shown.contains("MAIN-WARN") && shown.contains("BLOCKING-WARN"),
            "{shown}"
        );
        assert!(!shown.contains("INFO"), "{shown}");
        assert_eq!(
            text(&first).matches("MAIN-INFO").count(),
            1,
            "the first stayed"
        );
    }
}

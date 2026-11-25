//! `arc build --trace <level>` and `ARC_TRACE=<level>` (D66): the one `tracing` subscriber,
//! installed only when asked. It writes the spans and events of the workspace's own crates
//! (`arc_*`) at the chosen level to stderr, without ANSI colour, with each span's busy and idle
//! time on its close line (`FmtSpan::CLOSE`, the per-phase timings); dependencies' events
//! (hyper, reqwest, h2, wasmtime, cranelift) are never shown. Without the flag or the variable
//! nothing is installed and nothing is printed.

use tracing::Level;
use tracing::Subscriber;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::{Layer as _, Registry};

/// The variable that turns tracing on for every `arc` subcommand that runs a build.
pub(crate) const TRACE_ENV: &str = "ARC_TRACE";

/// The levels `--trace` and `ARC_TRACE` take, in order.
pub(crate) const LEVELS: &str = "error, warn, info, debug or trace";

/// The crates whose spans and events are shown (the workspace's own).
const OURS: [&str; 6] = [
    "arc_build",
    "arc_cli",
    "arc_core",
    "arc_embed",
    "arc_host",
    "arc_llm",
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

/// The subscriber at `level`, writing to `writer`: the `arc_*` crates only, no ANSI, span close
/// lines with their busy and idle time.
pub(crate) fn subscriber<W>(level: Level, writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
{
    let targets = Targets::new().with_targets(OURS.map(|t| (t, level)));
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .with_span_events(FmtSpan::CLOSE)
        .with_filter(targets);
    Registry::default().with(layer)
}

/// Installs the stderr subscriber at `level` for the rest of the process. A subscriber already
/// installed (a test process) is kept.
pub(crate) fn install(level: Level) {
    let _ = tracing::subscriber::set_global_default(subscriber(level, std::io::stderr));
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
                tracing::debug!(target: "arc_build::implement", "OURS-DEBUG");
                tracing::warn!(target: "hyper::proto", "HYPER-WARN");
                tracing::error!(target: "wasmtime", "WASMTIME-ERROR");
                tracing::error!(target: "reqwest::connect", "REQWEST-ERROR");
                tracing::error!(target: "h2", "H2-ERROR");
                tracing::error!(target: "cranelift_codegen", "CRANELIFT-ERROR");
                tracing::error!(target: "arcane", "OTHER-ERROR");
            });
            let dep = tracing::error_span!(target: "hyper", "dep_span");
            dep.in_scope(|| {});
        });
        assert!(text.contains("OURS-INFO"), "{text}");
        assert!(!text.contains("OURS-DEBUG"), "{text}");
        for theirs in [
            "HYPER-WARN",
            "WASMTIME-ERROR",
            "REQWEST-ERROR",
            "H2-ERROR",
            "CRANELIFT-ERROR",
            "OTHER-ERROR",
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
}

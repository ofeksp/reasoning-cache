//! Which process created a build container (D60 d, M5/02b D2): every probe and build container
//! carries [`super::KIND_LABEL`] and [`super::CREATOR_LABEL`] `<pid>@<start>`, this process's
//! id and its start time, so a later run can tell an `arc` that is gone (its container is a
//! leftover) from one still running, even when the pid was reused (another start time).
//!
//! The start time is the kernel's: Linux field 22 of `/proc/<pid>/stat` (clock ticks since
//! boot), macOS `ps -o lstart= -p <pid>` (seconds), each turned into one word. When it cannot
//! be read, the label says `unknown`, and a creator whose pid is alive then always counts as
//! alive.

use std::sync::OnceLock;

/// The start time written when it cannot be read.
pub(crate) const UNKNOWN: &str = "unknown";
/// How long the macOS `ps` call may take.
#[cfg(not(target_os = "linux"))]
const PS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// This process's creator label value, `<pid>@<start>`, read once.
pub(crate) fn this_process() -> &'static str {
    static ME: OnceLock<String> = OnceLock::new();
    ME.get_or_init(|| {
        let pid = std::process::id();
        let start = start_time(pid).unwrap_or_else(|| UNKNOWN.to_owned());
        format!("{pid}@{start}")
    })
}

/// A creator label value split into its pid and start time; `None` for anything malformed (a
/// container with such a label is treated as unlabelled and left alone).
pub(crate) fn parse(label: &str) -> Option<(u32, &str)> {
    let (pid, start) = label.split_once('@')?;
    let pid: u32 = pid.parse().ok()?;
    let word = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic() && b != b'@');
    (pid > 0 && word(start)).then_some((pid, start))
}

/// Whether the process that wrote `label` is still running: its pid exists (or cannot be
/// signalled for want of permission) and its start time is the labelled one, or either start
/// time is unknown. Fail closed: only a pid that does not exist, or a live pid whose known start
/// time differs (a reused pid), is a dead creator. A malformed label counts as alive.
pub(crate) fn alive(label: &str) -> bool {
    let Some((pid, start)) = parse(label) else {
        return true;
    };
    let Some(raw) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return true;
    };
    match rustix::process::test_kill_process(raw) {
        Err(rustix::io::Errno::SRCH) => false,
        _ => match start_time(pid) {
            Some(now) => start == UNKNOWN || now == start,
            None => true,
        },
    }
}

/// The start time of process `pid` as one word, or `None` if it cannot be read.
#[cfg(target_os = "linux")]
pub(crate) fn start_time(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name (field 2) may hold spaces and parentheses: count after the last `)`.
    let rest = &stat[stat.rfind(')')? + 1..];
    let ticks = rest.split_whitespace().nth(19)?;
    ticks
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| ticks.to_owned())
}

/// The start time of process `pid` as one word, or `None` if it cannot be read.
#[cfg(not(target_os = "linux"))]
pub(crate) fn start_time(pid: u32) -> Option<String> {
    use super::runner::{Bounds, Call, End, RealRunner, Runner};
    let call = Call {
        program: "/bin/ps".into(),
        args: ["-o", "lstart=", "-p", &pid.to_string()]
            .iter()
            .map(Into::into)
            .collect(),
        env: Vec::new(),
    };
    let bounds = Bounds {
        timeout: PS_TIMEOUT,
        stdout_cap: 256,
        stderr_cap: 256,
    };
    let never = std::sync::atomic::AtomicBool::new(false);
    let End::Exited {
        code: Some(0),
        stdout,
        ..
    } = RealRunner.run(&call, None, bounds, &never)
    else {
        return None;
    };
    let text = String::from_utf8(stdout).ok()?;
    let words: Vec<&str> = text.split_whitespace().collect();
    let ok = !words.is_empty()
        && words
            .iter()
            .all(|w| w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b':'));
    ok.then(|| words.join("_"))
}

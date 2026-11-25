//! Resident memory of a process group, for the build's RSS watchdog (D40), and of this
//! process, for the compile watchdog (D60 c). Linux reads `/proc/<pid>/stat`; macOS (and other
//! Unixes) run `/bin/ps`. A process that exits while it is being read is skipped.

use std::io;

/// Where the measurement comes from (named in the error when it fails).
#[cfg(target_os = "linux")]
pub(crate) const SOURCE: &str = "/proc";
/// Where the measurement comes from (named in the error when it fails).
#[cfg(not(target_os = "linux"))]
pub(crate) const SOURCE: &str = "/bin/ps";

/// The summed resident set size, in bytes, of every process whose process group is `pgid`.
#[cfg(target_os = "linux")]
pub(crate) fn group_rss(pgid: i32) -> io::Result<u64> {
    let page = u64::try_from(rustix::param::page_size()).unwrap_or(4096);
    let mut total = 0_u64;
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let name = entry.file_name();
        if !name.as_encoded_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        // Gone since `read_dir`: skip.
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if let Some((group, pages)) = parse_stat(&stat)
            && group == pgid
        {
            total = total.saturating_add(pages.saturating_mul(page));
        }
    }
    Ok(total)
}

/// `(pgrp, rss pages)` from a `/proc/<pid>/stat` line: fields 5 and 24, counted after the
/// `comm` field, which is parenthesised and may contain spaces and parentheses.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_stat(stat: &str) -> Option<(i32, u64)> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // `rest` starts at field 3 (state).
    Some((fields.get(2)?.parse().ok()?, fields.get(21)?.parse().ok()?))
}

/// The summed RSS (bytes) of `pgid`'s processes in `ps -o pgid=,rss=` output (RSS in KiB).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn sum_ps(output: &str, pgid: i32) -> u64 {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let group: i32 = fields.next()?.parse().ok()?;
            let kib: u64 = fields.next()?.parse().ok()?;
            (group == pgid).then_some(kib.saturating_mul(1024))
        })
        .fold(0, u64::saturating_add)
}

/// Longest a measurement of [`self_rss`] may take before it fails (the compile watchdog then
/// ends the process, D60 c).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) const SELF_RSS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// The resident set size, in bytes, of this process alone (the compile watchdog, D60 c).
#[cfg(target_os = "linux")]
pub(crate) fn self_rss() -> io::Result<u64> {
    let page = u64::try_from(rustix::param::page_size()).unwrap_or(4096);
    let stat = std::fs::read_to_string("/proc/self/stat")?;
    let (_, pages) =
        parse_stat(&stat).ok_or_else(|| io::Error::other("unparseable /proc/self/stat"))?;
    Ok(pages.saturating_mul(page))
}

/// The resident set size, in bytes, of this process alone (the compile watchdog, D60 c):
/// `ps -o rss= -p <pid>`, killed and an error after [`SELF_RSS_TIMEOUT`].
#[cfg(not(target_os = "linux"))]
pub(crate) fn self_rss() -> io::Result<u64> {
    let pid = rustix::process::getpid().as_raw_nonzero().get().to_string();
    kib_from(SOURCE, &["-o", "rss=", "-p", &pid], SELF_RSS_TIMEOUT)
}

/// Runs `program` with `args` and a cleared environment and reads one size in KiB from its
/// stdout, as bytes; the program is killed and the call is `TimedOut` after `timeout`.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn kib_from(
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> io::Result<u64> {
    use std::io::Read as _;
    let mut child = std::process::Command::new(program)
        .args(args)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    };
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout.read_to_string(&mut out)?;
    }
    if !status.success() {
        return Err(io::Error::other(format!("ps failed: {status}")));
    }
    out.trim()
        .parse::<u64>()
        .map(|kib| kib.saturating_mul(1024))
        .map_err(|_| io::Error::other("unparseable ps output"))
}

/// [`group_rss`] for the host build's poll loop (M5/02b B2, Codex M4), never held longer
/// than `timeout`: Linux reads `/proc` as [`group_rss`] does; macOS runs the same `ps` through
/// [`stdout_of`], killed and `TimedOut` after `timeout`. The compile watchdog's measurement
/// ([`self_rss`]) and [`group_rss`] are unchanged.
#[cfg(target_os = "linux")]
pub(crate) fn group_rss_bounded(pgid: i32, _timeout: std::time::Duration) -> io::Result<u64> {
    group_rss(pgid)
}

/// The summed resident set size, in bytes, of every process whose process group is `pgid`, for
/// the host build's poll loop (M5/02b B2, Codex M4): `ps -A -o pgid=,rss=` through
/// [`stdout_of`], killed and `TimedOut` after `timeout` (before M5/02b it had no timeout). The
/// compile watchdog's measurement ([`self_rss`], [`kib_from`]) is unchanged.
#[cfg(not(target_os = "linux"))]
pub(crate) fn group_rss_bounded(pgid: i32, timeout: std::time::Duration) -> io::Result<u64> {
    let out = stdout_of(SOURCE, &["-A", "-o", "pgid=,rss="], timeout)?;
    Ok(sum_ps(&out, pgid))
}

/// Runs `program` with `args` and a cleared environment and returns its stdout, read on a
/// thread (so a long listing cannot fill the pipe and stall it); the program is killed and the
/// call is `TimedOut` after `timeout`; a non-zero exit is an error (M5/02b).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn stdout_of(
    program: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> io::Result<String> {
    use std::io::Read as _;
    let mut child = std::process::Command::new(program)
        .args(args)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let reader = child.stdout.take().map(|mut stdout| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            stdout.read_to_end(&mut out).map(|_| out)
        })
    });
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    };
    let out = match reader.map(std::thread::JoinHandle::join) {
        Some(Ok(read)) => String::from_utf8_lossy(&read?).into_owned(),
        Some(Err(_)) => return Err(io::Error::other("the output reader panicked")),
        None => String::new(),
    };
    if !status.success() {
        return Err(io::Error::other(format!("{program} failed: {status}")));
    }
    Ok(out)
}

//! Resident memory of a process group, for the build's RSS watchdog (D40). Linux reads
//! `/proc/<pid>/stat`; macOS (and other Unixes) run `/bin/ps -A -o pgid=,rss=`. A process
//! that exits while it is being read is skipped.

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

/// The summed resident set size, in bytes, of every process whose process group is `pgid`.
#[cfg(not(target_os = "linux"))]
pub(crate) fn group_rss(pgid: i32) -> io::Result<u64> {
    let out = std::process::Command::new(SOURCE)
        .args(["-A", "-o", "pgid=,rss="])
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!("ps failed: {}", out.status)));
    }
    Ok(sum_ps(&String::from_utf8_lossy(&out.stdout), pgid))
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

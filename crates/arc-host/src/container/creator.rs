//! Which process created a build container (D60 d, M5/02b D2): every probe and build container
//! carries [`super::KIND_LABEL`] and [`super::CREATOR_LABEL`] `<pid>@<start>@<domain>`: this
//! process's id, its start time, and the identity of the pid namespace and host boot that pid
//! belongs to. A later run in the same domain can tell an `arc` that is gone (its container is
//! a leftover) from one still running, even when the pid was reused (another start time). A
//! container from another domain (another pid namespace, host or boot sharing the engine) is
//! never judged, so never removed.
//!
//! The start time is the kernel's: Linux field 22 of `/proc/<pid>/stat` (clock ticks since
//! boot), macOS `ps -o lstart= -p <pid>` (seconds), each turned into one word. The domain is
//! 16 hex digits of a SHA-256 over: Linux, the pid namespace (`/proc/self/ns/pid`) and the
//! boot id (`/proc/sys/kernel/random/boot_id`); macOS (one pid namespace per host; the
//! engine is local), `kern.bootsessionuuid` alone (`sysctl`; not the host name, which changes
//! with the network and would orphan earlier containers). Anything that cannot be read is `unknown`: an unknown start
//! time makes a live pid count as alive, and with an unknown domain nothing is removed.

use std::sync::OnceLock;
use std::time::Duration;

use sha2::{Digest as _, Sha256};

/// A start time or domain that could not be read.
pub(crate) const UNKNOWN: &str = "unknown";
/// How long one `ps` or `sysctl` call may take (macOS).
#[cfg_attr(target_os = "linux", allow(dead_code))]
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// This process's creator label value, `<pid>@<start>@<domain>`, read once.
pub(crate) fn this_process() -> &'static str {
    static ME: OnceLock<String> = OnceLock::new();
    ME.get_or_init(|| {
        let pid = std::process::id();
        let start = start_time(pid).unwrap_or_else(|| UNKNOWN.to_owned());
        format!("{pid}@{start}@{}", domain().unwrap_or(UNKNOWN))
    })
}

/// This process's domain (pid namespace and host boot), read once; `None` if unknown.
pub(crate) fn domain() -> Option<&'static str> {
    static DOMAIN: OnceLock<Option<String>> = OnceLock::new();
    DOMAIN
        .get_or_init(|| {
            let parts = domain_parts()?;
            let mut h = Sha256::new();
            h.update(b"arc-creator-domain-v1\0");
            for part in parts {
                h.update((part.len() as u64).to_be_bytes());
                h.update(part.as_bytes());
            }
            Some(hex::encode(h.finalize())[..16].to_owned())
        })
        .as_deref()
}

/// A creator label split into its pid, start time and domain; `None` for anything malformed
/// (a container with such a label is treated as unlabelled and left alone).
pub(crate) fn parse(label: &str) -> Option<(u32, &str, &str)> {
    let mut parts = label.split('@');
    let (pid, start, domain) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let pid: u32 = pid.parse().ok()?;
    let word = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic());
    (pid > 0 && word(start) && word(domain)).then_some((pid, start, domain))
}

/// Whether `label`'s creator is in this process's domain, which must be known: only then can
/// its pid be checked here.
pub(crate) fn same_domain(label: &str) -> bool {
    match (parse(label), domain()) {
        (Some((_, _, theirs)), Some(ours)) => theirs == ours,
        _ => false,
    }
}

/// Whether the process that wrote `label` is still running, judged in this pid namespace: its
/// pid exists (or cannot be signalled for want of permission) and its start time is the
/// labelled one, or either start time is unknown. Fail closed: only a pid that does not exist,
/// or a live pid whose known start time differs (a reused pid), is a dead creator. A malformed
/// label counts as alive. The caller checks [`same_domain`] first.
pub(crate) fn alive(label: &str) -> bool {
    let Some((pid, start, _)) = parse(label) else {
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
    let pid = pid.to_string();
    let text =
        crate::rss::stdout_of("/bin/ps", &["-o", "lstart=", "-p", &pid], CALL_TIMEOUT).ok()?;
    let words: Vec<&str> = text.split_whitespace().collect();
    let ok = !words.is_empty()
        && words
            .iter()
            .all(|w| w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b':'));
    ok.then(|| words.join("_"))
}

/// What identifies this process's pid namespace and host boot (Linux).
#[cfg(target_os = "linux")]
fn domain_parts() -> Option<Vec<String>> {
    let ns = std::fs::read_link("/proc/self/ns/pid").ok()?;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let parts = vec![ns.to_string_lossy().into_owned(), boot.trim().to_owned()];
    parts.iter().all(|p| !p.is_empty()).then_some(parts)
}

/// What identifies this boot (macOS: one pid namespace per host, and the engine is local).
#[cfg(not(target_os = "linux"))]
fn domain_parts() -> Option<Vec<String>> {
    let args = ["-n", "kern.bootsessionuuid"];
    let text = crate::rss::stdout_of("/usr/sbin/sysctl", &args, CALL_TIMEOUT).ok()?;
    let parts: Vec<String> = text.lines().map(|l| l.trim().to_owned()).collect();
    (parts.len() == 1 && parts.iter().all(|p| !p.is_empty())).then_some(parts)
}

#[cfg(test)]
mod tests {
    /// Reviewer-tests round 2, m6: the domain is read from this host, not a constant: Linux
    /// hashes the pid namespace (`pid:[<inode>]`) and the boot id (two distinct non-empty
    /// parts); macOS the boot session UUID. Run on Linux too (CI).
    #[test]
    fn domain_parts_name_this_host_and_boot() {
        let parts = super::domain_parts().expect("domain parts");
        assert!(parts.iter().all(|p| !p.is_empty()), "{parts:?}");
        #[cfg(target_os = "linux")]
        {
            assert_eq!(parts.len(), 2, "{parts:?}");
            assert!(parts[0].starts_with("pid:["), "{parts:?}");
            let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
            assert_eq!(parts[1], boot.trim());
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert_eq!(parts.len(), 1, "{parts:?}");
            // A UUID: 36 characters, hex and four dashes.
            assert_eq!(parts[0].len(), 36, "{parts:?}");
            assert_eq!(parts[0].matches('-').count(), 4, "{parts:?}");
            assert!(parts[0].chars().all(|c| c == '-' || c.is_ascii_hexdigit()));
        }
    }
}

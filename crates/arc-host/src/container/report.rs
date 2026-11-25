//! What comes back from a container, parsed as untrusted input (D60): the build's reply
//! (M5/02 B6, B7, B8) and the probe's report (A8).

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::{CONTAINER_ENV, Limits, PIDS, REPLY_HEADER_MAX, tail};
use crate::HostError;
use crate::guest_build::redacted_tail;

/// A build's reply status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    Failed,
    /// cargo succeeded without the component.
    Missing,
}

/// A well-formed reply: the status, the OOM kill count (`None`: the container could not read
/// it) and the body.
#[derive(Debug)]
pub(crate) struct Reply<'a> {
    pub(crate) status: Status,
    pub(crate) oom: Option<u64>,
    pub(crate) body: &'a [u8],
}

/// An engine fault (B7): never compiler output.
pub(crate) fn engine(what: &str, code: Option<i32>, stderr: &[u8]) -> HostError {
    HostError::ContainerEngine(format!(
        "{what} (exit status {code:?}); the engine could not run the build: {}",
        tail(stderr)
    ))
}

/// The header of `stdout`: `ARC-REPLY <status> <oom> <len>` within the first
/// [`REPLY_HEADER_MAX`] bytes, then the rest.
fn header(stdout: &[u8]) -> Option<(Status, Option<u64>, u64, &[u8])> {
    let newline = stdout
        .iter()
        .take(REPLY_HEADER_MAX)
        .position(|&b| b == b'\n')?;
    let text = std::str::from_utf8(&stdout[..newline]).ok()?;
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    let rest = text.strip_prefix("ARC-REPLY ")?;
    let [status, oom, len] = rest.split(' ').collect::<Vec<_>>()[..] else {
        return None;
    };
    let status = match status {
        "ok" => Status::Ok,
        "failed" => Status::Failed,
        "missing" => Status::Missing,
        _ => return None,
    };
    let oom = match oom {
        "unknown" => None,
        n => Some(number(n)?),
    };
    Some((status, oom, number(len)?, &stdout[newline + 1..]))
}

/// The reply in a run's stdout (B6, B7): one header, exactly the declared bytes, a clean exit;
/// a component larger than `max_wasm` is `BuildOutputTooLarge` with its declared size;
/// anything else is an engine fault.
pub(crate) fn parse_reply<'a>(
    code: Option<i32>,
    stdout: &'a [u8],
    stderr: &[u8],
    limits: &Limits,
) -> Result<Reply<'a>, HostError> {
    let Some((status, oom, len, body)) = header(stdout) else {
        let what = if stdout.is_empty() {
            "no reply"
        } else {
            "malformed reply"
        };
        return Err(engine(what, code, stderr));
    };
    if status == Status::Ok && len > limits.max_wasm {
        return Err(HostError::BuildOutputTooLarge {
            what: "component",
            size: len,
            max: limits.max_wasm,
        });
    }
    if body.len() as u64 != len {
        let what = if (body.len() as u64) < len {
            "truncated reply"
        } else {
            "trailing bytes after the reply"
        };
        return Err(engine(what, code, stderr));
    }
    if code != Some(0) || (status != Status::Ok && len != 0) {
        return Err(engine("unexpected reply", code, stderr));
    }
    Ok(Reply { status, oom, body })
}

/// The outcome of a stdout overflow: a header declaring a component over the cap is
/// `BuildOutputTooLarge`; anything else is an engine fault (B6, B7).
pub(crate) fn overflow(stdout: &[u8], limits: &Limits) -> HostError {
    match header(stdout) {
        Some((Status::Ok, _, len, _)) if len > limits.max_wasm => HostError::BuildOutputTooLarge {
            what: "component",
            size: len,
            max: limits.max_wasm,
        },
        _ => engine("reply over its cap", None, b""),
    }
}

/// The outcome of a build whose runtime CLI exited (B6 to B8). An OOM kill wins: a count in
/// the reply decides alone (the engine is not asked); only when the reply has no count
/// (`unknown`) or no valid reply came is `engine_oom` (the engine's `.State.OOMKilled`, read
/// before removal) asked. An unknown OOM state is an engine fault.
pub(crate) fn classify(
    code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
    limits: &Limits,
    engine_oom: impl FnOnce() -> Option<bool>,
) -> Result<Vec<u8>, HostError> {
    let reply = parse_reply(code, stdout, stderr, limits);
    let oom = match reply.as_ref().map(|r| r.oom) {
        Ok(Some(kills)) => Some(kills > 0),
        Ok(None) | Err(_) => engine_oom(),
    };
    if oom == Some(true) {
        return Err(HostError::ContainerOutOfMemory {
            limit: limits.memory,
        });
    }
    let reply = reply?;
    if oom.is_none() {
        return Err(engine(
            "the OOM state of the build is unknown",
            code,
            stderr,
        ));
    }
    outcome(&reply, stderr, limits)
}

/// A well-formed reply without an OOM kill, as the build's result (B6, B7).
pub(crate) fn outcome(
    reply: &Reply<'_>,
    stderr: &[u8],
    limits: &Limits,
) -> Result<Vec<u8>, HostError> {
    match reply.status {
        Status::Failed => Err(HostError::GuestBuild(format!(
            "cargo build -p cache-fn (container): failed\n…{}",
            escape_log(&redacted_tail(stderr, Vec::new(), limits.max_log))
        ))),
        Status::Ok if reply.body.starts_with(b"\0asm") => Ok(reply.body.to_vec()),
        Status::Ok | Status::Missing => Err(HostError::MissingArtifact(PathBuf::from(
            "<container>/cache_fn.wasm",
        ))),
    }
}

/// `log` with every control character except newline and tab escaped (B9).
pub(crate) fn escape_log(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    for c in log.chars() {
        if c.is_control() && c != '\n' && c != '\t' {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// Mount points a build container may have (A8, B2): the root, the two tmpfs, the files every
/// engine writes into `/etc`, podman's `/run/.containerenv`, and under `/proc`, `/sys` and
/// `/dev` only [`ENGINE_MOUNTS`]. Anything else (a volume, podman's `mounts.conf` secrets, any
/// other mount in those trees) is a refusal (D60 d, M5/02b D3).
fn mount_allowed(point: &str) -> bool {
    let exact = [
        "/",
        "/scratch",
        "/tmp",
        "/etc/hosts",
        "/etc/hostname",
        "/etc/resolv.conf",
        "/run/.containerenv",
    ];
    exact.contains(&point) || ENGINE_MOUNTS.contains(&point)
}

/// The engines' own mounts under `/proc`, `/sys` and `/dev` (D60 d, M5/02b D3; sources there):
/// the base mounts and docker's (moby `oci/defaults.go`) and podman's (containers/common
/// `pkg/config` defaults) masked and read-only paths, the devices rootless podman bind-mounts
/// (the OCI runtime spec's default devices), and every one the 02a/02b colima runs recorded.
pub(crate) const ENGINE_MOUNTS: [&str; 32] = [
    // Base mounts (docker and podman; all recorded on colima).
    "/proc",
    "/dev",
    "/dev/pts",
    "/dev/mqueue",
    "/dev/shm",
    "/sys",
    "/sys/fs/cgroup",
    // Read-only paths (docker; podman adds `/proc/asound`).
    "/proc/bus",
    "/proc/fs",
    "/proc/irq",
    "/proc/sys",
    "/proc/sysrq-trigger",
    "/proc/asound",
    // Masked paths (docker and podman).
    "/proc/acpi",
    "/proc/interrupts",
    "/proc/kcore",
    "/proc/keys",
    "/proc/latency_stats",
    "/proc/timer_list",
    "/proc/timer_stats",
    "/proc/sched_debug",
    "/proc/scsi",
    "/sys/firmware",
    "/sys/devices/virtual/powercap",
    // Masked paths (podman only).
    "/sys/fs/selinux",
    "/sys/dev/block",
    // Default devices bind-mounted by rootless podman (OCI runtime spec, "Default Devices").
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
    "/dev/tty",
];

/// Checks the probe's report (A8): every fact must be present and in force; unknown, repeated
/// or unparseable lines are a refusal. `cpus` is the CPU limit the run was given.
pub(crate) fn check_probe(out: &str, l: &Limits, cpus: u64) -> Result<(), String> {
    let (facts, rlimits) = parse_probe(out)?;
    check_facts(&facts, l, cpus)?;
    let as_bytes = l.as_kib().saturating_mul(1024);
    for (name, soft, hard) in [
        ("cpu", l.cpu_seconds, l.cpu_seconds.saturating_add(5)),
        ("fsize", l.file_size, l.file_size),
        ("as", as_bytes, as_bytes),
        ("core", 0, 0),
    ] {
        if rlimits.get(name).copied() != Some(format!("{soft} {hard}").as_str()) {
            return Err(format!(
                "rlimit {name} is {:?}, not {soft} {hard}",
                rlimits.get(name)
            ));
        }
    }
    Ok(())
}

/// The probe's facts and rlimits, after its line format, mounts and environment names were
/// checked.
type Probe<'a> = (BTreeMap<&'a str, &'a str>, BTreeMap<&'a str, &'a str>);

fn parse_probe(out: &str) -> Result<Probe<'_>, String> {
    let mut facts: BTreeMap<&str, &str> = BTreeMap::new();
    let mut rlimits: BTreeMap<&str, &str> = BTreeMap::new();
    let (mut env, mut ended) = (Vec::new(), false);
    for line in out.lines() {
        if ended {
            return Err("probe output after its end".to_owned());
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        match key {
            "end" | "env-ok" if value.is_empty() => {
                ended |= key == "end";
                if key == "env-ok" && facts.insert(key, "").is_some() {
                    return Err("probe repeats env-ok".to_owned());
                }
            }
            "env" => env.push(value),
            "mount" => {
                if !mount_allowed(value) {
                    return Err(format!(
                        "the container has a mount at {:?}",
                        escape_log(value)
                    ));
                }
            }
            "rlimit" => {
                let (name, v) = value.split_once(' ').unwrap_or((value, ""));
                if rlimits.insert(name, v).is_some() {
                    return Err(format!("probe repeats rlimit {name}"));
                }
            }
            "uid" | "net" | "rootfs" | "memory.max" | "memory.swap.max" | "pids.max"
            | "cpu.max" | "swaptotal" => {
                if facts.insert(key, value).is_some() {
                    return Err(format!("probe repeats {key}"));
                }
            }
            _ => return Err(format!("unexpected probe line {:?}", escape_log(line))),
        }
    }
    if !ended {
        return Err("the probe output is incomplete".to_owned());
    }
    if !facts.contains_key("env-ok") || !env.contains(&"PATH") {
        return Err("the probe could not read the container's environment".to_owned());
    }
    if let Some(extra) = env.iter().find(|n| !CONTAINER_ENV.contains(n)) {
        return Err(format!(
            "the container environment holds {:?}, outside the fixed list",
            escape_log(extra)
        ));
    }
    Ok((facts, rlimits))
}

/// The single-valued facts of a probe report, against the limits (A8).
fn check_facts(facts: &BTreeMap<&str, &str>, l: &Limits, cpus: u64) -> Result<(), String> {
    let get =
        |k: &str| (facts.get(k).copied()).ok_or_else(|| format!("the probe did not report {k}"));
    let num = |k: &str| {
        get(k).and_then(|v| {
            v.parse::<u64>()
                .map_err(|_| format!("{k} is {v:?}, not a limit"))
        })
    };
    if get("uid")?
        .parse::<u32>()
        .map_err(|_| "the probe could not read its uid".to_owned())?
        == 0
    {
        return Err("the build runs as root".to_owned());
    }
    if get("net")? != "lo" {
        return Err(format!(
            "network interfaces {:?}, not only loopback",
            get("net")?
        ));
    }
    if get("rootfs")? != "ro" {
        return Err("the root filesystem is mounted read-write".to_owned());
    }
    if !(1..=l.memory).contains(&num("memory.max")?) {
        return Err(format!(
            "memory limit {} not {}",
            num("memory.max")?,
            l.memory
        ));
    }
    if get("memory.swap.max")? != "0" && get("swaptotal")? != "0" {
        return Err("swap beyond the memory limit is possible".to_owned());
    }
    if !(1..=PIDS).contains(&num("pids.max")?) {
        return Err(format!("process limit {} not {PIDS}", num("pids.max")?));
    }
    let cpu = get("cpu.max")?;
    let quota = cpu
        .split_once(' ')
        .and_then(|(q, p)| Some((q.parse::<u64>().ok()?, p.parse::<u64>().ok()?)));
    if !quota.is_some_and(|(q, p)| q > 0 && p > 0 && q <= cpus.saturating_mul(p)) {
        return Err(format!("CPU quota {cpu:?} not at most {cpus} CPUs"));
    }
    Ok(())
}

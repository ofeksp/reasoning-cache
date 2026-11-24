//! The runtime CLI behind the crate-private [`Runner`] trait (D60): every container
//! interaction is one bounded run of `docker`/`podman`, so tests script a fake and need no
//! engine.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::guest_build::read_tail;

/// One runtime CLI invocation: the canonical program, its argv and its **whole** environment
/// (nothing is inherited, B3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Call {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) env: Vec<(OsString, OsString)>,
}

/// Bounds of one run: past `timeout` or `stdout_cap` bytes on stdout the CLI is killed;
/// stderr is drained throughout and only its last `stderr_cap` bytes are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub(crate) timeout: Duration,
    pub(crate) stdout_cap: usize,
    pub(crate) stderr_cap: usize,
}

/// How a run ended.
#[derive(Debug)]
pub(crate) enum End {
    /// The CLI exited (`code` is `None` after a signal) with at most `stdout_cap` bytes.
    Exited {
        code: Option<i32>,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    /// Past the timeout; the CLI was killed.
    TimedOut,
    /// The CLI exited, but a process outside its group held its output open past [`DRAIN`]:
    /// the engine's or the runtime's fault, never the build's (security review i3).
    OutputHeld,
    /// More than `stdout_cap` bytes on stdout; the CLI was killed. `stdout` is the first
    /// `stdout_cap` bytes.
    Overflow { stdout: Vec<u8> },
    /// The cancel flag was set (before the start or during the run); the CLI was killed.
    Cancelled,
    /// The CLI could not be started or waited for.
    Io(std::io::Error),
}

/// Runs the container runtime's CLI. [`RealRunner`] is the only implementation outside tests;
/// crate-private, so nothing outside the crate can replace it.
pub(crate) trait Runner: Send + Sync + std::fmt::Debug {
    /// Runs `call`. With `stdin`, those bytes are written first and stdin is then held open
    /// until the run ends (its close tells the container the client is gone, C3); without,
    /// stdin is `/dev/null`. `cancel` is checked before the start and polled during the run.
    fn run(&self, call: &Call, stdin: Option<&[u8]>, bounds: Bounds, cancel: &AtomicBool) -> End;
}

/// How often the CLI's exit, the cancel flag and the deadline are checked (the pipes are read
/// by their own threads at full speed).
const TICK: Duration = Duration::from_millis(20);
/// How long the output may stay open after the CLI exited; past it the run is
/// [`End::OutputHeld`] and the reader threads are left to end when the pipe closes.
pub(crate) const DRAIN: Duration = Duration::from_secs(5);

/// The real [`Runner`]: the CLI in its own process group (so a Ctrl-C at the terminal reaches
/// `arc` only), from `/`, with exactly the call's environment; stdout and stderr are read by
/// threads (stdout up to its cap plus one byte, stderr through `read_tail`), stdin is written
/// by a thread that then holds it open until the call returns.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RealRunner;

/// `call` as a command: its own process group, from `/`, exactly its environment, piped output
/// and stdin piped when `piped_stdin`, else `/dev/null`.
fn command(call: &Call, piped_stdin: bool) -> Command {
    let mut cmd = Command::new(&call.program);
    cmd.args(&call.args)
        .env_clear()
        .envs(call.env.iter().map(|(k, v)| (k, v)))
        .current_dir("/")
        .stdin(if piped_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    cmd
}

/// Reads at most `cap + 1` bytes of `r` on a thread (one more than `cap` is an overflow).
fn read_prefix(r: impl Read + Send + 'static, cap: usize) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let _ = r.take(cap as u64 + 1).read_to_end(&mut kept);
        kept
    })
}

/// The thread's result if it has finished, else `None` (never blocks).
fn finished(h: &mut Option<JoinHandle<Vec<u8>>>) -> Option<Vec<u8>> {
    if h.as_ref().is_some_and(JoinHandle::is_finished) {
        h.take().and_then(|h| h.join().ok())
    } else {
        None
    }
}

impl Runner for RealRunner {
    fn run(&self, call: &Call, stdin: Option<&[u8]>, bounds: Bounds, cancel: &AtomicBool) -> End {
        if cancel.load(Ordering::Relaxed) {
            return End::Cancelled;
        }
        let mut child = match command(call, stdin.is_some()).spawn() {
            Ok(child) => child,
            Err(e) => return End::Io(e),
        };
        let pid = rustix::process::Pid::from_child(&child);
        // The writer holds stdin open until `_hold` is dropped at the end of this function.
        let (_hold, release) = std::sync::mpsc::channel::<()>();
        if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let bytes = bytes.to_vec();
            std::thread::spawn(move || {
                let _ = pipe.write_all(&bytes);
                let _ = release.recv();
            });
        }
        let mut out = child
            .stdout
            .take()
            .map(|r| read_prefix(r, bounds.stdout_cap));
        let mut err = child.stderr.take().map(|r| read_tail(r, bounds.stderr_cap));
        let (mut stdout, mut stderr) = (None, None);
        let start = Instant::now();
        let deadline = start.checked_add(bounds.timeout).unwrap_or(start);
        let mut drain_until: Option<Instant> = None;
        let stop = loop {
            stdout = stdout.or_else(|| finished(&mut out));
            stderr = stderr.or_else(|| finished(&mut err));
            if let Some(bytes) = stdout.as_mut().filter(|b| b.len() > bounds.stdout_cap) {
                bytes.truncate(bounds.stdout_cap);
                break Some(End::Overflow {
                    stdout: std::mem::take(bytes),
                });
            }
            if drain_until.is_none() {
                use rustix::process::{WaitId, WaitIdOptions, waitid};
                let opts = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
                match waitid(WaitId::Pid(pid), opts) {
                    Ok(Some(_)) => {
                        drain_until = Instant::now().checked_add(DRAIN).or(Some(deadline));
                    }
                    Ok(None) => {}
                    Err(e) => break Some(End::Io(e.into())),
                }
            }
            if drain_until.is_some() && out.is_none() && err.is_none() {
                break None;
            }
            if cancel.load(Ordering::Relaxed) {
                break Some(End::Cancelled);
            }
            let now = Instant::now();
            if drain_until.is_some_and(|d| now >= d) {
                break Some(End::OutputHeld);
            }
            if now >= deadline {
                break Some(End::TimedOut);
            }
            std::thread::sleep(TICK);
        };
        // Unreaped until here, so the group id is still ours: anything left in the group goes.
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        let _ = child.kill();
        let status = child.wait();
        match (stop, status) {
            (Some(end), _) => end,
            (None, Err(e)) => End::Io(e),
            (None, Ok(status)) => End::Exited {
                code: status.code(),
                stdout: stdout.unwrap_or_default(),
                stderr: stderr.unwrap_or_default(),
            },
        }
    }
}

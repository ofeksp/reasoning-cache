//! The runtime CLI behind the crate-private [`Runner`] trait (D60): every container
//! interaction is one bounded run of `docker`/`podman`, so tests script a fake and need no
//! engine.

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
    /// Past the timeout (or a process still held the output open past it); the CLI was killed.
    TimedOut,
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

/// Longest sleep of the polling loop.
const TICK: Duration = Duration::from_millis(20);
/// How long the output may stay open after the CLI exited (a helper outside its process group
/// holding a pipe); past it, or past the deadline, the run is [`End::TimedOut`].
const DRAIN: Duration = Duration::from_secs(5);

/// The real [`Runner`]: the CLI in its own process group (so a Ctrl-C at the terminal reaches
/// `arc` only), from `/`, with exactly the call's environment. One thread: the pipes are
/// non-blocking and pumped by the polling loop, so nothing outlives the call.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RealRunner;

/// A non-blocking pipe being drained into `kept`.
struct Pipe<R> {
    pipe: Option<R>,
    kept: Vec<u8>,
}

impl<R: Read> Pipe<R> {
    /// Reads what is available. `cap`: stop at more than `cap` bytes (returns true, overflow);
    /// `tail`: keep only the last `tail` bytes.
    fn pump(&mut self, cap: Option<usize>, tail: usize) -> bool {
        let mut buf = [0u8; 8192];
        while let Some(pipe) = &mut self.pipe {
            match pipe.read(&mut buf) {
                Ok(0) => self.pipe = None,
                Ok(n) => {
                    self.kept.extend_from_slice(&buf[..n]);
                    if let Some(cap) = cap
                        && self.kept.len() > cap
                    {
                        self.kept.truncate(cap);
                        return true;
                    }
                    if cap.is_none() && self.kept.len() > tail.saturating_mul(2) {
                        self.kept.drain(..self.kept.len() - tail);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => self.pipe = None,
            }
        }
        false
    }

    fn tail(mut self, tail: usize) -> Vec<u8> {
        let start = self.kept.len().saturating_sub(tail);
        self.kept.split_off(start)
    }
}

fn nonblocking<F: std::os::fd::AsFd>(f: F) -> std::io::Result<F> {
    let flags = rustix::fs::fcntl_getfl(&f)?;
    rustix::fs::fcntl_setfl(&f, flags | rustix::fs::OFlags::NONBLOCK)?;
    Ok(f)
}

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
        let kill = |child: &mut std::process::Child| {
            // Unreaped here, so the group id is still ours: anything left in the group goes too.
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            let _ = child.kill();
            child.wait()
        };
        let pipes = (
            child.stdin.take().map(nonblocking).transpose(),
            child.stdout.take().map(nonblocking).transpose(),
            child.stderr.take().map(nonblocking).transpose(),
        );
        let (mut input, out, err) = match pipes {
            (Ok(i), Ok(o), Ok(e)) => (i, o, e),
            (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                let _ = kill(&mut child);
                return End::Io(e);
            }
        };
        let (mut out, mut err) = (
            Pipe {
                pipe: out,
                kept: Vec::new(),
            },
            Pipe {
                pipe: err,
                kept: Vec::new(),
            },
        );
        let mut pending = stdin.unwrap_or_default();
        let start = Instant::now();
        let deadline = start.checked_add(bounds.timeout).unwrap_or(start);
        let mut drain_until: Option<Instant> = None;
        let stop = loop {
            if let Some(pipe) = &mut input
                && !pending.is_empty()
            {
                match pipe.write(pending) {
                    Ok(n) => pending = &pending[n..],
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => pending = &[],
                }
            }
            if out.pump(Some(bounds.stdout_cap), 0) {
                break Some(End::Overflow {
                    stdout: std::mem::take(&mut out.kept),
                });
            }
            err.pump(None, bounds.stderr_cap);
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
            if drain_until.is_some() && out.pipe.is_none() && err.pipe.is_none() {
                break None;
            }
            if cancel.load(Ordering::Relaxed) {
                break Some(End::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline || drain_until.is_some_and(|d| now >= d) {
                break Some(End::TimedOut);
            }
            std::thread::sleep(TICK);
        };
        drop(input);
        let status = kill(&mut child);
        match (stop, status) {
            (Some(end), _) => end,
            (None, Err(e)) => End::Io(e),
            (None, Ok(status)) => End::Exited {
                code: status.code(),
                stdout: out.kept,
                stderr: err.tail(bounds.stderr_cap),
            },
        }
    }
}

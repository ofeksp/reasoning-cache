//! The runtime CLI behind the crate-private [`Runner`] trait (D60): every container
//! interaction is one bounded run of `docker`/`podman`, so tests script a fake and need no
//! engine.

use std::ffi::OsString;
use std::io::{Read, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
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
#[derive(Debug, Clone, Copy)]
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
    /// More than `stdout_cap` bytes on stdout; the CLI was killed.
    Overflow,
    /// The cancel flag was set; the CLI was killed.
    Cancelled,
    /// The CLI could not be started or waited for.
    Io(std::io::Error),
}

/// Runs the container runtime's CLI. [`RealRunner`] is the only implementation outside tests;
/// crate-private, so nothing outside the crate can replace it.
pub(crate) trait Runner: Send + Sync + std::fmt::Debug {
    /// Runs `call`. With `stdin`, those bytes are written first and stdin is then held open
    /// until the run ends (its close tells the container the client is gone, C3); without,
    /// stdin is `/dev/null`. `cancel` is polled: once set, the CLI is killed.
    fn run(&self, call: &Call, stdin: Option<&[u8]>, bounds: Bounds, cancel: &AtomicBool) -> End;
}

/// Longest sleep of the polling loop.
const TICK: Duration = Duration::from_millis(20);

/// The real [`Runner`]: the CLI in its own process group (so a Ctrl-C at the terminal reaches
/// `arc` only), from `/`, with exactly the call's environment.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RealRunner;

impl Runner for RealRunner {
    fn run(&self, call: &Call, stdin: Option<&[u8]>, bounds: Bounds, cancel: &AtomicBool) -> End {
        let mut cmd = Command::new(&call.program);
        cmd.args(&call.args)
            .env_clear()
            .envs(call.env.iter().map(|(k, v)| (k, v)))
            .current_dir("/")
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => return End::Io(e),
        };
        let deadline = Instant::now().checked_add(bounds.timeout);
        // The writer holds stdin open until `_hold` is dropped at the end of this function.
        let (_hold, release) = std::sync::mpsc::channel::<()>();
        if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let bytes = bytes.to_vec();
            std::thread::spawn(move || {
                let _ = pipe.write_all(&bytes);
                let _ = release.recv();
            });
        }
        let overflow = Arc::new(AtomicBool::new(false));
        let stdout = child
            .stdout
            .take()
            .map(|r| read_capped(r, bounds.stdout_cap, Arc::clone(&overflow)));
        let stderr = child.stderr.take().map(|r| read_tail(r, bounds.stderr_cap));
        let pid = rustix::process::Pid::from_child(&child);
        let stop = loop {
            use rustix::process::{WaitId, WaitIdOptions, waitid};
            let opts = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
            match waitid(WaitId::Pid(pid), opts) {
                Ok(Some(_)) => break None,
                Ok(None) => {}
                Err(e) => break Some(End::Io(e.into())),
            }
            if overflow.load(Ordering::Relaxed) {
                break Some(End::Overflow);
            }
            if cancel.load(Ordering::Relaxed) {
                break Some(End::Cancelled);
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                break Some(End::TimedOut);
            }
            std::thread::sleep(TICK);
        };
        // The CLI is unreaped here, so its group id is still ours: anything left in the group
        // (holding the pipes) goes too.
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        let _ = child.kill();
        let status = child.wait();
        let join =
            |h: Option<JoinHandle<Vec<u8>>>| h.and_then(|h| h.join().ok()).unwrap_or_default();
        let (stdout, stderr) = (join(stdout), join(stderr));
        match (stop, status) {
            (Some(end), _) => end,
            (None, Err(e)) => End::Io(e),
            // A late overflow (the reader saw it after the CLI exited) is still an overflow.
            (None, Ok(_)) if overflow.load(Ordering::Relaxed) => End::Overflow,
            (None, Ok(status)) => End::Exited {
                code: status.code(),
                stdout,
                stderr,
            },
        }
    }
}

/// Reads `r` on a thread up to `cap` bytes; one byte more sets `overflow` and stops reading.
fn read_capped(
    mut r: impl Read + Send + 'static,
    cap: usize,
    overflow: Arc<AtomicBool>,
) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = r.read(&mut buf) {
            if n == 0 {
                break;
            }
            if kept.len().saturating_add(n) > cap {
                overflow.store(true, Ordering::Relaxed);
                break;
            }
            kept.extend_from_slice(&buf[..n]);
        }
        kept
    })
}

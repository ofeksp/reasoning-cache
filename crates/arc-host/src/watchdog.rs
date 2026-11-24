//! The compile watchdog (D60 c, M5/02c): bounds wasmtime's native compile of a component,
//! which cannot be interrupted in-process (D55 e), with a wall deadline and a cap on the
//! growth of this process's resident memory. Past either one the process ends with SIGKILL
//! after a best-effort line on stderr (fail closed); no destructor or `atexit` handler runs.
//!
//! One monitor thread polls every running compile: each has its own deadline, and all share
//! one memory baseline (taken when the first of the currently running compiles started) and
//! the smallest cap among them. The thread exits when no compile runs. The clock, the RSS
//! source and the terminator sit behind [`Probe`], so unit tests drive [`Watchdog::poll`] with
//! fakes and a recording terminator; only the child-process test reaches the real one.

use std::io;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use crate::{HostConfig, HostError};

/// Shortest accepted [`HostConfig::compile_poll_interval`].
pub(crate) const MIN_POLL: Duration = Duration::from_millis(10);
/// Longest accepted [`HostConfig::compile_poll_interval`].
pub(crate) const MAX_POLL: Duration = Duration::from_secs(1);
/// How long the terminator waits for its stderr line before ending the process anyway.
pub(crate) const STDERR_GRACE: Duration = Duration::from_millis(100);

/// The limits of one compile, from its engine's [`HostConfig`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub(crate) deadline: Duration,
    pub(crate) growth: u64,
    pub(crate) poll: Duration,
}

impl Limits {
    pub(crate) fn of(config: &HostConfig) -> Self {
        Self {
            deadline: config.max_compile_time,
            growth: config.max_compile_rss_growth,
            poll: config.compile_poll_interval,
        }
    }
}

/// The watchdog's view of the world (the crate-private seam of B2).
pub(crate) trait Probe {
    fn now(&self) -> Instant;
    /// Resident memory of this process, in bytes.
    fn rss(&self) -> io::Result<u64>;
    /// Ends the process after writing `line`; only test probes return.
    fn terminate(&self, line: &str);
}

#[derive(Debug)]
struct Running {
    id: u64,
    started: Instant,
    limits: Limits,
}

#[derive(Debug, Default)]
struct State {
    baseline: u64,
    running: Vec<Running>,
    next_id: u64,
    monitor: bool,
}

/// The registry of running compiles.
#[derive(Debug)]
pub(crate) struct Watchdog<P> {
    probe: P,
    state: Mutex<State>,
}

impl<P: Probe> Watchdog<P> {
    pub(crate) fn new(probe: P) -> Self {
        Self {
            probe,
            state: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn probe(&self) -> &P {
        &self.probe
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers a compile starting now and returns its id. The first of the running
    /// compiles takes the memory baseline; when no monitor runs, `start_monitor` starts one
    /// (under the lock, so no other compile can count on a monitor that failed to start). A
    /// baseline that cannot be measured or a monitor that cannot start refuses the compile.
    pub(crate) fn begin(
        &self,
        limits: Limits,
        start_monitor: impl FnOnce() -> io::Result<()>,
    ) -> Result<u64, HostError> {
        let mut state = self.state();
        if state.running.is_empty() {
            state.baseline = self.probe.rss().map_err(HostError::CompileWatchdog)?;
        }
        if !state.monitor {
            start_monitor().map_err(HostError::CompileWatchdog)?;
            state.monitor = true;
        }
        let id = state.next_id;
        state.next_id = state.next_id.wrapping_add(1);
        let started = self.probe.now();
        state.running.push(Running {
            id,
            started,
            limits,
        });
        Ok(id)
    }

    /// Unregisters compile `id`, so it can no longer fire.
    pub(crate) fn end(&self, id: u64) {
        self.state().running.retain(|r| r.id != id);
    }

    /// One poll: terminates on the first limit exceeded, else returns how long to sleep, or
    /// `None` (and the monitor stops) when no compile runs. The lock is held while terminating,
    /// so no compile can end and nothing can unregister meanwhile.
    pub(crate) fn poll(&self) -> Option<Duration> {
        let mut state = self.state();
        if state.running.is_empty() {
            state.monitor = false;
            return None;
        }
        let now = self.probe.now();
        for r in &state.running {
            let elapsed = now.saturating_duration_since(r.started);
            if elapsed > r.limits.deadline {
                self.probe.terminate(&line(&format!(
                    "compile time limit {:?} exceeded (elapsed {elapsed:?})",
                    r.limits.deadline
                )));
                return None;
            }
        }
        let cap = state.running.iter().map(|r| r.limits.growth).min()?;
        match self.probe.rss() {
            Ok(rss) if rss.saturating_sub(state.baseline) > cap => {
                self.probe.terminate(&line(&format!(
                    "compile memory growth limit {cap} bytes exceeded (growth {} bytes)",
                    rss.saturating_sub(state.baseline)
                )));
                None
            }
            Ok(_) => state.running.iter().map(|r| r.limits.poll).min(),
            Err(e) => {
                self.probe.terminate(&line(&format!(
                    "resident memory measurement failed ({})",
                    e.kind()
                )));
                None
            }
        }
    }
}

/// The stderr line for `what` (B1): no component bytes, no paths.
pub(crate) fn line(what: &str) -> String {
    format!("arc: compile watchdog: {what}; ending the process with SIGKILL")
}

/// The real clock, RSS source and terminator.
#[derive(Debug)]
pub(crate) struct Real;

impl Probe for Real {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn rss(&self) -> io::Result<u64> {
        crate::rss::self_rss()
    }

    fn terminate(&self, line: &str) {
        // The write runs on its own thread, so a full pipe cannot hold the end back past the
        // grace; it bypasses std's stderr lock (`write` on fd 2), which another thread may hold.
        let text = format!("{line}\n").into_bytes();
        let (done, written) = mpsc::channel();
        let writer = std::thread::Builder::new().spawn(move || {
            let mut rest = text.as_slice();
            while !rest.is_empty() {
                match rustix::io::write(io::stderr(), rest) {
                    Ok(0) => break,
                    Ok(n) => rest = rest.get(n..).unwrap_or_default(),
                    Err(rustix::io::Errno::INTR) => {}
                    Err(_) => break,
                }
            }
            let _ = done.send(());
        });
        if writer.is_ok() {
            let _ = written.recv_timeout(STDERR_GRACE);
        }
        let _ =
            rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL);
        std::process::abort();
    }
}

/// The process's watchdog.
static WATCHDOG: LazyLock<Watchdog<Real>> = LazyLock::new(|| Watchdog::new(Real));

/// Unregisters on drop, so a compile that returns, fails or unwinds stops being watched.
struct Registration<P: Probe + 'static>(&'static Watchdog<P>, u64);

impl<P: Probe> Drop for Registration<P> {
    fn drop(&mut self) {
        self.0.end(self.1);
    }
}

/// Runs `compile` under the process's watchdog with `limits`. A watchdog that cannot start
/// refuses the compile ([`HostError::CompileWatchdog`]); `compile` then never runs.
pub(crate) fn watched<T>(limits: Limits, compile: impl FnOnce() -> T) -> Result<T, HostError> {
    watched_by(&WATCHDOG, limits, compile)
}

/// [`watched`] under `watchdog`.
pub(crate) fn watched_by<P: Probe + Send + Sync, T>(
    watchdog: &'static Watchdog<P>,
    limits: Limits,
    compile: impl FnOnce() -> T,
) -> Result<T, HostError> {
    let id = watchdog.begin(limits, || {
        std::thread::Builder::new()
            .name("arc-compile-watchdog".into())
            .spawn(move || {
                let mut pause = Some(limits.poll);
                while let Some(next) = pause {
                    std::thread::sleep(next);
                    pause = watchdog.poll();
                }
            })
            .map(drop)
    })?;
    let registration = Registration(watchdog, id);
    let out = compile();
    drop(registration);
    Ok(out)
}

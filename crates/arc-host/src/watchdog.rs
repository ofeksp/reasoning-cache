//! The compile watchdog (D60 c, M5/02c): bounds wasmtime's native compile of a component,
//! which cannot be interrupted in-process (D55 e), with a wall deadline and a cap on the
//! growth of this process's resident memory. Past either one the process ends with SIGKILL
//! after a best-effort line on stderr (fail closed); no destructor or `atexit` handler runs.
//!
//! While any compile runs, two threads watch: a **timer** that wakes at the earliest deadline
//! (or one poll interval, whichever is sooner, and whenever a compile registers or ends), and
//! a **sampler** that measures RSS once per poll interval outside the state lock, so a slow
//! measurement never delays a deadline. Each compile has its own deadline; all share one
//! memory baseline (taken when the first of the currently running compiles started) and the
//! smallest cap among them. A compile that ends past its deadline is treated as exceeded too.
//! The clock, the RSS source and the terminator sit behind [`Probe`], so unit tests drive the
//! checks with fakes and a recording terminator; only the child-process tests reach the real
//! one.

use std::io;
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal};

use crate::{HostConfig, HostError};

/// Shortest accepted [`HostConfig::compile_poll_interval`].
pub(crate) const MIN_POLL: Duration = Duration::from_millis(10);
/// Longest accepted [`HostConfig::compile_poll_interval`].
pub(crate) const MAX_POLL: Duration = Duration::from_secs(1);
/// Consecutive fast-failing RSS measurements (a failed spawn, unparseable output) that end
/// the process; fewer are tolerated. A timed-out measurement ends it at once (D60 c).
pub(crate) const MAX_FAILED_MEASUREMENTS: u32 = 3;
/// How long past the earliest deadline the timer wakes, so `elapsed > deadline` holds.
const TIMER_SLACK: Duration = Duration::from_millis(1);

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
    /// Ends the process after writing `line`, waiting at most `grace` for it; only test probes
    /// return.
    fn terminate(&self, line: &str, grace: Duration);
}

/// The watching threads [`Watchdog::begin`] may have to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Task {
    Timer,
    Sampler,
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
    /// Bumped whenever a new baseline is taken, so a measurement started before it is dropped.
    generation: u64,
    failures: u32,
    timer: bool,
    sampler: bool,
}

impl State {
    fn min_poll(&self) -> Option<Duration> {
        self.running.iter().map(|r| r.limits.poll).min()
    }
}

/// The registry of running compiles.
#[derive(Debug)]
pub(crate) struct Watchdog<P> {
    probe: P,
    state: Mutex<State>,
    wake: Condvar,
}

impl<P: Probe> Watchdog<P> {
    pub(crate) fn new(probe: P) -> Self {
        Self {
            probe,
            state: Mutex::default(),
            wake: Condvar::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn probe(&self) -> &P {
        &self.probe
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the process for `what`; if the (test) terminator returns, the threads stop.
    fn fire(&self, state: &mut State, what: &str) {
        let grace = state.min_poll().unwrap_or(MIN_POLL);
        self.probe.terminate(&line(what), grace);
        state.timer = false;
        state.sampler = false;
    }

    /// Registers a compile starting now and returns its id. The first of the running
    /// compiles takes the memory baseline; `start` starts each watching thread that is not
    /// running (under the lock, so no compile counts on a thread that failed to start). A
    /// baseline that cannot be measured or a thread that cannot start refuses the compile.
    pub(crate) fn begin(
        &self,
        limits: Limits,
        mut start: impl FnMut(Task) -> io::Result<()>,
    ) -> Result<u64, HostError> {
        let mut state = self.state();
        if state.running.is_empty() {
            state.baseline = self.probe.rss().map_err(HostError::CompileWatchdog)?;
            state.generation = state.generation.wrapping_add(1);
            state.failures = 0;
        }
        if !state.timer {
            start(Task::Timer).map_err(HostError::CompileWatchdog)?;
            state.timer = true;
        }
        if !state.sampler {
            start(Task::Sampler).map_err(HostError::CompileWatchdog)?;
            state.sampler = true;
        }
        let id = state.next_id;
        state.next_id = state.next_id.wrapping_add(1);
        let started = self.probe.now();
        state.running.push(Running {
            id,
            started,
            limits,
        });
        self.wake.notify_all();
        Ok(id)
    }

    /// Unregisters compile `id`, so it can no longer fire; a compile that ran past its
    /// deadline is exceeded (A2), even though it returned between two checks.
    pub(crate) fn end(&self, id: u64) {
        let mut state = self.state();
        let now = self.probe.now();
        if let Some(r) = state.running.iter().find(|r| r.id == id) {
            let elapsed = now.saturating_duration_since(r.started);
            if elapsed > r.limits.deadline {
                let what = deadline_text(r.limits.deadline, elapsed);
                self.fire(&mut state, &what);
            }
        }
        state.running.retain(|r| r.id != id);
        self.wake.notify_all();
    }

    /// The timer's check: fires on the first deadline exceeded, else returns how long to wait
    /// (until just past the earliest deadline, at most the shortest poll interval), or `None`
    /// (and the timer stops) when no compile runs.
    fn check_deadlines(&self, state: &mut State) -> Option<Duration> {
        if state.running.is_empty() || !state.timer {
            state.timer = false;
            return None;
        }
        let now = self.probe.now();
        let mut wait = state.min_poll()?;
        for r in &state.running {
            let elapsed = now.saturating_duration_since(r.started);
            // `None` exactly when `elapsed > deadline`.
            let Some(left) = r.limits.deadline.checked_sub(elapsed) else {
                let what = deadline_text(r.limits.deadline, elapsed);
                self.fire(state, &what);
                return None;
            };
            wait = wait.min(left.saturating_add(TIMER_SLACK));
        }
        Some(wait)
    }

    /// One timer check under the lock (tests).
    #[cfg(test)]
    pub(crate) fn timer_step(&self) -> Option<Duration> {
        self.check_deadlines(&mut self.state())
    }

    /// The timer thread: checks, then waits on the condition variable (woken when a compile
    /// registers or ends) until the next check.
    fn run_timer(&self) {
        let mut state = self.state();
        while let Some(wait) = self.check_deadlines(&mut state) {
            state = self
                .wake
                .wait_timeout(state, wait)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// One sampler step: measures RSS outside the lock, then, if the same compiles' baseline
    /// still holds, fires when the growth is over the smallest cap or after
    /// [`MAX_FAILED_MEASUREMENTS`] consecutive failures. Returns the pause before the next
    /// step, or `None` (and the sampler stops) when no compile runs.
    pub(crate) fn sample(&self) -> Option<Duration> {
        let generation = {
            let mut state = self.state();
            if state.running.is_empty() || !state.sampler {
                state.sampler = false;
                return None;
            }
            state.generation
        };
        let measured = self.probe.rss();
        let mut state = self.state();
        if state.running.is_empty() || !state.sampler {
            state.sampler = false;
            return None;
        }
        if state.generation != generation {
            // Every compile it was taken for has returned: measure again for the new ones.
            return Some(Duration::ZERO);
        }
        let cap = state.running.iter().map(|r| r.limits.growth).min()?;
        match measured {
            Ok(rss) => {
                state.failures = 0;
                let growth = rss.saturating_sub(state.baseline);
                if growth > cap {
                    let what = format!(
                        "compile memory growth limit {cap} bytes exceeded (growth {growth} bytes)"
                    );
                    self.fire(&mut state, &what);
                    return None;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                // A measurement that hung to its timeout left the whole wait unmetered: end now.
                self.fire(
                    &mut state,
                    "resident memory measurement timed out (ending at once)",
                );
                return None;
            }
            Err(e) => {
                state.failures = state.failures.saturating_add(1);
                if state.failures >= MAX_FAILED_MEASUREMENTS {
                    let what = format!(
                        "resident memory measurement failed {} times in a row ({})",
                        state.failures,
                        e.kind()
                    );
                    self.fire(&mut state, &what);
                    return None;
                }
            }
        }
        state.min_poll()
    }

    /// The sampler thread.
    fn run_sampler(&self) {
        while let Some(pause) = self.sample() {
            std::thread::sleep(pause);
        }
    }
}

fn deadline_text(deadline: Duration, elapsed: Duration) -> String {
    format!("compile time limit {deadline:?} exceeded (elapsed {elapsed:?})")
}

/// The stderr line for `what` (B1): no component bytes, no paths.
pub(crate) fn line(what: &str) -> String {
    format!("arc: compile watchdog: {what}; ending the process with SIGKILL")
}

/// A registry of running host builds' process groups (`guest_build::run_group`), killed
/// before the watchdog ends the process, since their wall timeout is a thread of this process
/// (D60 c). [`BUILD_GROUPS`] is the process's; tests make their own.
#[derive(Debug)]
pub(crate) struct BuildGroups(Mutex<Vec<Pid>>);

/// The process's build groups.
pub(crate) static BUILD_GROUPS: BuildGroups = BuildGroups::new();

impl BuildGroups {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Pid>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers the group led by `leader` until the returned guard is dropped.
    pub(crate) fn register(&self, leader: Pid) -> BuildGroup<'_> {
        self.lock().push(leader);
        BuildGroup(self, leader)
    }

    /// SIGKILLs every registered group and returns the registry still locked, so none is
    /// unregistered (and reaped) afterwards.
    pub(crate) fn kill_all(&self) -> MutexGuard<'_, Vec<Pid>> {
        let groups = self.lock();
        for &leader in groups.iter() {
            let _ = rustix::process::kill_process_group(leader, Signal::KILL);
        }
        groups
    }
}

/// A registered build process group, unregistered on drop. Drop it after the group is killed
/// and before its leader is reaped, so a group kill can never reach a reused id.
#[derive(Debug)]
pub(crate) struct BuildGroup<'a>(&'a BuildGroups, Pid);

impl Drop for BuildGroup<'_> {
    fn drop(&mut self) {
        let mut groups = self.0.lock();
        if let Some(at) = groups.iter().position(|&p| p == self.1) {
            groups.swap_remove(at);
        }
    }
}

/// How long the terminator waits for its own SIGKILL to land before it aborts: Linux ignores
/// a self-SIGKILL from PID 1 of a PID namespace (`docker run` without `--init`), and `kill`
/// still succeeds.
pub(crate) const KILL_WAIT: Duration = Duration::from_secs(1);

/// Runs `kill` and, if it succeeded, waits up to `wait` for it to end the process; returns
/// when it did not (the caller then aborts).
pub(crate) fn kill_then_wait(kill: impl FnOnce() -> bool, wait: Duration) {
    if kill() {
        std::thread::sleep(wait);
    }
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

    fn terminate(&self, line: &str, grace: Duration) {
        let _groups = BUILD_GROUPS.kill_all();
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
            let _ = written.recv_timeout(grace);
        }
        // On macOS `kill` can return before the signal lands: wait for it rather than
        // reaching `abort` at once (SIGABRT would race it). Abort only if `kill` failed or the
        // signal did not end the process within `KILL_WAIT` (PID 1 in a container).
        kill_then_wait(
            || rustix::process::kill_process(rustix::process::getpid(), Signal::KILL).is_ok(),
            KILL_WAIT,
        );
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
    let id = watchdog.begin(limits, |task| {
        let (name, run): (&str, fn(&Watchdog<P>)) = match task {
            Task::Timer => ("arc-compile-timer", Watchdog::run_timer),
            Task::Sampler => ("arc-compile-sampler", Watchdog::run_sampler),
        };
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || run(watchdog))
            .map(drop)
    })?;
    let registration = Registration(watchdog, id);
    let out = compile();
    drop(registration);
    Ok(out)
}

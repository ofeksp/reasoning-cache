//! The compile watchdog's decisions (M5/02c, D60 c) with a fake clock, a fake RSS source and a
//! recording terminator (B2): nothing here can end the test process. The real terminator is
//! exercised in child processes by `tests/compile_watchdog.rs`.

use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::watchdog::{
    BuildGroups, KILL_WAIT, Limits, MAX_FAILED_MEASUREMENTS, MAX_POLL, MIN_POLL, Probe, Task,
    Watchdog, kill_then_wait, line, watched_by,
};
use crate::{HostConfig, HostError};

type Hook = Box<dyn FnOnce() + Send>;

/// A clock moved by hand (or the real one), an RSS value set by hand (`None`: the measurement
/// fails) that may take real time, a hook run once inside the next measurement, and a
/// terminator that records its line, its grace and when it was called, and returns.
struct Fake {
    start: Instant,
    real_clock: bool,
    offset: Mutex<Duration>,
    rss: Mutex<Option<u64>>,
    rss_delay: Mutex<Duration>,
    /// The kind of a failed measurement.
    rss_error: Mutex<io::ErrorKind>,
    hook: Mutex<Option<Hook>>,
    fired: Mutex<Vec<(String, Duration, Instant)>>,
}

impl Fake {
    fn new(rss: u64) -> Self {
        Self {
            start: Instant::now(),
            real_clock: false,
            offset: Mutex::new(Duration::ZERO),
            rss: Mutex::new(Some(rss)),
            rss_delay: Mutex::new(Duration::ZERO),
            rss_error: Mutex::new(io::ErrorKind::Other),
            hook: Mutex::default(),
            fired: Mutex::default(),
        }
    }
}

impl Probe for Fake {
    fn now(&self) -> Instant {
        if self.real_clock {
            return Instant::now();
        }
        self.start + *self.offset.lock().unwrap()
    }
    fn rss(&self) -> io::Result<u64> {
        let hook = self.hook.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        std::thread::sleep(*self.rss_delay.lock().unwrap());
        self.rss
            .lock()
            .unwrap()
            .ok_or_else(|| io::Error::from(*self.rss_error.lock().unwrap()))
    }
    fn terminate(&self, line: &str, grace: Duration) {
        let fired = (line.to_owned(), grace, Instant::now());
        self.fired.lock().unwrap().push(fired);
    }
}

fn dog(rss: u64) -> Watchdog<Fake> {
    Watchdog::new(Fake::new(rss))
}

/// A watchdog that lives for the rest of the test process (its threads may outlive the test).
fn leaked(probe: Fake) -> &'static Watchdog<Fake> {
    Box::leak(Box::new(Watchdog::new(probe)))
}

fn at(w: &Watchdog<Fake>, offset: Duration) {
    *w.probe().offset.lock().unwrap() = offset;
}

fn set_rss(w: &Watchdog<Fake>, rss: Option<u64>) {
    *w.probe().rss.lock().unwrap() = rss;
}

fn lines(w: &Watchdog<Fake>) -> Vec<String> {
    w.probe()
        .fired
        .lock()
        .unwrap()
        .iter()
        .map(|f| f.0.clone())
        .collect()
}

fn limits(deadline_ms: u64, growth: u64) -> Limits {
    Limits {
        deadline: Duration::from_millis(deadline_ms),
        growth,
        poll: 100 * MS,
    }
}

fn begin(w: &Watchdog<Fake>, l: Limits) -> u64 {
    w.begin(l, |_| Ok(())).unwrap()
}

/// Counts the threads `begin` asks for.
fn counting(started: &AtomicUsize) -> impl FnMut(Task) -> io::Result<()> + '_ {
    |_| {
        started.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

const MS: Duration = Duration::from_millis(1);
const NS: Duration = Duration::from_nanos(1);
/// No line: the terminator was not called.
const NONE: [String; 0] = [];

/// A2: the deadline fires once the compile has run longer than it, not before, and the timer
/// waits until just past the earliest deadline (at most one poll interval).
#[test]
fn deadline_fires_past_the_deadline_and_not_before() {
    let w = dog(1000);
    at(&w, 5 * MS);
    begin(&w, limits(1000, u64::MAX));
    assert_eq!(w.timer_step(), Some(100 * MS), "one poll interval");
    at(&w, 5 * MS + 950 * MS);
    assert_eq!(
        w.timer_step(),
        Some(51 * MS),
        "until 1 ms past the deadline"
    );
    at(&w, 5 * MS + Duration::from_secs(1));
    assert_eq!(w.timer_step(), Some(MS), "at the deadline: still running");
    assert_eq!(lines(&w), NONE);
    at(&w, 5 * MS + Duration::from_secs(1) + NS);
    assert_eq!(w.timer_step(), None);
    assert_eq!(
        lines(&w),
        [line(
            "compile time limit 1s exceeded (elapsed 1.000000001s)"
        )]
    );
}

/// A2 (Codex blocker): a compile that passes its deadline between two checks and then returns
/// is exceeded when it ends, never a success; one that ends in time is not.
#[test]
fn completion_after_deadline_before_next_poll_terminates() {
    let w = leaked(Fake::new(1000));
    let l = limits(1000, u64::MAX);
    watched_by(w, l, || at(w, Duration::from_secs(1))).unwrap();
    assert_eq!(lines(w), NONE, "ended at the deadline");
    let base = Duration::from_secs(10);
    at(w, base);
    watched_by(w, l, || at(w, base + Duration::from_secs(1) + NS)).unwrap();
    assert_eq!(
        lines(w),
        [line(
            "compile time limit 1s exceeded (elapsed 1.000000001s)"
        )]
    );
}

/// A3: growth over the cap fires, growth at the cap does not; the baseline is the RSS when the
/// first running compile started, and a compile starting while another runs shares it.
#[test]
fn growth_over_the_cap_fires_from_the_compile_start_baseline() {
    let w = dog(100);
    set_rss(&w, Some(1000));
    begin(&w, limits(60_000, 4000));
    set_rss(&w, Some(5000));
    assert_eq!(w.sample(), Some(100 * MS), "growth 4000 is at the cap");
    assert_eq!(lines(&w), NONE);
    set_rss(&w, Some(5001));
    assert_eq!(w.sample(), None);
    assert_eq!(
        lines(&w),
        [line(
            "compile memory growth limit 4000 bytes exceeded (growth 4001 bytes)"
        )]
    );

    let w = dog(1000);
    begin(&w, limits(60_000, 1000));
    set_rss(&w, Some(1800));
    begin(&w, limits(60_000, 1000));
    set_rss(&w, Some(2001));
    assert_eq!(w.sample(), None);
    assert_eq!(
        lines(&w),
        [line(
            "compile memory growth limit 1000 bytes exceeded (growth 1001 bytes)"
        )]
    );
}

/// A3, A4 (Codex M3, rust m2): RSS is measured outside the lock; a measurement taken for
/// compiles that all returned meanwhile is dropped, not acted on against the new compile's
/// baseline.
#[test]
fn measurement_for_returned_compiles_is_dropped() {
    let w = leaked(Fake::new(1000));
    let first = begin(w, limits(60_000, 100));
    set_rss(w, Some(5000));
    *w.probe().hook.lock().unwrap() = Some(Box::new(move || {
        w.end(first);
        // The new compile's baseline is the 5000 it measures now.
        begin(w, limits(60_000, 100));
    }));
    assert_eq!(w.sample(), Some(Duration::ZERO), "dropped, measure again");
    assert_eq!(lines(w), NONE);
    assert_eq!(
        w.sample(),
        Some(100 * MS),
        "no growth over the new baseline"
    );
    assert_eq!(lines(w), NONE);
}

/// A3 (security m1, rust m3): fewer than `MAX_FAILED_MEASUREMENTS` consecutive failures are
/// tolerated and a success resets the count; that many in a row end the process.
#[test]
fn consecutive_failed_measurements_fire() {
    assert_eq!(MAX_FAILED_MEASUREMENTS, 3);
    let w = dog(1000);
    begin(&w, limits(60_000, 4000));
    set_rss(&w, None);
    assert_eq!(w.sample(), Some(100 * MS));
    assert_eq!(w.sample(), Some(100 * MS));
    set_rss(&w, Some(1000));
    assert_eq!(w.sample(), Some(100 * MS), "a success resets the count");
    set_rss(&w, None);
    assert_eq!(w.sample(), Some(100 * MS));
    assert_eq!(w.sample(), Some(100 * MS));
    assert_eq!(lines(&w), NONE);
    assert_eq!(w.sample(), None);
    assert_eq!(
        lines(&w),
        [line(
            "resident memory measurement failed 3 times in a row (other error)"
        )]
    );
}

/// A3: a baseline that cannot be measured refuses the compile, which is then not registered.
#[test]
fn failed_baseline_refuses() {
    let w = dog(1000);
    set_rss(&w, None);
    let started = AtomicUsize::new(0);
    let refused = w.begin(limits(1, 1), counting(&started));
    assert!(matches!(refused, Err(HostError::CompileWatchdog(_))));
    assert_eq!(started.load(Ordering::SeqCst), 0);
    set_rss(&w, Some(1000));
    at(&w, Duration::from_secs(9));
    assert_eq!(w.timer_step(), None, "nothing registered");
    assert_eq!(w.sample(), None, "nothing registered");
    assert_eq!(lines(&w), NONE);
}

/// A3: a watching thread that cannot start refuses the compile; the next compile tries again,
/// and both threads serve every compile.
#[test]
fn watching_thread_that_cannot_start_refuses() {
    for failing in [Task::Timer, Task::Sampler] {
        let w = dog(1000);
        let refused = w.begin(limits(1, 1), |task| {
            if task == failing {
                Err(io::Error::other("no thread"))
            } else {
                Ok(())
            }
        });
        assert!(matches!(refused, Err(HostError::CompileWatchdog(_))));
        let started = AtomicUsize::new(0);
        w.begin(limits(1, 1), counting(&started)).unwrap();
        w.begin(limits(1, 1), counting(&started)).unwrap();
        let expected = if failing == Task::Timer { 2 } else { 1 };
        assert_eq!(started.load(Ordering::SeqCst), expected, "{failing:?}");
    }
}

/// Rust n1: once the (test) terminator returns, the threads stop and the next compile starts
/// new ones.
#[test]
fn threads_restart_after_a_returning_terminator() {
    let w = dog(1000);
    begin(&w, limits(1000, u64::MAX));
    at(&w, Duration::from_secs(2));
    assert_eq!(w.timer_step(), None);
    assert_eq!(w.sample(), None, "the sampler stopped too");
    let started = AtomicUsize::new(0);
    w.begin(limits(60_000, u64::MAX), counting(&started))
        .unwrap();
    assert_eq!(started.load(Ordering::SeqCst), 2);
}

/// A4: an ended compile can no longer fire, and the threads stop once nothing runs; the next
/// compile starts new ones and takes a new baseline.
#[test]
fn ended_compile_cannot_fire() {
    let w = dog(1000);
    let id = begin(&w, limits(1000, 10));
    w.end(id);
    at(&w, Duration::from_secs(10));
    set_rss(&w, Some(1 << 40));
    assert_eq!(w.timer_step(), None, "the timer stops");
    assert_eq!(w.sample(), None, "the sampler stops");
    assert_eq!(lines(&w), NONE);
    let started = AtomicUsize::new(0);
    w.begin(limits(60_000, 10), counting(&started)).unwrap();
    assert_eq!(started.load(Ordering::SeqCst), 2, "new threads");
    assert_eq!(w.sample(), Some(100 * MS), "new baseline: no growth");
}

/// A4: [`watched_by`] returns the compile's own result, on success and on error, and the
/// compile is unregistered afterwards, also when it unwinds.
#[test]
fn watched_returns_the_result_and_unregisters() {
    let w = leaked(Fake::new(1000));
    let l = limits(1000, 10);
    assert_eq!(watched_by(w, l, || Ok::<u8, u8>(7)).unwrap(), Ok(7));
    assert_eq!(watched_by(w, l, || Err::<u8, u8>(3)).unwrap(), Err(3));
    let unwound = std::panic::catch_unwind(|| watched_by(w, l, || panic!("compile panicked")));
    assert!(unwound.is_err());
    at(w, Duration::from_secs(10));
    set_rss(w, Some(1 << 40));
    assert_eq!(w.timer_step(), None, "nothing is registered");
    assert_eq!(w.sample(), None, "nothing is registered");
    assert_eq!(lines(w), NONE);
}

/// A5: concurrent compiles each have their own deadline and share one baseline and the
/// smallest cap; the poll interval is the shortest, and so is the stderr grace (Codex M4).
#[test]
fn concurrent_compiles_have_own_deadlines_and_share_the_cap() {
    let w = dog(1000);
    begin(&w, limits(1000, 100));
    at(&w, 500 * MS);
    set_rss(&w, Some(1050));
    let mut b_limits = limits(5000, 1000);
    b_limits.poll = 30 * MS;
    begin(&w, b_limits);
    set_rss(&w, Some(1500));
    assert_eq!(w.sample(), None, "growth 500 over a's cap of 100");
    let fired = w.probe().fired.lock().unwrap().clone();
    assert_eq!(
        fired.iter().map(|f| (f.0.clone(), f.1)).collect::<Vec<_>>(),
        [(
            line("compile memory growth limit 100 bytes exceeded (growth 500 bytes)"),
            30 * MS
        )],
        "the grace is the shortest poll interval"
    );

    let w = dog(1000);
    let a = begin(&w, limits(1000, 100));
    at(&w, 500 * MS);
    begin(&w, b_limits);
    set_rss(&w, Some(1500));
    w.end(a);
    assert_eq!(
        w.sample(),
        Some(30 * MS),
        "b alone: cap 1000, baseline still 1000"
    );
    at(&w, Duration::from_millis(5500));
    assert_eq!(
        w.timer_step(),
        Some(MS),
        "b's own deadline is 5 s from its start"
    );
    at(&w, Duration::from_millis(5500) + NS);
    assert_eq!(w.timer_step(), None);
    assert_eq!(
        lines(&w),
        [line(
            "compile time limit 5s exceeded (elapsed 5.000000001s)"
        )]
    );

    let w = dog(1000);
    begin(&w, limits(1000, u64::MAX));
    at(&w, 500 * MS);
    begin(&w, limits(5000, u64::MAX));
    at(&w, Duration::from_secs(1) + NS);
    assert_eq!(w.timer_step(), None);
    assert_eq!(
        lines(&w),
        [line(
            "compile time limit 1s exceeded (elapsed 1.000000001s)"
        )]
    );
}

/// The first deadline line fired, and how long after `from` it fired.
fn first_fired(w: &Watchdog<Fake>, from: Instant) -> (String, Duration) {
    let fired = w.probe().fired.lock().unwrap();
    let (text, _, when) = fired.first().expect("the terminator was not called");
    (text.clone(), when.saturating_duration_since(from))
}

/// A2 (Codex M2): a compile that registers while the timer sleeps a 1 s interval for another
/// compile wakes it, so its 20 ms deadline is detected about then, not up to 1 s later.
#[test]
fn shorter_interval_registration_wakes_sleeping_monitor() {
    let mut probe = Fake::new(1000);
    probe.real_clock = true;
    let w = leaked(probe);
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let slow = Limits {
        deadline: Duration::from_secs(60),
        growth: u64::MAX,
        poll: MAX_POLL,
    };
    let first = std::thread::spawn(move || watched_by(w, slow, || wait.recv()).unwrap());
    std::thread::sleep(100 * MS);
    let fast = Limits {
        deadline: 20 * MS,
        growth: u64::MAX,
        poll: MIN_POLL,
    };
    let start = Instant::now();
    watched_by(w, fast, || std::thread::sleep(400 * MS)).unwrap();
    let (text, after) = first_fired(w, start);
    release.send(()).unwrap();
    first.join().unwrap().unwrap();
    assert!(text.contains("compile time limit 20ms exceeded"), "{text}");
    assert!(after < 200 * MS, "detected {after:?} after the start");
}

/// A2 (Codex M3): an RSS measurement that takes 600 ms does not delay the deadline check.
#[test]
fn slow_rss_does_not_delay_deadline() {
    let mut probe = Fake::new(1000);
    probe.real_clock = true;
    let w = leaked(probe);
    let fast = Limits {
        deadline: 30 * MS,
        growth: u64::MAX,
        poll: MIN_POLL,
    };
    // Every measurement is slow (the baseline's too, but it is taken before the compile starts).
    *w.probe().rss_delay.lock().unwrap() = 600 * MS;
    let started = Arc::new(Mutex::new(None));
    let s = Arc::clone(&started);
    watched_by(w, fast, || {
        *s.lock().unwrap() = Some(Instant::now());
        std::thread::sleep(400 * MS);
    })
    .unwrap();
    let start = started.lock().unwrap().unwrap();
    let (text, after) = first_fired(w, start);
    assert!(text.contains("compile time limit 30ms exceeded"), "{text}");
    assert!(after < 200 * MS, "detected {after:?} after the start");
}

/// A sleeping child leading its own process group.
fn sleeping_group() -> (std::process::Child, rustix::process::Pid) {
    use std::os::unix::process::CommandExt as _;
    let child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = rustix::process::Pid::from_child(&child);
    (child, pid)
}

/// Codex M5, rust M1: the terminator's first step SIGKILLs every group in its registry, and
/// only those: a group registered elsewhere (another test's, here) lives on. Each guard is
/// dropped after the kill and before its child is reaped.
#[test]
fn registered_build_groups_are_killed() {
    use std::os::unix::process::ExitStatusExt as _;
    let (mine, other) = (BuildGroups::new(), BuildGroups::new());
    let (mut killed, killed_pid) = sleeping_group();
    let (mut spared, spared_pid) = sleeping_group();
    let killed_guard = mine.register(killed_pid);
    let spared_guard = other.register(spared_pid);
    drop(mine.kill_all());
    drop(killed_guard);
    let status = killed.wait().unwrap();
    assert_eq!(status.signal(), Some(9));
    std::thread::sleep(50 * MS);
    let alive = spared.try_wait().unwrap().is_none();
    let _ = spared.kill();
    drop(spared_guard);
    let _ = spared.wait();
    assert!(alive, "a group of another registry was killed");
}

/// Security M1: after a `kill` that succeeded but did not end the process (PID 1 in a
/// container ignores its own SIGKILL), the terminator waits a bounded time and returns, so
/// the caller aborts; after a failed `kill` it returns at once.
#[test]
fn kill_that_does_not_land_returns_after_the_wait() {
    let start = Instant::now();
    kill_then_wait(|| true, 50 * MS);
    let waited = start.elapsed();
    assert!(
        waited >= 50 * MS && waited < Duration::from_secs(2),
        "{waited:?}"
    );
    let start = Instant::now();
    kill_then_wait(|| false, Duration::from_secs(10));
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(KILL_WAIT, Duration::from_secs(1));
}

/// A6: the limits are mandatory: zero is refused, and the poll interval has a floor and a
/// ceiling. The defaults are D60 c's.
#[test]
fn compile_limits_are_validated() {
    let d = HostConfig::default();
    assert_eq!(d.max_compile_time, Duration::from_secs(600));
    assert_eq!(d.max_compile_rss_growth, 4 << 30);
    assert_eq!(d.compile_poll_interval, 100 * MS);
    let field = |c: HostConfig| match c.validate() {
        Err(HostError::InvalidConfig { field, .. }) => field,
        other => panic!("expected InvalidConfig, got {other:?}"),
    };
    let with = |f: &dyn Fn(&mut HostConfig)| {
        let mut c = HostConfig::default();
        f(&mut c);
        c
    };
    assert_eq!(
        field(with(&|c| c.max_compile_time = Duration::ZERO)),
        "max_compile_time"
    );
    assert_eq!(
        field(with(&|c| c.max_compile_rss_growth = 0)),
        "max_compile_rss_growth"
    );
    for bad in [
        Duration::ZERO,
        MIN_POLL.checked_sub(NS).unwrap(),
        MAX_POLL + NS,
    ] {
        assert_eq!(
            field(with(&|c| c.compile_poll_interval = bad)),
            "compile_poll_interval"
        );
    }
    assert_eq!((MIN_POLL, MAX_POLL), (10 * MS, Duration::from_secs(1)));
    for good in [MIN_POLL, MAX_POLL] {
        with(&|c| c.compile_poll_interval = good)
            .validate()
            .unwrap();
    }
    with(&|c| {
        c.max_compile_time = NS;
        c.max_compile_rss_growth = 1;
    })
    .validate()
    .unwrap();
}

/// B1: the line names the limit and the measurement, and says how the process ends.
#[test]
fn line_text() {
    assert_eq!(
        line("compile time limit 1s exceeded (elapsed 2s)"),
        "arc: compile watchdog: compile time limit 1s exceeded (elapsed 2s); ending the process \
         with SIGKILL"
    );
}

/// The real RSS source measures this process (a positive size, as the watchdog needs it).
#[test]
fn self_rss_measures_this_process() {
    assert!(crate::rss::self_rss().unwrap() > 1 << 20);
}

/// The macOS measurement's timeout (tests m-1): a program that does not exit is killed and the
/// call is `TimedOut`, so a hung `ps` cannot park the sampler.
#[test]
fn rss_command_times_out() {
    let start = Instant::now();
    let err = crate::rss::kib_from("/bin/sleep", &["10"], 300 * MS).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(
        crate::rss::kib_from("/bin/echo", &["12"], Duration::from_secs(5)).unwrap(),
        12 * 1024
    );
}

/// The child half of [`self_rss_excludes_the_process_group`]: holds 512 MiB resident.
#[test]
fn rt_rss_hog() {
    if std::env::var_os("ARC_RT_RSS_HOG").is_none() {
        return;
    }
    let hog = vec![1_u8; 512 << 20];
    println!("READY {}", hog.iter().map(|&b| u64::from(b)).sum::<u64>());
    std::thread::sleep(Duration::from_secs(30));
}

/// A3 (tests m-3, Codex m7): the watchdog measures this process, not its process group: a
/// child in the same group that alone grows by 512 MiB does not count.
#[test]
fn self_rss_excludes_the_process_group() {
    use std::io::BufRead as _;
    let before = crate::rss::self_rss().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::watchdog::rt_rss_hog",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("ARC_RT_RSS_HOG", "1")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = io::BufReader::new(child.stdout.take().unwrap());
    let mut l = String::new();
    while out.read_line(&mut l).unwrap() > 0 && !l.contains("READY") {
        l.clear();
    }
    let with_child = crate::rss::self_rss().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(l.contains("READY"), "the hog did not start");
    assert!(
        with_child < before + (256 << 20),
        "self_rss counted the child: {before} -> {with_child}"
    );
}

/// A3 (tests round 2 M-1): when the last compile returns while the sampler measures, the
/// sampler stops and clears its flag, so the next compile starts a new one (otherwise no later
/// compile would get a memory check).
#[test]
fn sampler_stops_when_the_last_compile_returns_mid_measurement() {
    let w = leaked(Fake::new(1000));
    let id = begin(w, limits(60_000, 100));
    *w.probe().hook.lock().unwrap() = Some(Box::new(move || w.end(id)));
    assert_eq!(w.sample(), None, "nothing runs any more");
    let started = AtomicUsize::new(0);
    w.begin(limits(60_000, 100), counting(&started)).unwrap();
    // A new sampler only: the timer flag is still set (no timer thread runs in this test).
    assert_eq!(started.load(Ordering::SeqCst), 1);
}

/// B3 (tests round 2 M-2): a dropped guard leaves the registry, and only its own entry, so a
/// later kill cannot reach a reaped (and possibly reused) group id. The ids are far above any
/// real pid: the kill only gets ESRCH.
#[test]
fn dropped_build_group_is_unregistered() {
    let groups = BuildGroups::new();
    let a = rustix::process::Pid::from_raw(0x7fff_fff0).unwrap();
    let b = rustix::process::Pid::from_raw(0x7fff_fff1).unwrap();
    let ga = groups.register(a);
    let gb = groups.register(b);
    drop(ga);
    {
        let live = groups.kill_all();
        assert!(!live.contains(&a), "a was dropped");
        assert!(live.contains(&b), "b is still registered");
    }
    drop(gb);
    assert!(groups.kill_all().is_empty());
}

/// A3 (tests round 2 m-1): failures counted for compiles that have all returned do not count
/// toward the next compile, which takes a new baseline.
#[test]
fn new_baseline_resets_failure_count() {
    let w = dog(1000);
    let a = begin(&w, limits(60_000, 4000));
    set_rss(&w, None);
    assert_eq!(w.sample(), Some(100 * MS));
    assert_eq!(w.sample(), Some(100 * MS));
    w.end(a);
    set_rss(&w, Some(1000));
    begin(&w, limits(60_000, 4000));
    set_rss(&w, None);
    assert_eq!(
        w.sample(),
        Some(100 * MS),
        "first failure of the new compile"
    );
    assert_eq!(lines(&w), NONE);
}

/// A3 (lead, r5): a measurement that timed out (its whole wait unmetered) ends the process at
/// once; only fast failures count toward the tolerance.
#[test]
fn timed_out_measurement_fires_at_once() {
    let w = dog(1000);
    begin(&w, limits(60_000, 4000));
    set_rss(&w, None);
    *w.probe().rss_error.lock().unwrap() = io::ErrorKind::TimedOut;
    assert_eq!(w.sample(), None);
    assert_eq!(
        lines(&w),
        [line(
            "resident memory measurement timed out (ending at once)"
        )]
    );
}

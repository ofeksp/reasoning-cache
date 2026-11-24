//! The compile watchdog's decisions (M5/02c, D60 c) with a fake clock, a fake RSS source and a
//! recording terminator (B2): nothing here can end the test process. The real terminator is
//! exercised in child processes by `tests/compile_watchdog.rs`.

use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::watchdog::{Limits, MAX_POLL, MIN_POLL, Probe, Watchdog, line, watched_by};
use crate::{HostConfig, HostError};

/// A clock moved by hand, an RSS value set by hand (`None`: the measurement fails) and a
/// terminator that records its line and returns.
struct Fake {
    start: Instant,
    offset: Mutex<Duration>,
    rss: Mutex<Option<u64>>,
    lines: Mutex<Vec<String>>,
}

impl Fake {
    fn new(rss: u64) -> Self {
        Self {
            start: Instant::now(),
            offset: Mutex::new(Duration::ZERO),
            rss: Mutex::new(Some(rss)),
            lines: Mutex::default(),
        }
    }
}

impl Probe for Fake {
    fn now(&self) -> Instant {
        self.start + *self.offset.lock().unwrap()
    }
    fn rss(&self) -> io::Result<u64> {
        self.rss
            .lock()
            .unwrap()
            .ok_or_else(|| io::Error::other("x"))
    }
    fn terminate(&self, line: &str) {
        self.lines.lock().unwrap().push(line.to_owned());
    }
}

fn dog(rss: u64) -> Watchdog<Fake> {
    Watchdog::new(Fake::new(rss))
}

fn at(w: &Watchdog<Fake>, offset: Duration) {
    *probe(w).offset.lock().unwrap() = offset;
}

fn set_rss(w: &Watchdog<Fake>, rss: Option<u64>) {
    *probe(w).rss.lock().unwrap() = rss;
}

fn probe(w: &Watchdog<Fake>) -> &Fake {
    w.probe()
}

fn lines(w: &Watchdog<Fake>) -> Vec<String> {
    probe(w).lines.lock().unwrap().clone()
}

fn limits(deadline_ms: u64, growth: u64) -> Limits {
    Limits {
        deadline: Duration::from_millis(deadline_ms),
        growth,
        poll: Duration::from_millis(100),
    }
}

fn begin(w: &Watchdog<Fake>, l: Limits) -> u64 {
    w.begin(l, || Ok(())).unwrap()
}

const MS: Duration = Duration::from_millis(1);
const NS: Duration = Duration::from_nanos(1);
/// No line: the terminator was not called.
const NONE: [String; 0] = [];

/// A2: the deadline fires once the compile has run longer than it, not before.
#[test]
fn deadline_fires_past_the_deadline_and_not_before() {
    let w = dog(1000);
    at(&w, 5 * MS);
    begin(&w, limits(1000, u64::MAX));
    at(&w, 5 * MS + Duration::from_secs(1));
    assert_eq!(w.poll(), Some(100 * MS), "at the deadline: still running");
    assert_eq!(lines(&w), NONE);
    at(&w, 5 * MS + Duration::from_secs(1) + NS);
    assert_eq!(w.poll(), None);
    assert_eq!(
        lines(&w),
        [line(
            "compile time limit 1s exceeded (elapsed 1.000000001s)"
        )]
    );
}

/// A3: growth over the cap fires, growth at the cap does not; the baseline is the RSS when the
/// compile started, not when the watchdog was made or first polled.
#[test]
fn growth_over_the_cap_fires_from_the_compile_start_baseline() {
    let w = dog(100);
    set_rss(&w, Some(1000));
    begin(&w, limits(60_000, 4000));
    set_rss(&w, Some(5000));
    assert_eq!(w.poll(), Some(100 * MS), "growth 4000 is at the cap");
    assert_eq!(lines(&w), NONE);
    set_rss(&w, Some(5001));
    assert_eq!(w.poll(), None);
    assert_eq!(
        lines(&w),
        [line(
            "compile memory growth limit 4000 bytes exceeded (growth 4001 bytes)"
        )]
    );

    // A compile that starts while another runs shares the first one's baseline.
    let w = dog(1000);
    begin(&w, limits(60_000, 1000));
    set_rss(&w, Some(1800));
    begin(&w, limits(60_000, 1000));
    set_rss(&w, Some(2001));
    assert_eq!(w.poll(), None);
    assert_eq!(
        lines(&w),
        [line(
            "compile memory growth limit 1000 bytes exceeded (growth 1001 bytes)"
        )]
    );
}

/// A3: a failed measurement while a compile runs fires; one at the start refuses the compile,
/// which is then not registered.
#[test]
fn failed_measurement_fires_or_refuses() {
    let w = dog(1000);
    begin(&w, limits(60_000, 4000));
    set_rss(&w, None);
    assert_eq!(w.poll(), None);
    assert_eq!(
        lines(&w),
        [line("resident memory measurement failed (other error)")]
    );

    let w = dog(1000);
    set_rss(&w, None);
    let started = AtomicUsize::new(0);
    let refused = w.begin(limits(1, 1), || {
        started.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    assert!(matches!(refused, Err(HostError::CompileWatchdog(_))));
    assert_eq!(started.load(Ordering::SeqCst), 0);
    set_rss(&w, Some(1000));
    at(&w, Duration::from_secs(9));
    assert_eq!(w.poll(), None, "nothing registered");
    assert_eq!(lines(&w), NONE);
}

/// A3: a monitor that cannot start refuses the compile; the next compile tries again.
#[test]
fn monitor_that_cannot_start_refuses() {
    let w = dog(1000);
    let refused = w.begin(limits(1, 1), || Err(io::Error::other("no thread")));
    assert!(matches!(refused, Err(HostError::CompileWatchdog(_))));
    let started = AtomicUsize::new(0);
    let start = || {
        started.fetch_add(1, Ordering::SeqCst);
        Ok(())
    };
    w.begin(limits(1, 1), start).unwrap();
    w.begin(limits(1, 1), start).unwrap();
    assert_eq!(started.load(Ordering::SeqCst), 1, "one monitor for both");
}

/// A4: an ended compile can no longer fire, and the monitor stops once nothing runs; the next
/// compile starts a new one and takes a new baseline.
#[test]
fn ended_compile_cannot_fire() {
    let w = dog(1000);
    let id = begin(&w, limits(1000, 10));
    w.end(id);
    at(&w, Duration::from_secs(10));
    set_rss(&w, Some(1 << 40));
    assert_eq!(w.poll(), None, "the monitor stops");
    assert_eq!(lines(&w), NONE);
    let started = AtomicUsize::new(0);
    w.begin(limits(60_000, 10), || {
        started.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
    .unwrap();
    assert_eq!(started.load(Ordering::SeqCst), 1, "a new monitor");
    assert_eq!(w.poll(), Some(100 * MS), "new baseline: no growth");
}

/// A4: [`watched_by`] returns the compile's own result, on success and on error, and the
/// compile is unregistered afterwards, also when it unwinds.
#[test]
fn watched_returns_the_result_and_unregisters() {
    let w: &'static Watchdog<Fake> = Box::leak(Box::new(dog(1000)));
    let l = limits(1000, 10);
    assert_eq!(watched_by(w, l, || Ok::<u8, u8>(7)).unwrap(), Ok(7));
    assert_eq!(watched_by(w, l, || Err::<u8, u8>(3)).unwrap(), Err(3));
    let unwound = std::panic::catch_unwind(|| watched_by(w, l, || panic!("compile panicked")));
    assert!(unwound.is_err());
    at(w, Duration::from_secs(10));
    set_rss(w, Some(1 << 40));
    assert_eq!(w.poll(), None, "nothing is registered");
    assert_eq!(lines(w), NONE);
}

/// A5: concurrent compiles each have their own deadline and share one baseline and the
/// smallest cap; the poll interval is the shortest.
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
    assert_eq!(w.poll(), None, "growth 500 over a's cap of 100");
    assert_eq!(
        lines(&w),
        [line(
            "compile memory growth limit 100 bytes exceeded (growth 500 bytes)"
        )]
    );

    let w = dog(1000);
    let a = begin(&w, limits(1000, 100));
    at(&w, 500 * MS);
    let mut b_limits = limits(5000, 1000);
    b_limits.poll = 30 * MS;
    begin(&w, b_limits);
    set_rss(&w, Some(1500));
    w.end(a);
    assert_eq!(
        w.poll(),
        Some(30 * MS),
        "b alone: cap 1000, baseline still 1000"
    );
    at(&w, Duration::from_millis(5500));
    assert_eq!(
        w.poll(),
        Some(30 * MS),
        "b's own deadline is 5 s from its start"
    );
    at(&w, Duration::from_millis(5500) + NS);
    assert_eq!(w.poll(), None);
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
    assert_eq!(w.poll(), None);
    assert_eq!(
        lines(&w),
        [line(
            "compile time limit 1s exceeded (elapsed 1.000000001s)"
        )]
    );
}

/// A6: the limits are mandatory: zero is refused, and the poll interval has a floor and a
/// ceiling. The defaults are D60 c's.
#[test]
fn compile_limits_are_validated() {
    let d = HostConfig::default();
    assert_eq!(d.max_compile_time, Duration::from_secs(600));
    assert_eq!(d.max_compile_rss_growth, 8 << 30);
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

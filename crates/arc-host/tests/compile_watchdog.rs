//! M5/02c (D60 c): the compile watchdog ends the process for real, in a child process.
//!
//! The parent tests re-run this test binary with `ARC_WATCHDOG_CHILD` set, filtered to
//! [`child_entry`], which compiles a real component under limits it is certain to exceed
//! whatever the machine's speed: the component takes many poll intervals to compile even on a
//! machine far faster than any measured, and the limits fire at the first poll (a deadline of
//! 1 ns, or a resident-memory growth cap of 1 byte). Without the variable [`child_entry`] does
//! nothing, so no test binary is ever ended by the real terminator except these children.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::Read as _;
use std::os::unix::process::ExitStatusExt as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use arc_host::{BuildOptions, CacheModule, HostConfig, HostEngine, build_guest};

/// Set in the child to the scenario it runs.
const CHILD_VAR: &str = "ARC_WATCHDOG_CHILD";
/// The `deadline-build` scenario's directory (the fake cargo writes its pid there).
const DIR_VAR: &str = "ARC_WATCHDOG_DIR";

/// LEB128 of `value`.
fn leb(out: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = u8::try_from(value & 0x7f).unwrap();
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// One function body of about `bytes` bytes that keeps a third of them as values on the
/// operand stack: `k` x `i32.const 1`, `k - 1` x `i32.add`, `drop` (security round 2 of D55 e;
/// quick to generate and compiles for seconds, D60 c).
fn stack_body(bytes: usize) -> Vec<u8> {
    let k = (bytes.saturating_sub(3) / 3).max(1);
    let mut body = vec![0x00]; // no locals
    for _ in 0..k {
        body.extend([0x41, 0x01]);
    }
    body.extend(std::iter::repeat_n(0x6a, k - 1));
    body.extend([0x1a, 0x0b]);
    body
}

/// One body of about `bytes` bytes of straight-line arithmetic on one local.
fn linear_body(bytes: usize) -> Vec<u8> {
    let mut body = vec![0x01, 0x01, 0x7f]; // one i32 local
    for _ in 0..bytes / 7 {
        body.extend([0x20, 0x00, 0x41, 0x01, 0x6a, 0x21, 0x00]);
    }
    body.push(0x0b);
    body
}

/// One body of about `bytes` bytes over 1000 `i32` locals: each step adds two pseudo-random
/// locals into a third and then branches out if local 0 is set, so the function has a block
/// per step and many values live across them (register allocation's hard case).
fn live_body(bytes: usize) -> Vec<u8> {
    let mut body = vec![0x01, 0xe8, 0x07, 0x7f]; // 1000 i32 locals
    let mut x: u32 = 1;
    let mut local = |body: &mut Vec<u8>, op: u8| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        body.push(op);
        leb(body, usize::try_from((x >> 8) % 1000).unwrap());
    };
    while body.len() + 16 < bytes {
        local(&mut body, 0x20);
        local(&mut body, 0x20);
        body.push(0x6a);
        local(&mut body, 0x21);
        body.extend([0x20, 0x00, 0x0d, 0x00]);
    }
    body.push(0x0b);
    body
}

/// A core module of `count` functions `() -> ()`, each with `body`.
fn core_module(count: usize, body: &[u8]) -> Vec<u8> {
    let section = |out: &mut Vec<u8>, id: u8, contents: &[u8]| {
        out.push(id);
        leb(out, contents.len());
        out.extend_from_slice(contents);
    };
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(&mut module, 1, &[1, 0x60, 0, 0]);
    let mut funcs = Vec::new();
    leb(&mut funcs, count);
    funcs.extend(std::iter::repeat_n(0, count));
    section(&mut module, 3, &funcs);
    let mut code = Vec::new();
    leb(&mut code, count);
    for _ in 0..count {
        leb(&mut code, body.len());
        code.extend_from_slice(body);
    }
    section(&mut module, 10, &code);
    module
}

/// A valid component (one `run`, no imports) that also holds `module`, uninstantiated, which
/// wasmtime still compiles natively.
fn component_holding(module: &[u8]) -> Vec<u8> {
    let wrapper = wat::parse_str(
        r#"(component
            (core module)
            (core module $m
                (memory (export "mem") 1)
                (func (export "run") (result i32) (i32.const 0)))
            (core instance $i (instantiate $m))
            (alias core export $i "mem" (core memory $mem))
            (func (export "run") (result (result (error string)))
                (canon lift (core func $i "run") (memory $mem))))"#,
    )
    .unwrap();
    // The placeholder `(core module)`: section 1, 8 bytes, an empty core module.
    let placeholder = b"\x01\x08\0asm\x01\0\0\0";
    let at = wrapper
        .windows(placeholder.len())
        .position(|w| w == placeholder)
        .unwrap();
    let mut out = wrapper[..at].to_vec();
    out.push(1);
    leb(&mut out, module.len());
    out.extend_from_slice(module);
    out.extend_from_slice(&wrapper[at + placeholder.len()..]);
    out
}

/// Four stack-heavy functions of ~1 MB: several seconds of Cranelift on the development
/// machine (D60 c), so hundreds of 10 ms polls.
fn slow_component() -> Vec<u8> {
    component_holding(&core_module(4, &stack_body(1_000_000)))
}

/// The scenario's limits: the deadline ones fire at the timer's first check (1 ms after the
/// compile starts), `memory` at the first measurement that sees one more resident byte than
/// the baseline.
fn child_config(scenario: &str) -> HostConfig {
    let mut config = HostConfig::default();
    config.compile_poll_interval = Duration::from_millis(10);
    match scenario {
        "deadline" | "deadline-blocked" | "deadline-build" => {
            config.max_compile_time = Duration::from_nanos(1);
        }
        "memory" => config.max_compile_rss_growth = 1,
        other => panic!("unknown scenario {other}"),
    }
    config
}

/// The child half: compiles [`slow_component`] under the scenario's limits. Does nothing
/// unless [`CHILD_VAR`] is set.
#[test]
fn child_entry() {
    let Ok(scenario) = std::env::var(CHILD_VAR) else {
        return;
    };
    let engine = HostEngine::new(&child_config(&scenario)).unwrap();
    let wasm = slow_component();
    if scenario == "deadline-blocked" {
        // Fill stderr (a pipe nobody reads) while holding std's stderr lock forever.
        std::thread::spawn(|| {
            let mut err = std::io::stderr().lock();
            loop {
                let _ = std::io::Write::write_all(&mut err, &[b'x'; 4096]);
            }
        });
        std::thread::sleep(Duration::from_millis(200));
    }
    if scenario == "deadline-build" {
        // A host build whose `cargo` (the fake on PATH) writes its pid and then sleeps.
        let dir = std::path::PathBuf::from(std::env::var(DIR_VAR).unwrap());
        let target = dir.join("target");
        std::thread::spawn(move || {
            let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
            let _ = build_guest(&manifest, "x", &target, &BuildOptions::default());
        });
        let start = Instant::now();
        while !dir.join("pid").exists() {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the build did not start"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let result = CacheModule::compile(&engine, &wasm);
    // Reaching this line means the watchdog did not end the process.
    println!("CHILD-SURVIVED {}", result.is_ok());
}

/// What a child run produced.
struct ChildRun {
    signal: Option<i32>,
    code: Option<i32>,
    stdout: String,
    stderr: String,
    elapsed: Duration,
}

/// Runs [`child_entry`] in a child process for `scenario`; `read_stderr` false leaves the
/// child's stderr pipe unread. The child must end within 120 s.
fn run_child(scenario: &str, read_stderr: bool) -> ChildRun {
    run_child_with(scenario, read_stderr, &[])
}

/// [`run_child`] with extra environment variables.
fn run_child_with(scenario: &str, read_stderr: bool, env: &[(&str, &str)]) -> ChildRun {
    let exe = std::env::current_exe().unwrap();
    let mut child = Command::new(exe)
        .args(["--exact", "child_entry", "--nocapture", "--test-threads=1"])
        .env(CHILD_VAR, scenario)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let mut stdout_pipe = child.stdout.take().unwrap();
    let stdout = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout_pipe.read_to_string(&mut s);
        s
    });
    let mut stderr_pipe = child.stderr.take().unwrap();
    let stderr = if read_stderr {
        Some(std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stderr_pipe.read_to_string(&mut s);
            s
        }))
    } else {
        // Held open, never read: the child's stderr fills up.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(130));
            drop(stderr_pipe);
        });
        None
    };
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            panic!("the child did not end within 120 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let elapsed = start.elapsed();
    ChildRun {
        signal: status.signal(),
        code: status.code(),
        stdout: stdout.join().unwrap(),
        stderr: stderr.map_or_else(String::new, |h| h.join().unwrap()),
        elapsed,
    }
}

/// A2, B1: past the deadline the process ends with SIGKILL after one stderr line naming the
/// limit, its value and the elapsed time.
#[test]
fn deadline_ends_the_process() {
    let run = run_child("deadline", true);
    assert_eq!(
        (run.signal, run.code),
        (Some(9), None),
        "stdout {:?} stderr {:?}",
        run.stdout,
        run.stderr
    );
    assert!(!run.stdout.contains("CHILD-SURVIVED"), "{}", run.stdout);
    let line = run
        .stderr
        .lines()
        .find(|l| l.starts_with("arc: compile watchdog:"))
        .unwrap_or_else(|| panic!("no watchdog line in {:?}", run.stderr));
    assert!(
        line.starts_with("arc: compile watchdog: compile time limit 1ns exceeded (elapsed "),
        "{line}"
    );
    assert!(
        line.ends_with("); ending the process with SIGKILL"),
        "{line}"
    );
    // A2 (tests m-2): detected within one poll interval of the deadline (loose for load).
    let elapsed = line
        .split("(elapsed ")
        .nth(1)
        .and_then(|r| r.split(')').next())
        .unwrap();
    assert!(
        debug_ms(elapsed) < 200.0,
        "fired {elapsed} after the deadline"
    );
}

/// Milliseconds in a `Duration`'s `Debug` text (`12ns`, `3.5µs`, `1.2ms`, `2s`).
fn debug_ms(text: &str) -> f64 {
    for (unit, per_ms) in [("ns", 1e-6), ("µs", 1e-3), ("ms", 1.0), ("s", 1e3)] {
        if let Some(v) = text.strip_suffix(unit) {
            return v.parse::<f64>().unwrap() * per_ms;
        }
    }
    panic!("not a duration: {text}")
}

/// A3, B1: growth of this process's resident memory over the cap ends the process likewise.
#[test]
fn memory_growth_ends_the_process() {
    let run = run_child("memory", true);
    assert_eq!(
        (run.signal, run.code),
        (Some(9), None),
        "stdout {:?} stderr {:?}",
        run.stdout,
        run.stderr
    );
    let line = run
        .stderr
        .lines()
        .find(|l| l.starts_with("arc: compile watchdog:"))
        .unwrap_or_else(|| panic!("no watchdog line in {:?}", run.stderr));
    assert!(
        line.starts_with(
            "arc: compile watchdog: compile memory growth limit 1 bytes exceeded (growth "
        ),
        "{line}"
    );
    assert!(
        line.ends_with(" bytes); ending the process with SIGKILL"),
        "{line}"
    );
}

/// B1: with stderr a full pipe and std's stderr lock held by another thread, the process
/// still ends, within the stderr grace (one poll interval) of the detection (the bound here
/// is loose: it covers the child's start, its 200 ms of filling and a loaded machine).
#[test]
fn process_ends_with_stderr_blocked() {
    let run = run_child("deadline-blocked", false);
    assert_eq!(
        (run.signal, run.code),
        (Some(9), None),
        "stdout {:?}",
        run.stdout
    );
    assert!(!run.stdout.contains("CHILD-SURVIVED"), "{}", run.stdout);
    assert!(run.elapsed < Duration::from_secs(5), "{:?}", run.elapsed);
}

/// Codex M5: when the watchdog ends the process, a running host build's process group (its
/// `cargo`, here a fake that sleeps) is killed first, so it does not outlive its supervisor.
#[test]
fn host_build_group_dies_with_the_process() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let cargo = bin.join("cargo");
    let pid_file = dir.path().join("pid");
    std::fs::write(
        &cargo,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 30\n",
            pid_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let dir_text = dir.path().display().to_string();
    let run = run_child_with(
        "deadline-build",
        true,
        &[("PATH", &path), (DIR_VAR, &dir_text)],
    );
    assert_eq!((run.signal, run.code), (Some(9), None), "{}", run.stderr);
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    let start = Instant::now();
    while rustix::process::test_kill_process(pid).is_ok() {
        // No kill on failure: the pid may already be reused; the fake ends on its own (30 s).
        assert!(
            start.elapsed() <= Duration::from_secs(3),
            "the build's cargo outlived the watchdog's exit"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Makes one measured core module.
type Shape = Box<dyn Fn() -> Vec<u8>>;

/// A6 measurement (D60 c), not a test: compiles each shape named in `ARC_MEASURE` (or all)
/// once with default limits and prints its size and time; run it in release under
/// `/usr/bin/time -l` for the peak RSS. Within the 4 MiB generated and 16 MiB stored caps and
/// the 1 MiB body cap.
#[test]
#[ignore = "measurement: run by hand, see D60 c"]
fn measure_compile_shapes() {
    let mib = 1 << 20;
    let body = 1_040_000; // under the 1 MiB body cap with its headers
    let shapes: Vec<(&str, Shape)> = vec![
        (
            "stack-4m",
            Box::new(move || core_module(4, &stack_body(body))),
        ),
        (
            "stack-16m",
            Box::new(move || core_module(16, &stack_body(body))),
        ),
        (
            "linear-4m",
            Box::new(move || core_module(4, &linear_body(body))),
        ),
        (
            "linear-16m",
            Box::new(move || core_module(16, &linear_body(body))),
        ),
        (
            "live-4m",
            Box::new(move || core_module(4, &live_body(body))),
        ),
        (
            "live-16m",
            Box::new(move || core_module(16, &live_body(body))),
        ),
        (
            "small-4m",
            Box::new(|| core_module(1300, &linear_body(3000))),
        ),
        (
            "small-16m",
            Box::new(|| core_module(5300, &linear_body(3000))),
        ),
    ];
    let wanted = std::env::var("ARC_MEASURE").ok();
    let mut config = HostConfig::default();
    config.max_compile_time = Duration::from_secs(3600);
    config.max_compile_rss_growth = 64 * 1024 * mib;
    let engine = HostEngine::new(&config).unwrap();
    for (name, make) in shapes {
        if wanted
            .as_deref()
            .is_some_and(|w| !w.split(',').any(|x| x == name))
        {
            continue;
        }
        let wasm = component_holding(&make());
        let start = Instant::now();
        let result = CacheModule::compile(&engine, &wasm);
        println!(
            "{name}: {} bytes, {:.2} s, ok {}",
            wasm.len(),
            start.elapsed().as_secs_f64(),
            result.is_ok()
        );
    }
}

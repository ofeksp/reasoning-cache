//! The recorded live showcase run, replayed (M5/10c C2b, D69 c): `scripts/showcase` in its
//! default replay mode on the committed `tests/fixtures/mvp` (the manager's live run at
//! `14360a7`), with this test's own `arc`, a new run directory in a private temp dir and an
//! environment without a key, `ARC_LIVE`, budget or recording variables: nothing is sent. It
//! checks the replay against the recorded run (`fixtures/mvp/run/`), `arc calibrate` on the
//! recorded vectors against the committed `calibration.json`, and the MVP pass as PLAN
//! defines it, from this file's own table rather than the recording (Codex B11). Test
//! binaries named `e2e*` run in `scripts/gate full`.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mvp")
}

/// The run's steps, in order (B3r).
const STEPS: [&str; 11] = [
    "01-solve",
    "02-build",
    "03-show",
    "04-calibrate",
    "05-serve-01",
    "06-serve-02",
    "07-serve-03",
    "08-serve-04",
    "09-serve-05",
    "10-serve-06",
    "11-serve-07",
];

/// The MVP pass (PLAN M5, spec C2b), this test's own constant: (variant, the first stdout
/// lines allowed, the hit's answer, whether an `equivalence` span closes). 05 may be refused
/// by either number gate (B2's table allows both). 03 (reworded) and 04 pass T's equivalence
/// check; 06's not-equivalent fallback prints T's `difference` lines before its answer
/// (M5/13c C1), checked below. 07 falls back with S's own wording (`90 km/h`), not compared.
/// The recording is the M5/14 re-record at `bc9c54e` (02 prints `680.0` since D73).
const PASS: [(&str, &[&str], Option<&str>, bool); 7] = [
    ("01", &["outcome hit"], Some("437.5"), false),
    ("02", &["outcome hit"], Some("680.0"), false),
    ("03", &["outcome hit"], Some("437.5"), true),
    ("04", &["outcome hit"], Some("181.5"), true),
    (
        "05",
        &[
            "outcome fallback reason=unexplained-number",
            "outcome fallback reason=value-not-in-question",
        ],
        None,
        false,
    ),
    (
        "06",
        &["outcome fallback reason=not-equivalent"],
        None,
        true,
    ),
    (
        "07",
        &["outcome fallback reason=below-threshold"],
        None,
        false,
    ),
];

/// Most bytes read from one recorded or replayed file (spec C2b, Bounds).
const READ_CAP: u64 = 1 << 20;

/// Stops a showcase run that does not finish (it compiles the cache's guests on a debug `arc`).
const TIMEOUT: Duration = Duration::from_secs(600);

/// Stops the `path_of` helper (`script_path_of`), which reads one stderr.
const PATH_OF_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a timed-out group has after SIGTERM before SIGKILL: `arc build` handles SIGTERM
/// itself (D53) and can stop the guest Cargo it started in a process group of its own, which
/// a SIGKILL of this group would leave running.
const GRACE: Duration = Duration::from_secs(10);

fn read(path: &Path) -> String {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .take(READ_CAP + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(
        bytes.len() as u64 <= READ_CAP,
        "{} is over 1 MiB",
        path.display()
    );
    String::from_utf8(bytes).unwrap()
}

/// A temp directory only its owner can use, whatever the umask.
fn private_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

/// `name` from the real environment, else `$HOME/<default>` (as `scripts/showcase` resolves
/// `RUSTUP_HOME` and `CARGO_HOME`): the replayed build compiles its guests with them.
fn real_var(name: &str, default: &str) -> PathBuf {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map_or_else(
            || PathBuf::from(std::env::var_os("HOME").unwrap()).join(default),
            PathBuf::from,
        )
}

/// `program` with only `PATH`, `home` (and its XDG dirs, as the script sets them for its replay
/// steps), a private `TMPDIR` and the real `CARGO_HOME` and `RUSTUP_HOME`: no key,
/// `ANTHROPIC_BASE_URL`, `ARC_LIVE`, `ARC_SHOWCASE_LIVE`, `ARC_RECORD`, `ARC_FIXTURES_DIR`,
/// `ARC_BUDGET_USD` or `ARC_SHOWCASE_BUILD_CAP`.
fn clean(program: &Path, home: &Path, tmp: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("TMPDIR", tmp)
        .env("CARGO_HOME", real_var("CARGO_HOME", ".cargo"))
        .env("RUSTUP_HOME", real_var("RUSTUP_HOME", ".rustup"));
    cmd
}

/// Runs `cmd` in a new process group of its own with `input` on its stdin (or none), so a
/// time-out stops the script and the step it is running (only that group, which this test
/// created): SIGTERM, then SIGKILL if the group is still there after [`GRACE`].
fn run_with(cmd: &mut Command, input: Option<Vec<u8>>, timeout: Duration) -> Output {
    use std::io::Write as _;
    let mut child = cmd
        .process_group(0)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let group = child.id();
    let stdin = child.stdin.take();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let (Some(mut pipe), Some(bytes)) = (stdin, input) {
            // A child that exits early closes the pipe: its status tells why.
            pipe.write_all(&bytes).ok();
        }
        tx.send(child.wait_with_output())
    });
    if let Ok(output) = rx.recv_timeout(timeout) {
        return output.unwrap();
    }
    let signal = |name: &str| {
        Command::new("kill")
            .arg(format!("-{name}"))
            .arg("--")
            .arg(format!("-{group}"))
            .status()
            .ok();
    };
    // The group outlives the direct child when a step ignores SIGTERM with its streams
    // redirected, so the grace runs on the group, not on the child's exit. SIGKILL then goes
    // only to a group that still has members: once it is gone and its leader reaped, its id
    // may be reused by an unrelated group, which must never be signalled.
    signal("TERM");
    let deadline = std::time::Instant::now() + GRACE;
    while std::time::Instant::now() < deadline && group_alive(group) {
        std::thread::sleep(Duration::from_millis(100));
    }
    if group_alive(group) {
        signal("KILL");
    }
    // Reap the child (its pipes close once the whole group is gone).
    rx.recv_timeout(Duration::from_secs(10)).ok();
    panic!("{cmd:?} did not finish within {timeout:?}");
}

/// Whether process group `group` has a member (`kill -0 -- -<group>`). A probe that cannot
/// run counts as alive, so it never skips the SIGKILL; a failing probe (no such group, or one
/// not ours) counts as gone.
fn group_alive(group: u32) -> bool {
    Command::new("kill")
        .args(["-0", "--", &format!("-{group}")])
        .stderr(Stdio::null())
        .status()
        .map_or(true, |s| s.success())
}

/// Whether process `pid` has gone, waiting up to 5 s for it to go (a killed process may take
/// a moment to be reaped by its new parent).
fn pid_gone(pid: &str) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let alive = Command::new("kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !alive {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The pid in `file`, polling up to 5 s for it to appear (it is written by a process the
/// test spawned, renamed into place so it is never read half-written).
fn read_pid(file: &Path) -> Option<String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(pid) = std::fs::read_to_string(file) {
            return Some(pid.trim().to_owned());
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn run(cmd: &mut Command) -> Output {
    run_with(cmd, None, TIMEOUT)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// C2's exempt `arc show` lines: the store path and the recorded component digests (a host
/// compile of the same source is not guaranteed byte-reproducible).
fn exempt(line: &str) -> Option<&'static str> {
    if line.starts_with("cache store: ") {
        Some("cache store")
    } else if line
        .trim_start()
        .starts_with("component digest (recorded, not read): ")
    {
        Some("component digest")
    } else {
        None
    }
}

/// The `answer` line's value as `scripts/lib/showcase_report.py`'s own `answer_of` reads it
/// (M5/15b C3: on a hit the value after the leftmost ` = ` whose remainder is one complete JSON
/// value, unescaped; a cut or unparsed line is the script's `[cut] …` / `[unparsed] …` text,
/// which never equals an expected answer), so this test and the report cannot drift apart.
fn answer_of(stdout: &str) -> String {
    script_call("answer_of(sys.stdin.read())[1]", stdout, &[])
}

/// A plain decimal (`-?[0-9]+(\.[0-9]+)?`) without trailing fractional zeros, so `680` and
/// `680.0` compare equal; anything else as it is.
fn decimal(value: &str) -> String {
    let digits = value.strip_prefix('-').unwrap_or(value);
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let plain = !whole.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && (!digits.contains('.') || !frac.is_empty())
        && frac.bytes().all(|b| b.is_ascii_digit());
    if !plain {
        return value.to_owned();
    }
    let frac = frac.trim_end_matches('0');
    let sign = if value.starts_with('-') { "-" } else { "" };
    if frac.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{frac}")
    }
}

/// Whether `stderr` has the close line of the serve's own span (`… serve{…}: <target>: close
/// time.busy=…`, not a child span's), as `e2e_serve_cli` matches it: the trace was on, so a
/// missing `equivalence` close is evidence and not an empty stderr.
fn serve_span_closed(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        line.split_once(" serve{")
            .and_then(|(_, rest)| rest.split_once('}'))
            .and_then(|(_, rest)| rest.strip_prefix(": "))
            .and_then(|rest| rest.split_once(": "))
            .is_some_and(|(target, tail)| {
                !target.is_empty()
                    && !target.contains(char::is_whitespace)
                    && tail.starts_with("close time.busy=")
            })
    })
}

/// The path `scripts/lib/showcase_report.py`'s own `path_of` reads from a `--trace info`
/// stderr and an outcome (B3'): the script runs under `python3 -I -B` with the stderr on its
/// stdin, so this test and the report's summary cannot drift apart. It runs
/// through [`run_with`], bounded by [`PATH_OF_TIMEOUT`].
fn script_path_of(stderr: &str, outcome: &str) -> String {
    script_call("path_of(sys.stdin.read(), sys.argv[2])", stderr, &[outcome])
}

/// `expr` (a call on the script's module, bound as `mod`'s names) evaluated by
/// `scripts/lib/showcase_report.py` under `python3 -I -B`, with `input` on its stdin and `args`
/// as `sys.argv[2..]`; its `str` on stdout.
fn script_call(expr: &str, input: &str, args: &[&str]) -> String {
    let script = repo().join("scripts/lib/showcase_report.py");
    let program = format!(
        "import importlib.util, sys\n\
         spec = importlib.util.spec_from_file_location('showcase_report', sys.argv[1])\n\
         mod = importlib.util.module_from_spec(spec)\n\
         spec.loader.exec_module(mod)\n\
         sys.stdout.write(str(mod.{expr}))\n"
    );
    let out = run_with(
        Command::new("python3")
            .arg("-I")
            .arg("-B")
            .arg("-c")
            .arg(program)
            .arg(&script)
            .args(args),
        Some(input.as_bytes().to_vec()),
        PATH_OF_TIMEOUT,
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    text(&out.stdout)
}

#[test]
fn recorded_showcase_replays_and_passes_the_mvp() {
    let tmp = private_tempdir();
    let home = tmp.path().join("home");
    let scratch = tmp.path().join("tmp");
    for dir in [&home, &scratch] {
        std::fs::create_dir(dir).unwrap();
    }
    let run_dir = tmp.path().join("run");
    let arc = Path::new(env!("CARGO_BIN_EXE_arc"));

    // The script in its default mode: no --replay flag, so it replays tests/fixtures/mvp.
    let out = run(clean(&repo().join("scripts/showcase"), &home, &scratch)
        .arg("--arc")
        .arg(arc)
        .arg("--out")
        .arg(&run_dir));
    assert!(
        out.status.success(),
        "showcase exit {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        text(&out.stdout),
        text(&out.stderr)
    );
    let record: serde_json::Value = serde_json::from_str(&read(&run_dir.join("run.json"))).unwrap();
    assert_eq!(record["mode"], "replay", "{record}");
    assert_eq!(record["steps"], serde_json::json!(STEPS), "{record}");
    assert!(run_dir.join("report.html").is_file());

    let step =
        |root: &Path, name: &str, file: &str| read(&root.join("steps").join(name).join(file));
    let recorded = fixtures().join("run");
    for name in STEPS {
        assert_eq!(step(&run_dir, name, "status"), "0\n", "{name}");
        assert_eq!(step(&recorded, name, "status"), "0\n", "{name} (recorded)");
    }

    // S's solve: its stdout and the transcript it wrote equal the recording.
    assert_eq!(
        step(&run_dir, "01-solve", "stdout"),
        step(&recorded, "01-solve", "stdout"),
        "01-solve: stdout"
    );
    assert_eq!(
        read(&run_dir.join("transcript.txt")),
        read(&recorded.join("transcript.txt")),
        "the solve's transcript"
    );

    // The build: its functions equal the recorded ones, and there are at least three (C2).
    let functions = |stdout: &str| -> Vec<String> {
        stdout
            .lines()
            .filter(|l| l.starts_with("function: "))
            .map(str::to_owned)
            .collect()
    };
    let built = functions(&step(&run_dir, "02-build", "stdout"));
    assert_eq!(built, functions(&step(&recorded, "02-build", "stdout")));
    assert!(built.len() >= 3, "{built:?}");

    // `arc show`: equal line for line, save the exempt lines (which must still line up).
    let shown = step(&run_dir, "03-show", "stdout");
    let shown_then = step(&recorded, "03-show", "stdout");
    assert_eq!(
        shown.split('\n').count(),
        shown_then.split('\n').count(),
        "arc show's line count"
    );
    for (i, (now, then)) in shown.split('\n').zip(shown_then.split('\n')).enumerate() {
        match (exempt(now), exempt(then)) {
            (Some(a), Some(b)) => assert_eq!(a, b, "arc show line {}", i + 1),
            _ => assert_eq!(now, then, "arc show line {}", i + 1),
        }
    }

    // Each serve's stdout equals the recording byte for byte.
    for (variant, ..) in PASS {
        let name = STEPS
            .iter()
            .find(|s| s.ends_with(&format!("-serve-{variant}")))
            .unwrap();
        let (now, then) = (
            step(&run_dir, name, "stdout"),
            step(&recorded, name, "stdout"),
        );
        assert_eq!(now, then, "{name}: stdout");
        assert!(
            now.lines().any(|l| l.starts_with("answer ")),
            "{name}: {now}"
        );
    }

    // `arc calibrate` on the recorded vectors writes the committed calibration (the script's
    // replay mode only copies it). The store's key is under the run's HOME.
    let calibration = tmp.path().join("calibration.json");
    let out = run(clean(arc, &run_dir.join("home"), &scratch)
        .arg("calibrate")
        .arg("--store")
        .arg(run_dir.join("store"))
        .arg("--dev")
        .arg(run_dir.join("inputs/dev.tsv"))
        .arg("--out")
        .arg(&calibration)
        .arg("--replay")
        .arg(fixtures().join("calibrate")));
    assert!(out.status.success(), "arc calibrate: {}", text(&out.stderr));
    assert_eq!(
        read(&calibration),
        read(&fixtures().join("calibration.json")),
        "the calibration differs from the committed one"
    );

    // The MVP pass from this file's table, on this replay's own output and stderr.
    for (variant, first, answer, equivalence) in PASS {
        let name = STEPS
            .iter()
            .find(|s| s.ends_with(&format!("-serve-{variant}")))
            .unwrap();
        let stdout = step(&run_dir, name, "stdout");
        let line = stdout.lines().next().unwrap_or_default();
        assert!(
            first.contains(&line),
            "{name}: {line:?}, expected one of {first:?}"
        );
        if line == "outcome fallback reason=not-equivalent" {
            assert!(
                stdout
                    .lines()
                    .nth(1)
                    .is_some_and(|l| l.starts_with("difference ")),
                "{name}: no `difference` line after the outcome:\n{stdout}"
            );
        }
        if let Some(expected) = answer {
            assert_eq!(
                decimal(&answer_of(&stdout)),
                decimal(expected),
                "{name}: answer"
            );
        }
        let outcome = if line == "outcome hit" {
            "hit"
        } else {
            "fallback"
        };
        let stderr = step(&run_dir, name, "stderr");
        assert!(
            serve_span_closed(&stderr),
            "{name}: no closed serve span in its stderr:\n{stderr}"
        );
        let path = script_path_of(&stderr, outcome);
        let want = match (equivalence, outcome) {
            (true, _) => "equivalence",
            (false, "hit") => "fast",
            (false, _) => "-",
        };
        assert_eq!(path, want, "{name}: path");
    }

    // M5/15b D2: the report's own verdicts on this replay (the script's `summary`, not a
    // re-implementation): every variant of the recording matches, 07's fallback `90 km/h`
    // included (D75 d).
    let out = run_with(
        Command::new("python3")
            .arg("-I")
            .arg("-B")
            .arg(repo().join("scripts/lib/showcase_report.py"))
            .arg("summary")
            .arg(&run_dir),
        None,
        PATH_OF_TIMEOUT,
    );
    assert!(out.status.success(), "summary: {}", text(&out.stderr));
    let summary = text(&out.stdout);
    let variants: Vec<&str> = summary
        .lines()
        .filter(|l| l.starts_with("variant "))
        .collect();
    assert_eq!(variants.len(), PASS.len(), "{summary}");
    assert!(
        !summary.contains("mismatch"),
        "the report flags a mismatch:\n{summary}"
    );
}

#[test]
fn decimals_compare_without_trailing_zeros() {
    assert_eq!(decimal("680.0"), decimal("680"));
    assert_eq!(decimal("437.50"), "437.5");
    assert_eq!(decimal("-1.0"), "-1");
    assert_ne!(decimal("181.5"), decimal("181.05"));
    assert_eq!(decimal("90 km/h"), "90 km/h");
    assert_eq!(decimal("1."), "1.");
    assert_eq!(answer_of("outcome hit\nanswer x = 437.5\n"), "437.5");
    assert_eq!(answer_of("outcome fallback\nanswer 90 km/h\n"), "90 km/h");
    // M5/15b C1, C3: the script's parser, not the last ` = `.
    assert_eq!(
        answer_of("outcome hit\nanswer result = \"x = 4\"\n"),
        "x = 4"
    );
    assert_eq!(answer_of("outcome hit\nanswer a = b = 4\n"), "4");
    assert!(answer_of("outcome hit\nanswer x = 4\u{2026}[cut]\n").starts_with("[cut] "));
}

#[test]
fn serve_span_close_is_the_serve_span_itself() {
    let close = "2026-11-27T00:00:00Z  INFO serve{id=3}: arc_serve::serve: close time.busy=1ms";
    assert!(serve_span_closed(&format!("x\n{close}\ny\n")));
    for not in [
        "",
        "2026-11-27T00:00:00Z  INFO serve{id=3}: arc_serve::serve: new",
        "2026-11-27T00:00:00Z  INFO serve{id=3}:match: arc_serve::serve: close time.busy=1ms",
        "2026-11-27T00:00:00Z  INFO serve{id=3}:match{ms=1}: arc_serve::flow: close time.busy=1ms",
        "2026-11-27T00:00:00Z  INFO observe{id=3}: arc_serve::serve: close time.busy=1ms",
    ] {
        assert!(!serve_span_closed(not), "{not}");
    }
}

#[test]
fn time_out_stops_the_group_and_the_helper_sees_stdin() {
    let out = run_with(
        Command::new("python3").args([
            "-I",
            "-c",
            "import sys; sys.stdout.write(sys.stdin.read().upper())",
        ]),
        Some(b"abc".to_vec()),
        PATH_OF_TIMEOUT,
    );
    assert!(out.status.success());
    assert_eq!(text(&out.stdout), "ABC");
    // A group that does not trap SIGTERM stops on it, well within the grace.
    let started = std::time::Instant::now();
    let stopped = std::panic::catch_unwind(|| {
        run_with(
            Command::new("sh").args(["-c", "sleep 30 & sleep 30; wait"]),
            None,
            Duration::from_millis(200),
        )
    });
    assert!(stopped.is_err());
    assert!(started.elapsed() < GRACE, "{:?}", started.elapsed());
    // A group that ignores SIGTERM (inherited by its `sleep`s) gets SIGKILL after the grace;
    // so does a TERM-ignoring step with its streams redirected (it holds no captured pipe)
    // once its parent shell has exited on SIGTERM. Each leaves a PID that must be gone. The
    // TERM-ignoring process writes its pid file (atomically) only once it ignores SIGTERM, and
    // the time-out covers that setup comfortably even under load; one stopped before that
    // writes no pid file, so the case fails loudly rather than passing without testing SIGKILL.
    let dir = private_tempdir();
    let setup = Duration::from_secs(3);
    for (case, script) in [
        (
            "trapping group",
            "trap '' TERM; sleep 60 & echo $! > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"; \
             sleep 60; wait",
        ),
        (
            "redirected step",
            "sh -c 'trap \"\" TERM; echo $$ > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"; exec sleep 60' \
             sh \"$1\" </dev/null >/dev/null 2>&1 & sleep 60",
        ),
    ] {
        let pidfile = dir.path().join("pid");
        let started = std::time::Instant::now();
        let stopped = std::panic::catch_unwind(|| {
            run_with(
                Command::new("sh").args(["-c", script, "sh"]).arg(&pidfile),
                None,
                setup,
            )
        });
        assert!(stopped.is_err(), "{case}");
        let took = started.elapsed();
        assert!(
            took >= setup + GRACE && took < GRACE * 3,
            "{case}: {took:?}"
        );
        let pid = read_pid(&pidfile).unwrap_or_else(|| panic!("{case}: no pid file"));
        assert!(pid_gone(&pid), "{case}: pid {pid} survived");
        std::fs::remove_file(&pidfile).unwrap();
    }
}

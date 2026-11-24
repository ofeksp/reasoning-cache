//! A scripted container engine for tests (feature `test-support`): no runtime is run. The
//! crate-private runner trait stays private; other crates get only [`FakeEngine`].
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::missing_panics_doc,
    missing_docs
)]

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::discovery::{Kind, Runtime};
use super::runner::{Bounds, Call, End, Runner};
use super::{ContainerBuild, ContainerError, ContainerJobs, inputs_label};
use crate::FunctionBuildConfig;

/// Answers one call, or `None` to fall through to the working engine.
pub(crate) type Responder = dyn Fn(&Call, Option<&[u8]>, &AtomicBool) -> Option<End> + Send + Sync;

/// One recorded call: the invocation, what was written on stdin and its bounds (read by this
/// crate's tests).
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone)]
pub(crate) struct Recorded {
    pub(crate) call: Call,
    pub(crate) stdin: Option<Vec<u8>>,
    pub(crate) bounds: Bounds,
}

/// The fake runner: records every call; answers with the first matching override, else as a
/// working local docker engine with a current image.
#[derive(Default)]
pub(crate) struct FakeRunner {
    pub(crate) calls: Mutex<Vec<Recorded>>,
    overrides: Mutex<Vec<Box<Responder>>>,
}

impl std::fmt::Debug for FakeRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FakeRunner")
    }
}

/// The ID the fake engine gives the image.
pub(crate) const FAKE_IMAGE_ID: &str =
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub(crate) fn exited(code: i32, stdout: &[u8]) -> End {
    End::Exited {
        code: Some(code),
        stdout: stdout.to_vec(),
        stderr: Vec::new(),
    }
}

/// `--flag=value` in `args`.
pub(crate) fn flag(args: &[OsString], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    args.iter()
        .find_map(|a| a.to_str()?.strip_prefix(&prefix).map(str::to_owned))
}

/// What a probe of a correctly isolating engine reports for the run `args`
/// (`… probe <as KiB>`).
pub(crate) fn good_probe(args: &[OsString]) -> String {
    let memory = flag(args, "--memory").unwrap();
    let pids = flag(args, "--pids-limit").unwrap();
    let cpus: u64 = flag(args, "--cpus").unwrap().parse().unwrap();
    let cpu = flag(args, "--ulimit=cpu").unwrap().replace(':', " ");
    let fsize = flag(args, "--ulimit=fsize").unwrap().replace(':', " ");
    let as_kib: u64 = args.last().unwrap().to_str().unwrap().parse().unwrap();
    format!(
        "uid 65534\nnet lo\nrootfs ro\nmount /\nmount /proc\nmount /proc/kcore\nmount /dev/shm\n\
         mount /sys/fs/cgroup\nmount /scratch\nmount /tmp\nmount /etc/hosts\n\
         memory.max {memory}\nmemory.swap.max 0\npids.max {pids}\ncpu.max {} 100000\n\
         swaptotal 0\nrlimit cpu {cpu}\nrlimit fsize {fsize}\nrlimit core 0 0\n\
         rlimit as {as_b} {as_b}\nenv PATH\nenv HOME\nenv HOSTNAME\nenv RUSTUP_HOME\n\
         env CARGO_HOME\nenv RUST_VERSION\nenv-ok\nend\n",
        cpus * 100_000,
        as_b = as_kib * 1024,
    )
}

/// The component the fake build returns for `source`: the Wasm magic then the source.
pub(crate) fn fake_wasm(source: &[u8]) -> Vec<u8> {
    let mut wasm = b"\0asm".to_vec();
    wasm.extend_from_slice(source);
    wasm
}

/// The source in a frame `ARC-SOURCE <len>\n<bytes>`.
pub(crate) fn frame_source(frame: &[u8]) -> &[u8] {
    let newline = frame.iter().position(|&b| b == b'\n').unwrap();
    &frame[newline + 1..]
}

/// Whether `call` starts a container running `entry.sh <mode> …`.
pub(crate) fn is_run(call: &Call, mode: &str) -> bool {
    call.args.first().is_some_and(|a| a == "run") && call.args.iter().any(|a| a == mode)
}

impl FakeRunner {
    pub(crate) fn push(&self, responder: Box<Responder>) {
        self.overrides.lock().unwrap().push(responder);
    }

    #[cfg(test)]
    pub(crate) fn recorded(&self) -> Vec<Recorded> {
        self.calls.lock().unwrap().clone()
    }

    fn working(call: &Call, stdin: Option<&[u8]>) -> End {
        let first = call.args.first().and_then(|a| a.to_str()).unwrap_or("");
        match first {
            "context" => exited(0, b"unix:///var/run/docker.sock\n"),
            "info" => exited(0, b"17179869184 8 false\n"),
            "image" => exited(
                0,
                format!("{FAKE_IMAGE_ID} {}\n", inputs_label()).as_bytes(),
            ),
            "container" => exited(0, b"false\n"),
            "rm" => exited(0, b""),
            "run" if is_run(call, "probe") => exited(0, good_probe(&call.args).as_bytes()),
            "run" => {
                let wasm = fake_wasm(frame_source(stdin.unwrap_or_default()));
                let mut reply = format!("ARC-REPLY ok 0 {}\n", wasm.len()).into_bytes();
                reply.extend_from_slice(&wasm);
                exited(0, &reply)
            }
            _ => exited(1, b""),
        }
    }
}

impl Runner for Arc<FakeRunner> {
    fn run(&self, call: &Call, stdin: Option<&[u8]>, bounds: Bounds, cancel: &AtomicBool) -> End {
        self.calls.lock().unwrap().push(Recorded {
            call: call.clone(),
            stdin: stdin.map(<[u8]>::to_vec),
            bounds,
        });
        if cancel.load(Ordering::Relaxed) {
            return End::Cancelled;
        }
        let overrides = self.overrides.lock().unwrap();
        for responder in overrides.iter() {
            if let Some(end) = responder(call, stdin, cancel) {
                return end;
            }
        }
        drop(overrides);
        FakeRunner::working(call, stdin)
    }
}

/// The runtime the fake engine is reached through.
pub(crate) fn fake_runtime(kind: Kind) -> Runtime {
    let name = match kind {
        Kind::Docker => "docker",
        Kind::Podman => "podman",
    };
    Runtime {
        path: PathBuf::from(format!("/fake/bin/{name}")),
        kind,
        cli_path: OsString::from("/fake/bin:/usr/bin:/bin"),
    }
}

/// A scripted engine for other crates' tests: a working local docker engine with a current
/// image, whose build or probe runs can be made to block until they are cancelled.
#[derive(Debug, Clone, Default)]
pub struct FakeEngine {
    runner: Arc<FakeRunner>,
}

impl FakeEngine {
    /// A working engine: every check passes and a build returns `\0asm` + the source.
    pub fn working() -> Self {
        Self::default()
    }

    /// Runs of `entry.sh <mode>` (`build` or `probe`) block until they are cancelled
    /// ([`ContainerJobs::stop_all`]) or `limit` passes (then they report a timeout).
    #[must_use]
    pub fn with_blocking(self, mode: &'static str, limit: Duration) -> Self {
        self.runner.push(Box::new(move |call, _, cancel| {
            if !is_run(call, mode) {
                return None;
            }
            let start = std::time::Instant::now();
            while start.elapsed() < limit {
                if cancel.load(Ordering::Relaxed) {
                    return Some(End::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Some(End::TimedOut)
        }));
        self
    }

    /// Calls whose first argument is `first` (e.g. `ps`) fail: exit 1 with an engine error.
    #[must_use]
    pub fn with_failing(self, first: &'static str) -> Self {
        self.runner.push(Box::new(move |call, _, _| {
            call.args
                .first()
                .is_some_and(|a| a == first)
                .then(|| End::Exited {
                    code: Some(1),
                    stdout: Vec::new(),
                    stderr: b"Error response from daemon: engine error".to_vec(),
                })
        }));
        self
    }

    /// [`Self::with_blocking`] for build runs.
    #[must_use]
    pub fn with_blocking_builds(self, limit: Duration) -> Self {
        self.with_blocking("build", limit)
    }

    /// Checks this engine for `config` as [`ContainerBuild::check`] checks a real one.
    pub fn check(&self, config: &FunctionBuildConfig) -> Result<ContainerBuild, ContainerError> {
        self.check_in(config, &ContainerJobs::default())
    }

    /// [`Self::check`] with the probe registered in `jobs`.
    pub fn check_in(
        &self,
        config: &FunctionBuildConfig,
        jobs: &ContainerJobs,
    ) -> Result<ContainerBuild, ContainerError> {
        let lookup = |_: &str| None;
        ContainerBuild::check_with(
            Box::new(Arc::clone(&self.runner)),
            fake_runtime(Kind::Docker),
            &lookup,
            config,
            jobs,
        )
    }

    /// The argv of every call so far, in order.
    pub fn calls(&self) -> Vec<Vec<String>> {
        let calls = self.runner.calls.lock().unwrap();
        calls
            .iter()
            .map(|r| {
                (r.call.args.iter())
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect()
            })
            .collect()
    }

    /// How many containers running `entry.sh <mode>` were started.
    pub fn started(&self, mode: &str) -> usize {
        let calls = self.runner.calls.lock().unwrap();
        calls.iter().filter(|r| is_run(&r.call, mode)).count()
    }

    /// How many build containers were started.
    pub fn builds_started(&self) -> usize {
        self.started("build")
    }

    /// The job identities removed (`rm --force <job>`), in order.
    pub fn removed(&self) -> Vec<String> {
        (self.calls().into_iter())
            .filter(|c| c.len() == 3 && c[0] == "rm" && c[1] == "--force")
            .map(|c| c[2].clone())
            .collect()
    }

    /// The job identity of each container running `entry.sh <mode>`, in order.
    pub fn jobs(&self, mode: &str) -> Vec<String> {
        let calls = self.runner.calls.lock().unwrap();
        (calls.iter())
            .filter(|r| is_run(&r.call, mode))
            .filter_map(|r| flag(&r.call.args, "--name"))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn runner(&self) -> &Arc<FakeRunner> {
        &self.runner
    }
}

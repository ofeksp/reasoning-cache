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

use super::runner::{Bounds, Call, End, Runner};
use super::{ContainerBuild, ContainerError, Kind, Runtime, inputs_label};
use crate::FunctionBuildConfig;

/// Answers one call, or `None` to fall through to the working engine.
pub(crate) type Responder = dyn Fn(&Call, Option<&[u8]>, &AtomicBool) -> Option<End> + Send + Sync;

/// One recorded call: the invocation and what was written on stdin (read by this crate's tests).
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

/// What a probe of a correctly isolating engine reports for the run `args`.
pub(crate) fn good_probe(args: &[OsString]) -> String {
    let memory = flag(args, "--memory").unwrap();
    let pids = flag(args, "--pids-limit").unwrap();
    let cpus: u64 = flag(args, "--cpus").unwrap().parse().unwrap();
    format!(
        "uid 65534\nnet lo\nrootfs ro\nmemory.max {memory}\nmemory.swap.max 0\npids.max {pids}\n\
         cpu.max {} 100000\nswaptotal 0\nenv PATH\nenv HOME\nenv HOSTNAME\nenv RUSTUP_HOME\n\
         env CARGO_HOME\nenv RUST_VERSION\nend\n",
        cpus * 100_000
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
        let last = call.args.last().and_then(|a| a.to_str()).unwrap_or("");
        match first {
            "context" => exited(0, b"unix:///var/run/docker.sock\n"),
            "info" => exited(0, b"17179869184 8 false\n"),
            "image" => exited(
                0,
                format!("{FAKE_IMAGE_ID} {}\n", inputs_label()).as_bytes(),
            ),
            "rm" => exited(0, b""),
            "run" if last == "probe" => exited(0, good_probe(&call.args).as_bytes()),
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
pub(crate) fn fake_docker() -> Runtime {
    Runtime {
        path: PathBuf::from("/fake/bin/docker"),
        kind: Kind::Docker,
    }
}

/// A scripted engine for other crates' tests: a working local docker engine with a current
/// image, whose build runs can be made to block until they are cancelled.
#[derive(Debug, Clone, Default)]
pub struct FakeEngine {
    runner: Arc<FakeRunner>,
}

impl FakeEngine {
    /// A working engine: every check passes and a build returns `\0asm` + the source.
    pub fn working() -> Self {
        Self::default()
    }

    /// Build runs block until they are cancelled ([`ContainerBuild::stop_all`]) or `limit`
    /// passes (then they report a timeout).
    #[must_use]
    pub fn with_blocking_builds(self, limit: Duration) -> Self {
        self.runner.push(Box::new(move |call, _, cancel| {
            let is_build = call.args.first().is_some_and(|a| a == "run")
                && call.args.iter().any(|a| a == "build");
            if !is_build {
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

    /// Checks this engine for `config` as [`ContainerBuild::check`] checks a real one.
    pub fn check(&self, config: &FunctionBuildConfig) -> Result<ContainerBuild, ContainerError> {
        let lookup = |k: &str| (k == "PATH").then(|| "/usr/bin:/bin".to_owned());
        ContainerBuild::check_with(
            Box::new(Arc::clone(&self.runner)),
            fake_docker(),
            &lookup,
            config,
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

    /// How many build containers were started.
    pub fn builds_started(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| c.first().is_some_and(|a| a == "run") && c.iter().any(|a| a == "build"))
            .count()
    }

    #[cfg(test)]
    pub(crate) fn runner(&self) -> &Arc<FakeRunner> {
        &self.runner
    }
}

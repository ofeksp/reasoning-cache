//! `arc serve` (M5/08g, D67 f): answer a question from a built cache (paper §2.2.2 IS1–IS4),
//! or from the source model S on a fallback.
//!
//! **Partly implemented (r1a).** G1's order up to the store-path checks runs here: the
//! question and the calibration bytes are read (D53 a; a live serve's calibration through
//! [`read_trusted_bytes`]), `--replay` must be a directory, then D53 d's store-path check and
//! G5's serve-log check. The rest (the embedder, parsing the calibration against its profile,
//! the client, the store key, D58 c, `open`, the serve, G2's output and the log) is r1b's,
//! after 08f2: until then [`run_with`] stops at [`NOT_YET`], before any embedder, environment
//! variable, client or key is touched, so nothing is sent.

use std::path::Path;

use arc_build::BuilderConfig;

use crate::args::ServeArgs;
use crate::build::{RunError, check_store_path, check_store_vs_serve_log, safe_path};
use crate::input::{read_bounded, read_bounded_bytes, read_trusted_bytes};
use crate::note;

/// The refusal at the point r1b continues from (M5/08g r1b replaces it).
pub(crate) const NOT_YET: &str = "not yet implemented (M5/08g r1b): the serve stops after its input and store-path checks; \
     nothing was sent";

/// What `arc serve` read before the store-path checks.
// TODO(08g r1b): the embedder, calibration parse and serve read these; drop the allow then.
#[allow(dead_code, reason = "read by the serve r1b adds after 08f2")]
#[derive(Debug)]
pub(crate) struct ServeInputs {
    /// The question (at most the builder's `max_query_bytes`).
    pub(crate) question: String,
    /// The calibration file's bytes (at most `arc_serve::MAX_CALIBRATION_BYTES`), parsed only
    /// once the embedder's profile is known (spec review M3).
    pub(crate) calibration: Vec<u8>,
}

/// `arc serve` in G1's order, with this user's serve-log directory.
pub(crate) fn run(
    args: &ServeArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(), RunError> {
    run_with(args, lookup, crate::build::user_serve_log_dir().as_deref())
}

/// [`run`] with the serve log's directory injected (`None`: no state directory, no log;
/// tests pass one under a temp directory). `lookup` is the environment `arc` received; r1b
/// builds the client and `open` from it (G1: one lookup for both).
pub(crate) fn run_with(
    args: &ServeArgs,
    _lookup: &dyn Fn(&str) -> Option<String>,
    serve_log: Option<&Path>,
) -> Result<(), RunError> {
    let _inputs = read_inputs(args)?;
    check_store_path(&args.store)?;
    // G5: a proven overlap, a `..` or an unresolvable store refuses (no log record); a log
    // path that cannot be resolved means serving without a log (F3, F4; Codex spec M2).
    let log_failure = check_store_vs_serve_log(&args.store, serve_log)?;
    if let Some(why) = &log_failure {
        note(&format!("arc serve: the serve log is not written: {why}"));
    }
    // r1b: the embedder (D63), `Calibration::parse(&inputs.calibration, profile)`, the client
    // (live gate, or `LlmClient::replay`), the store key, D58 c, `open`, the serve, G2's output
    // and the log (none when `log_failure` is set).
    Err(RunError::from(NOT_YET))
}

/// Reads the question and the calibration (D53 a: bounded, regular files) and checks that
/// `--replay` names a directory. A live serve reads the calibration through
/// [`read_trusted_bytes`] (G1 calibration trust; Codex spec M6, B5); a replay serve, free,
/// skips those checks.
fn read_inputs(args: &ServeArgs) -> Result<ServeInputs, String> {
    let question = read_bounded(&args.question, BuilderConfig::default().max_query_bytes)
        .map_err(|e| format!("--question {}: {e}", safe_path(&args.question)))?;
    let cap = arc_serve::MAX_CALIBRATION_BYTES;
    let calibration = match &args.replay {
        Some(_) => read_bounded_bytes(&args.calibration, cap),
        None => read_trusted_bytes(&args.calibration, cap),
    }
    .map_err(|e| {
        let trust = if e.is_trust() {
            " (a live serve trusts the calibration only when nobody else could have written \
             it)"
        } else {
            ""
        };
        format!(
            "--calibration {}: {e}{trust}; nothing was sent",
            safe_path(&args.calibration)
        )
    })?;
    if let Some(dir) = &args.replay
        && !std::fs::metadata(dir).is_ok_and(|m| m.is_dir())
    {
        return Err(format!("--replay {}: not a directory", safe_path(dir)));
    }
    Ok(ServeInputs {
        question,
        calibration,
    })
}

/// G1's checks before the embedder (calibration trust, `--replay`) and G5's serve side.
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::cell::RefCell;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::PathBuf;

    use arc_embed::EMBEDDING_DIM;
    use arc_serve::MaxServeCost;

    use super::*;
    use crate::args::EmbedderSource;

    /// A private temp directory (`0700`) with a question, a calibration (`0600`) and a
    /// replay directory; the store and the serve log are paths under it.
    struct Fixture {
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let mut builder = tempfile::Builder::new();
            builder.permissions(std::fs::Permissions::from_mode(0o700));
            let dir = builder.tempdir().unwrap();
            let f = Self { dir };
            std::fs::write(f.path("question.txt"), "What is 1/2 + 1/3?").unwrap();
            std::fs::create_dir(f.path("cal")).unwrap();
            std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o700))
                .unwrap();
            std::fs::write(f.calibration(), b"{}").unwrap();
            std::fs::set_permissions(f.calibration(), std::fs::Permissions::from_mode(0o600))
                .unwrap();
            std::fs::create_dir(f.path("replay")).unwrap();
            f
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn calibration(&self) -> PathBuf {
            self.path("cal").join("calibration.json")
        }

        fn args(&self, replay: bool) -> ServeArgs {
            ServeArgs {
                question: self.path("question.txt"),
                store: self.path("store"),
                calibration: self.calibration(),
                replay: replay.then(|| self.path("replay")),
                embedder: if replay {
                    EmbedderSource::Recorded
                } else {
                    EmbedderSource::Gemma
                },
                embedding_dim: EMBEDDING_DIM,
                max_serve_cost: MaxServeCost::from_usd(0.5).unwrap(),
                log_raw_question: false,
            }
        }

        fn log_dir(&self) -> PathBuf {
            self.path("state").join("reasoning-cache").join("serve-log")
        }
    }

    /// Runs the serve with a lookup that records every variable it is asked for.
    fn serve(args: &ServeArgs, log: Option<&Path>) -> (Result<(), RunError>, Vec<String>) {
        let read = RefCell::new(Vec::new());
        let lookup = |k: &str| {
            read.borrow_mut().push(k.to_owned());
            None
        };
        let result = run_with(args, &lookup, log);
        (result, read.into_inner())
    }

    /// Refused before the client: exit 1, the file and the cause named, no variable read
    /// (`ARC_LIVE`, the key, the budget), no store created.
    fn assert_refused_before_client(f: &Fixture, args: &ServeArgs, needle: &str) {
        let (result, read) = serve(args, Some(&f.log_dir()));
        let e = result.unwrap_err();
        assert_eq!(e.code, 1, "{}", e.message);
        assert!(e.message.contains("--calibration"), "{}", e.message);
        assert!(e.message.contains(needle), "{needle}: {}", e.message);
        assert!(e.message.contains("nothing was sent"), "{}", e.message);
        assert!(read.is_empty(), "variables read: {read:?}");
        assert!(!args.store.exists());
        assert!(!f.path("state").exists());
    }

    #[test]
    fn live_group_writable_calibration_refused_before_client() {
        let f = Fixture::new();
        for mode in [0o620, 0o602, 0o666] {
            std::fs::set_permissions(f.calibration(), std::fs::Permissions::from_mode(mode))
                .unwrap();
            assert_refused_before_client(&f, &f.args(false), "group or world writable");
        }
        // The same file is read on a replay serve (free), which then reaches the stub.
        let (result, _) = serve(&f.args(true), Some(&f.log_dir()));
        assert_eq!(result.unwrap_err().message, NOT_YET);
        // A foreign owner where the platform allows it without root: `/etc/hosts` is root's.
        if !rustix::process::geteuid().is_root() {
            let mut args = f.args(false);
            args.calibration = PathBuf::from("/etc/hosts");
            assert_refused_before_client(&f, &args, "owned by uid 0");
        }
    }

    #[test]
    fn live_calibration_symlink_or_writable_parent_refused() {
        let f = Fixture::new();
        let link = f.path("cal").join("link.json");
        std::os::unix::fs::symlink(f.calibration(), &link).unwrap();
        let mut args = f.args(false);
        args.calibration.clone_from(&link);
        assert_refused_before_client(&f, &args, "symlink");
        // A symlinked directory above the parent is trusted (as D45's ancestors).
        let alias = f.path("alias");
        std::os::unix::fs::symlink(f.path("cal"), &alias).unwrap();
        let mut via_alias = f.args(false);
        via_alias.calibration = alias.join("calibration.json");
        let (result, _) = serve(&via_alias, Some(&f.log_dir()));
        assert_eq!(result.unwrap_err().message, NOT_YET);
        // Group or world writable parent without the sticky bit: refused; sticky: accepted.
        for mode in [0o770, 0o707, 0o777] {
            std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(mode)).unwrap();
            assert_refused_before_client(&f, &f.args(false), "directory is group or world");
        }
        std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o1777)).unwrap();
        let (result, _) = serve(&f.args(false), Some(&f.log_dir()));
        assert_eq!(result.unwrap_err().message, NOT_YET);
        // A replay serve skips the trust checks: the symlink in a writable parent is read.
        std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o777)).unwrap();
        let mut replayed = f.args(true);
        replayed.calibration = link;
        let (result, read) = serve(&replayed, Some(&f.log_dir()));
        assert_eq!(result.unwrap_err().message, NOT_YET);
        assert!(read.is_empty(), "{read:?}");
        std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn oversized_calibration_and_missing_replay_directory_are_refused() {
        let f = Fixture::new();
        std::fs::write(
            f.calibration(),
            vec![b' '; arc_serve::MAX_CALIBRATION_BYTES + 1],
        )
        .unwrap();
        assert_refused_before_client(&f, &f.args(false), "larger than its cap of 65536");
        std::fs::write(f.calibration(), b"{}").unwrap();
        let mut args = f.args(true);
        args.replay = Some(f.path("no-such-replay"));
        let (result, _) = serve(&args, Some(&f.log_dir()));
        let e = result.unwrap_err();
        assert!(e.message.contains("not a directory"), "{}", e.message);
    }

    /// G5's serve side (the binary test covers symlinked and case-variant paths with a real
    /// private `HOME`): a proven overlap refuses, nothing created; an unresolvable log path
    /// is a log failure and the serve goes on; an unresolvable store refuses.
    #[test]
    fn serve_store_path_rule() {
        let f = Fixture::new();
        let log = f.log_dir();
        std::fs::create_dir_all(&log).unwrap();
        let containing = f.path("state").join("reasoning-cache");
        for store in [log.clone(), log.join("inner"), containing] {
            let mut args = f.args(true);
            args.store.clone_from(&store);
            let (result, _) = serve(&args, Some(&log));
            let e = result.unwrap_err();
            assert_eq!(e.code, 1);
            assert!(e.message.contains("serve log directory"), "{}", e.message);
            assert!(!log.join("inner").exists());
        }
        // A dangling symlink at the log directory: not a refusal (the stub is reached).
        let dangling = f.path("dangling-state");
        std::fs::create_dir(&dangling).unwrap();
        let dangling_log = dangling.join("serve-log");
        std::os::unix::fs::symlink(f.path("nowhere"), &dangling_log).unwrap();
        let (result, _) = serve(&f.args(true), Some(&dangling_log));
        assert_eq!(result.unwrap_err().message, NOT_YET);
        // A dangling symlink as the store: refused.
        let mut args = f.args(true);
        args.store = f.path("dangling-store");
        std::os::unix::fs::symlink(f.path("nowhere"), &args.store).unwrap();
        let (result, _) = serve(&args, Some(&log));
        let e = result.unwrap_err();
        assert!(e.message.contains("cannot resolve"), "{}", e.message);
        // No log directory at all (no state directory): nothing to compare.
        let (result, _) = serve(&f.args(true), None);
        assert_eq!(result.unwrap_err().message, NOT_YET);
    }
}

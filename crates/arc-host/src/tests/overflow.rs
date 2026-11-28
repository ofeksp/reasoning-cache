//! D74 b (M5/15a B1-B3): a generated candidate's integer overflow traps instead of wrapping.
//! The template's release profile (what the host build and the container build both compile
//! with) and the hand-written guests' workspace profile enable `overflow-checks`; a candidate
//! built through the public function build on the host traps on `*`, `Iterator::sum` and
//! `pow` overflow and returns the value otherwise.

use std::sync::Arc;

use arc_core::{Context, ContextConfig, Outputs};
use arc_embed::{Embedder, FakeEmbedder};
use serde_json::{Value, json};

use super::function::config;
use super::{private_tempdir, workspace_toml};
use crate::function_build::{TEMPLATE_FILES, TEMPLATE_MANIFEST};
use crate::{CacheModule, ExecError, Executor, HostConfig, SourceGate, build_component};

/// A candidate as B could write it: `op` of two `i64` inputs (`mul` is `a * b`, `sum` is
/// `[a, b].iter().sum()`, `pow` is `a.pow(b)`), stored as "the result". Shared with the
/// real-engine container test.
pub(crate) const OVERFLOW_RS: &str = r#"use arc_guest::{load, narrate, store};
use serde_json::json;

fn input(query: &str) -> Result<serde_json::Value, String> {
    let entry = load(query)?.ok_or_else(|| format!("no context entry matches {query:?}"))?;
    Ok(entry.value)
}

fn integer(query: &str) -> Result<i64, String> {
    let value = input(query)?;
    value.as_i64().ok_or_else(|| format!("{query:?} is not an integer: {value}"))
}

pub fn run() -> Result<(), String> {
    let op = input("the operation")?;
    let a = integer("the first operand")?;
    let b = integer("the second operand")?;
    let result: i64 = match op.as_str() {
        Some("mul") => a * b,
        Some("sum") => [a, b].iter().sum(),
        Some("pow") => a.pow(u32::try_from(b).map_err(|e| e.to_string())?),
        _ => return Err(format!("unknown operation {op}")),
    };
    narrate(&format!("{op} of {a} and {b} is {result}"))?;
    store("the result", &json!(result))?;
    Ok(())
}
"#;

/// Runs `module` (built from [`OVERFLOW_RS`]) on `op`, `a` and `b`: its stored result, or the
/// run's error.
pub(crate) fn run_op(
    exec: &Executor,
    module: &CacheModule,
    op: &str,
    a: i64,
    b: i64,
) -> Result<Value, ExecError> {
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(256).unwrap());
    let registry = (exec.config().function_registry(Arc::clone(&embedder))).unwrap();
    let mut ctx = Context::new(embedder, ContextConfig::default()).unwrap();
    let mut payload = Outputs::new();
    payload.insert("the operation".to_owned(), json!(op));
    payload.insert("the first operand".to_owned(), json!(a));
    payload.insert("the second operand".to_owned(), json!(b));
    let inv = exec.invoke(&mut ctx, &Arc::new(registry), module, &payload)?;
    Ok(inv.outputs["the result"].clone())
}

/// `run_op`'s result is the host's trap error (never a wrapped value).
#[track_caller]
pub(crate) fn assert_traps(r: Result<Value, ExecError>, what: &str) {
    match r {
        Err(ExecError::Trap(_)) => {}
        other => panic!("{what}: expected the guest to trap, got {other:?}"),
    }
}

/// B1: built on the host through `build_component`, a real compile (macOS and Linux).
#[test]
fn a_generated_candidates_integer_overflow_traps() {
    let dir = private_tempdir();
    let cache = dir.path().join("cache");
    let built = build_component(OVERFLOW_RS, &SourceGate::default(), &cache, &config(&cache))
        .unwrap_or_else(|e| panic!("{e}"));
    let exec = Executor::new(&HostConfig::default()).unwrap();
    let module = CacheModule::compile(exec.engine(), &built.bytes).unwrap();
    // The values fit: returned.
    assert_eq!(run_op(&exec, &module, "mul", 6, 7).unwrap(), json!(42));
    assert_eq!(run_op(&exec, &module, "sum", 3, 4).unwrap(), json!(7));
    assert_eq!(run_op(&exec, &module, "pow", 2, 10).unwrap(), json!(1024));
    // 2^32 × 2^31 = 2^63 wraps to i64::MIN without overflow checks.
    let r = run_op(&exec, &module, "mul", 4_294_967_296, 2_147_483_648);
    assert_traps(r, "2^32 * 2^31");
    assert_traps(run_op(&exec, &module, "sum", i64::MAX, 1), "sum");
    assert_traps(run_op(&exec, &module, "pow", 2, 63), "2.pow(63)");
}

/// `table[key]` as a table; a missing one names the path.
#[track_caller]
fn table<'a>(t: &'a toml::Table, key: &str, what: &str) -> &'a toml::Table {
    (t.get(key).and_then(toml::Value::as_table)).unwrap_or_else(|| panic!("{what}: no [{key}]"))
}

/// The command in `entry`'s `compile()` function that runs cargo: the line naming
/// `/bin/cargo"` (a comment aside) together with every line it continues from or onto (a trailing `\`), so its
/// environment is included. `None` when the function or the command is missing.
fn cargo_invocation(entry: &str) -> Option<String> {
    let body = entry.split("compile() {").nth(1)?.split("\n}\n").next()?;
    let lines: Vec<&str> = body.lines().collect();
    let comment = |l: &str| l.trim_start().starts_with('#');
    let at = (lines.iter()).position(|l| !comment(l) && l.contains("/bin/cargo\""))?;
    let continues = |l: &str| l.trim_end().ends_with('\\');
    let mut start = at;
    while start > 0 && continues(lines[start - 1]) {
        start -= 1;
    }
    let mut end = at;
    while end + 1 < lines.len() && continues(lines[end]) {
        end += 1;
    }
    Some(lines[start..=end].join("\n"))
}

/// The lines of `entry` (comments aside) that could set a profile some other way than the
/// cargo command: one naming `overflow` in any case, or a profile.
fn profile_overrides(entry: &str) -> Vec<&str> {
    let forbidden = ["CARGO_PROFILE", "[profile", "profile.release"];
    (entry.lines())
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter(|l| {
            l.to_ascii_lowercase().contains("overflow") || forbidden.iter().any(|f| l.contains(f))
        })
        .collect()
}

/// Triage r3 #4 (security r2): any spelling of `overflow` on a command line is refused, in
/// any case (`-Coverflow_checks=off`, `CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS`); a comment is not.
#[test]
fn a_profile_override_is_any_overflow_on_a_command_line() {
    let entry = "# overflow is checked\n\
                 export RUSTFLAGS=-Coverflow_checks=off\n\
                 X=-COVERFLOW-CHECKS=NO true\n\
                 echo fine\n  # [profile.release] comment\n";
    assert_eq!(
        profile_overrides(entry),
        [
            "export RUSTFLAGS=-Coverflow_checks=off",
            "X=-COVERFLOW-CHECKS=NO true"
        ]
    );
}

/// Triage r2 #6: only the continued cargo command is inspected, not a comment or another
/// command in the function; triage r3 #3: a comment naming `/bin/cargo"` is not the command.
#[test]
fn the_cargo_invocation_is_the_continued_command_only() {
    let entry = "compile() {\n  # profile overflow comment\n  x=1\n  \
                 # Use \"$toolchain/bin/cargo\" from the image.\n  exec env A=1 \\\n    \
                 \"$t/bin/cargo\" build \\\n    --release\n  echo PROFILE\n}\n";
    assert_eq!(
        cargo_invocation(entry).as_deref(),
        Some("  exec env A=1 \\\n    \"$t/bin/cargo\" build \\\n    --release")
    );
    assert_eq!(cargo_invocation("compile() {\n  true\n}\n"), None);
}

/// Whether `manifest`'s `[profile.release]` sets `overflow-checks = true`.
#[track_caller]
fn release_checks_overflow(manifest: &toml::Table, what: &str) -> bool {
    let profile = table(manifest, "profile", what);
    let release = table(profile, "release", what);
    release.get("overflow-checks") == Some(&toml::Value::Boolean(true))
}

/// B2, B3: the template's release profile enables overflow checks in the bytes the host build
/// writes and the bytes of the image's build context (which its inputs label hashes), both the
/// committed file; the container entry builds that manifest in release mode with no profile
/// override; the hand-written guests' workspace enables them too.
#[test]
fn every_guest_release_profile_checks_overflow() {
    let host = (TEMPLATE_FILES.iter())
        .find(|(p, _)| *p == TEMPLATE_MANIFEST)
        .unwrap()
        .1;
    let context = crate::container::context_files();
    let image = (context.iter())
        .find(|(p, _)| *p == TEMPLATE_MANIFEST)
        .expect("the template manifest is in the image's build context")
        .1;
    let committed = std::fs::read_to_string(super::workspace_root().join(TEMPLATE_MANIFEST));
    assert_eq!(
        host,
        committed.unwrap(),
        "the host build writes the committed template"
    );
    assert_eq!(
        image, host,
        "the image is built from the same template bytes"
    );
    let parsed: toml::Table = toml::from_str(image).unwrap();
    assert!(
        release_checks_overflow(&parsed, TEMPLATE_MANIFEST),
        "the template's release profile must set overflow-checks = true"
    );
    let entry = (context.iter())
        .find(|(p, _)| *p == "entry.sh")
        .expect("the entry script is in the image's build context")
        .1;
    let invocation = cargo_invocation(entry).expect("entry.sh's compile function runs cargo");
    for needle in [
        "build --release",
        "--manifest-path \"$work/guests/template/Cargo.toml\"",
    ] {
        assert!(
            invocation.contains(needle),
            "entry.sh's cargo invocation lacks {needle:?}: {invocation}"
        );
    }
    // No `--config profile.…`, `CARGO_PROFILE_*` or `-C overflow-checks` in the invocation (its
    // environment, flags and `--config` values); comments and the rest of the script are not
    // inspected.
    for override_ in ["profile", "PROFILE", "overflow", "debug-assertions"] {
        assert!(
            !invocation.contains(override_),
            "entry.sh's cargo invocation must not override the profile: {override_:?}"
        );
    }
    // Nor does any other command (comments aside) set a profile some other way, e.g. by
    // writing a `[profile.release]` into the private `CARGO_HOME` config the invocation reads.
    assert_eq!(
        profile_overrides(entry),
        Vec::<&str>::new(),
        "entry.sh must not set a profile"
    );
    assert!(
        release_checks_overflow(&workspace_toml("guests/Cargo.toml"), "guests/Cargo.toml"),
        "the hand-written guests' release profile must set overflow-checks = true"
    );
}

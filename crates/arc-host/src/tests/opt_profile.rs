//! The workspace's dev/test profile policy (slice tooling/03, B2; quality/06, B7 (b)), on the
//! parsed `Cargo.toml` and `Cargo.lock`. Every Wasm compiler-stack crate in the lock is optimised
//! in test builds (`profile.test.package.<name>.opt-level`, else dev's: 1-3, `"s"` or `"z"`) or
//! [`exempt`] with a reason, so a wasmtime bump cannot silently add an unoptimised one. The
//! workspace crates keep the dev defaults: no `opt-level`, `debug-assertions` or `overflow-checks`
//! in `profile.{dev,test}`, their `package."*"`, or their `package.<member>` (a member: a name
//! with any lock entry without `source`). A `package.<key>` is read as the package ID spec Cargo
//! reads it as (`name@version`, URL forms; tooling/04 A4). Here because arc-host owns the wasmtime dependency and
//! has `toml`; a module of the lib test binary adds no link step.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use toml::{Table, Value};

use super::workspace_toml;

/// The Wasm compiler stack: Cranelift, wasmtime and the crates they compile through.
fn is_compiler_stack(name: &str) -> bool {
    ["cranelift-", "wasmtime", "pulley-"]
        .iter()
        .any(|p| name.starts_with(p))
        || "regalloc2 wasmparser wasm-encoder wasmprinter wasm-metadata wit-parser wit-component \
            gimli object target-lexicon"
            .split_whitespace()
            .any(|n| n == name)
}

/// Compiler-stack crates that need no optimisation (no Cranelift work while tests run), and why.
#[rustfmt::skip]
fn exempt(name: &str) -> Option<&'static str> {
    Some(match name {
        "cranelift-codegen-meta" | "cranelift-isle" | "cranelift-srcgen"
        | "cranelift-assembler-x64-meta" =>
            "build-script code generators of cranelift-codegen; run once per build, not by tests",
        "pulley-macros" | "wasmtime-internal-component-macro"
        | "wasmtime-internal-versioned-export-macros" | "wasmtime-internal-wit-bindgen"
        | "wasmtime-internal-component-util" =>
            "proc macros and their helpers; run at compile time only",
        "pulley-interpreter" =>
            "the Pulley bytecode interpreter; tests compile to the host ISA, never to Pulley",
        "wasm-encoder" | "wasmprinter" | "wasm-metadata" | "wit-parser" | "wit-component" =>
            "component tooling outside the compile path (no Cranelift work)",
        _ => return None,
    })
}

/// `table[key]` as a table, if it is one.
fn sub<'a>(table: Option<&'a Table>, key: &str) -> Option<&'a Table> {
    table?.get(key)?.as_table()
}

/// Whether an `opt-level` value optimises: 1, 2 or 3, or the string "1", "2", "3", "s" or "z".
fn optimises(level: Option<&Value>) -> bool {
    match level {
        Some(Value::Integer(n)) => (1..=3).contains(n),
        Some(Value::String(s)) => ["1", "2", "3", "s", "z"].contains(&s.as_str()),
        _ => false,
    }
}

/// A `profile.<p>.package.<spec>` key as Cargo reads it, a package ID spec: `name`,
/// `name@version`, `name:version`, or a URL (`registry+…`, `path+file://…`, `git+…`, …) with an
/// optional fragment `#name@version`, `#name:version`, `#name` or `#version`; without a name in
/// the fragment the URL's last path segment is the name. Returns (name, version), `None` when
/// this check cannot read it (the caller fails closed).
fn package_spec(spec: &str) -> Option<(&str, Option<&str>)> {
    fn name_version(s: &str) -> Option<(&str, Option<&str>)> {
        let (name, version) = match s.split_once(['@', ':']) {
            Some((n, v)) => (n, Some(v)),
            None => (s, None),
        };
        let name_ok = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let version_ok = version.is_none_or(|v| v.starts_with(|c: char| c.is_ascii_digit()));
        (name_ok && version_ok).then_some((name, version))
    }
    let Some((_, rest)) = spec.split_once("://") else {
        return name_version(spec);
    };
    let (url, fragment) = match rest.split_once('#') {
        Some((u, f)) => (u, Some(f)),
        None => (rest, None),
    };
    let path = url.split('?').next().unwrap_or(url).trim_end_matches('/');
    let last = path.rsplit('/').next().unwrap_or(path);
    let bare = || name_version(last).filter(|(_, v)| v.is_none());
    match fragment {
        None => bare(),
        Some(f) if f.starts_with(|c: char| c.is_ascii_digit()) => bare().map(|(n, _)| (n, Some(f))),
        Some(f) => name_version(f),
    }
}

/// The source URL of a URL-form package ID spec (the part before `#`), `None` for `name`,
/// `name@version` and `name:version`.
fn spec_source(spec: &str) -> Option<&str> {
    spec.contains("://")
        .then(|| spec.split_once('#').map_or(spec, |(u, _)| u))
}

/// Whether a spec's source URL matches a locked package's `source` (tooling/04 r2): no URL
/// matches any source; a URL matches when both name the same location, compared without the
/// `<kind>+` prefix, a `?query`, a `#fragment` or a trailing `/`; a `path+`/`file:` URL matches
/// a package without `source` (a path dependency or member) only.
fn source_matches(spec: Option<&str>, locked: Option<&str>) -> bool {
    fn bare(u: &str) -> &str {
        let u = u.split(['#', '?']).next().unwrap_or(u);
        let u = match u.split_once('+') {
            Some((kind, rest)) if !kind.contains(':') => rest,
            _ => u,
        };
        u.trim_end_matches('/')
    }
    match (spec, locked) {
        (None, _) => true,
        (Some(s), None) => s.starts_with("path+") || s.starts_with("file:"),
        (Some(s), Some(l)) => bare(s) == bare(l),
    }
}

/// Whether a spec's (possibly partial) version matches a locked version: equal, or equal in each
/// component it gives (`1` and `1.0` match `1.0.3`; `1.1` does not match `1.10.0`).
fn version_matches(spec: Option<&str>, locked: Option<&str>) -> bool {
    match (spec, locked) {
        (None, _) => true,
        (Some(s), Some(l)) => l == s || l.strip_prefix(s).is_some_and(|r| r.starts_with('.')),
        (Some(_), None) => false,
    }
}

/// The policy's problems for a manifest/lock pair (empty when it holds), and the compiler-stack
/// crates it found optimised. A `package.<spec>` key is a package ID spec (tooling/04 A4,
/// [`package_spec`]): it is a member's key when its name is a member's, whatever its version or
/// URL, and it covers a locked compiler crate when name, version and (for a URL spec) source match.
fn profile_problems(manifest: &Table, lock: &Table) -> (Vec<String>, Vec<String>) {
    let mut problems = Vec::new();
    let packages: Vec<&Table> = lock
        .get("package")
        .and_then(Value::as_array)
        .map_or_default(|a| a.iter().filter_map(Value::as_table).collect());
    let field = |p: &Table, key: &str| p.get(key).and_then(Value::as_str).map(str::to_owned);
    // (name, version, source) of every locked package.
    let locked: BTreeSet<(String, Option<String>, Option<String>)> = packages
        .iter()
        .filter_map(|p| Some((field(p, "name")?, field(p, "version"), field(p, "source"))))
        .collect();
    let members: BTreeSet<String> = packages
        .iter()
        .filter(|p| !p.contains_key("source"))
        .filter_map(|p| field(p, "name"))
        .collect();

    let profile = sub(Some(manifest), "profile");
    for prof in ["dev", "test"] {
        let table = sub(profile, prof);
        let mut checked = vec![(format!("profile.{prof}"), table, "")];
        for (pkg, settings) in sub(table, "package").into_iter().flatten() {
            let path = format!("profile.{prof}.package.{pkg}");
            let whose = if pkg == "*" {
                ""
            } else if let Some((name, _)) = package_spec(pkg) {
                if !members.contains(name) {
                    continue;
                }
                " for a workspace member"
            } else {
                problems.push(format!(
                    "[{path}] is not a package ID spec this check can read: write the crate \
                     name, name@version or a URL spec (crates/arc-host/src/tests/opt_profile.rs)"
                ));
                continue;
            };
            checked.push((path, settings.as_table(), whose));
        }
        for (path, settings, whose) in checked {
            for key in ["opt-level", "debug-assertions", "overflow-checks"] {
                if settings.is_some_and(|t| t.contains_key(key)) {
                    problems.push(format!(
                        "[{path}] sets {key}{whose}: the workspace crates must keep the dev \
                         defaults (opt-level 0, debug assertions, overflow checks)"
                    ));
                }
            }
        }
    }

    // The opt-levels that the keys of `profile.<prof>.package` matching a locked package give it
    // (Cargo refuses two matching keys; here any one that does not optimise counts).
    let opt_levels = |prof: &str, name: &str, version: Option<&str>, source: Option<&str>| {
        sub(sub(profile, prof), "package")
            .into_iter()
            .flatten()
            .filter(|(pkg, _)| {
                package_spec(pkg).is_some_and(|(n, v)| {
                    n == name
                        && version_matches(v, version)
                        && source_matches(spec_source(pkg), source)
                })
            })
            .filter_map(|(_, t)| t.as_table()?.get("opt-level"))
            .collect::<Vec<&Value>>()
    };
    let mut covered = Vec::new();
    for (crate_name, version, source) in locked.iter().filter(|(n, ..)| is_compiler_stack(n)) {
        let (version, source) = (version.as_deref(), source.as_deref());
        let mut levels = opt_levels("test", crate_name, version, source);
        if levels.is_empty() {
            levels = opt_levels("dev", crate_name, version, source);
        }
        if !levels.is_empty() && levels.iter().all(|l| optimises(Some(l))) {
            covered.push(crate_name.clone());
        } else if exempt(crate_name).is_none() {
            let shown = match version {
                Some(v) if locked.iter().filter(|(n, ..)| n == crate_name).count() > 1 => {
                    format!("{crate_name} {v}")
                }
                _ => crate_name.clone(),
            };
            problems.push(format!(
                "Cargo.lock has {shown}, a Wasm compiler-stack crate the dev/test profile \
                 does not optimise: add [profile.dev.package.{crate_name}] opt-level = 2 to \
                 Cargo.toml, or exempt it with a reason in crates/arc-host/src/tests/opt_profile.rs"
            ));
        }
    }
    (problems, covered)
}

/// This repository's profile holds the policy, and it optimises the compiler stack.
#[test]
fn opt_profile_this_repository() {
    let (problems, covered) =
        profile_problems(&workspace_toml("Cargo.toml"), &workspace_toml("Cargo.lock"));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    for name in ["wasmtime", "cranelift-codegen", "regalloc2"] {
        assert!(covered.iter().any(|c| c == name), "{name}: {covered:?}");
    }
}

/// The `source` line of a crates.io package in `Cargo.lock`.
const CRATES_IO: &str = "\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"";

/// A lock with the workspace member `arc-host`, the dependency `serde`, two compiler crates and
/// one exempt compiler crate, plus `extra`: a registry entry per name, a path entry (no
/// `source`) for a name written `=name`; version 1.0.0, or `<v>` for an entry written `name@<v>`.
fn lock(extra: &str) -> Table {
    let mut text = String::new();
    for entry in format!("=arc-host serde regalloc2 cranelift-codegen wasm-encoder {extra}")
        .split_whitespace()
    {
        let (entry, version) = entry.split_once('@').unwrap_or((entry, "1.0.0"));
        let (name, source) = entry
            .strip_prefix('=')
            .map_or((entry, CRATES_IO), |n| (n, ""));
        writeln!(
            text,
            "[[package]]\nname = \"{name}\"\nversion = \"{version}\"{source}"
        )
        .unwrap();
    }
    text.parse().unwrap()
}

/// Fixture cases: (name, Cargo.toml, extra entries for [`lock`], what the problems must name;
/// nothing: the pair passes). In a manifest `{C}` stands for both compiler crates of [`lock`]
/// optimised in tables of their own, `{G}` for cranelift-codegen alone, and `{R}` for `{G}`
/// followed by the `[profile.dev.package.regalloc2]` header.
#[rustfmt::skip]
const CASES: &[(&str, &str, &str, &[&str])] = &[
    ("base", "{C}", "", &[]),
    ("integer 1 is optimised", "{R}opt-level = 1", "", &[]),
    ("\"z\" is optimised", "{R}opt-level = \"z\"", "", &[]),
    ("string \"1\" is optimised", "{R}opt-level = \"1\"", "", &[]),
    ("string \"3\" is optimised", "{R}opt-level = \"3\"", "", &[]),
    ("each pattern prefix and name, uncovered", "{C}",
        "cranelift-x wasmtime-x pulley-x gimli object target-lexicon wasmparser",
        &["has cranelift-x,", "has wasmtime-x,", "has pulley-x,", "has gimli,", "has object,",
            "has target-lexicon,", "has wasmparser,"]),
    ("a non-stack lookalike passes", "{C}", "gimli-x objects xregalloc2", &[]),
    ("an exempt crate passes unoptimised", "{C}", "pulley-interpreter", &[]),
    ("a compiler crate without a table", "{G}", "", &["Cargo.lock has regalloc2,"]),
    ("a missing opt-level", "{R}debug = true", "", &["Cargo.lock has regalloc2,"]),
    ("opt-level = 0", "{R}opt-level = 0", "", &["Cargo.lock has regalloc2,"]),
    ("opt-level = \"0\"", "{R}opt-level = \"0\"", "", &["Cargo.lock has regalloc2,"]),
    ("opt-level = 4", "{R}opt-level = 4", "", &["Cargo.lock has regalloc2,"]),
    ("an opt-level of another type", "{R}opt-level = true", "", &["Cargo.lock has regalloc2,"]),
    ("a string \"2\" is optimised", "{R}opt-level = \"2\"", "", &[]),
    ("\"s\" is optimised", "{R}opt-level = \"s\"", "", &[]),
    ("test overriding dev to 0", "{C}[profile.test.package.cranelift-codegen]\nopt-level = 0", "",
        &["Cargo.lock has cranelift-codegen,"]),
    ("test 2 over unset dev passes", "{G}[profile.test.package.regalloc2]\nopt-level = 2", "", &[]),
    ("test 3 over dev's 2 passes", "{C}[profile.test.package.regalloc2]\nopt-level = 3", "", &[]),
    ("a non-member package.<dep> passes",
        "{C}[profile.dev.package.serde]\nopt-level = 3\ndebug-assertions = false", "", &[]),
    ("path + registry entry: a member", "{C}[profile.test.package.serde]\nopt-level = 1", "=serde",
        &["[profile.test.package.serde] sets opt-level for a workspace member"]),
    // Other TOML spellings resolve to the same tables (no spelling-specific code). A nested
    // inline table, which the AWK checker refused as unreadable, is judged on its content.
    ("an inline table turning optimisation off",
        "{C}[profile.test.package]\ncranelift-codegen = { opt-level = 0 }", "",
        &["Cargo.lock has cranelift-codegen,"]),
    ("a dotted member key", "[profile.dev]\npackage.arc-host.overflow-checks = false\n{C}", "",
        &["[profile.dev.package.arc-host] sets overflow-checks for a workspace member"]),
    ("an inline member table",
        "{C}[profile.dev.package]\narc-host = { opt-level = 1, debug-assertions = false }", "",
        &["[profile.dev.package.arc-host] sets opt-level for a workspace member",
            "[profile.dev.package.arc-host] sets debug-assertions for a workspace member"]),
    ("a dotted package.\"*\" key", "[profile.dev]\npackage.\"*\".debug-assertions = false\n{C}", "",
        &["[profile.dev.package.*] sets debug-assertions:"]),
    ("quoted keys",
        "[profile.\"test\"]\n\"overflow-checks\" = false\n\
         [profile.dev.package.\"arc-host\"]\nopt-level = 3\n{C}", "",
        &["[profile.test] sets overflow-checks:",
            "[profile.dev.package.arc-host] sets opt-level for a workspace member"]),
    ("a nested inline member table",
        "[profile.dev]\npackage = { arc-host = { opt-level = 3 }, \
         regalloc2 = { opt-level = 2 }, cranelift-codegen = { opt-level = 2 } }", "",
        &["[profile.dev.package.arc-host] sets opt-level for a workspace member"]),
    ("a nested inline table covers",
        "[profile.dev]\npackage = { regalloc2 = { opt-level = 2 }, \
         cranelift-codegen = { opt-level = 2 } }", "", &[]),
    // Package ID specs: a versioned key names the member.
    ("a member as name@version",
        "{C}[profile.test.package.\"arc-host@1.0.0\"]\noverflow-checks = false",
        "", &["[profile.test.package.arc-host@1.0.0] sets overflow-checks for a workspace member"]),
    ("a member as name:version", "{C}[profile.dev.package.\"arc-host:1.0.0\"]\nopt-level = 3", "",
        &["[profile.dev.package.arc-host:1.0.0] sets opt-level for a workspace member"]),
    // Package ID specs (tooling/04 A4): `name@version`, `name:version` and the URL forms Cargo
    // resolves (`<url>#<name>@<version>`, `<url>#<version>` and a bare `<url>`, whose last path
    // segment is the name). A key names a member by its name, whatever the version; it covers a
    // compiler crate of the lock when name and (partial) version match.
    ("a member as a path URL with a version fragment",
        "{C}[profile.dev.package.\"path+file:///w/crates/arc-host#1.0.0\"]\nopt-level = 3", "",
        &["[profile.dev.package.path+file:///w/crates/arc-host#1.0.0] sets opt-level for a workspace member"]),
    ("a member as URL#name@version",
        "{C}[profile.test.package.\"path+file:///w/crates/other-dir#arc-host@0.1.0\"]\n\
         debug-assertions = false", "",
        &["#arc-host@0.1.0] sets debug-assertions for a workspace member"]),
    ("a member as URL#name",
        "{C}[profile.dev.package.\"path+file:///w/x#arc-host\"]\noverflow-checks = false", "",
        &["#arc-host] sets overflow-checks for a workspace member"]),
    ("a member as a bare path URL",
        "{C}[profile.dev.package.\"path+file:///w/crates/arc-host\"]\nopt-level = 1", "",
        &["arc-host] sets opt-level for a workspace member"]),
    ("a member as a registry URL spec",
        "{C}[profile.test.package.\"registry+https://example.invalid/index#arc-host@1.0.0\"]\n\
         overflow-checks = false", "", &["sets overflow-checks for a workspace member"]),
    ("an unreadable package spec fails closed",
        "{C}[profile.dev.package.\"path+file:///w/x#\"]\ndebug = true", "",
        &["[profile.dev.package.path+file:///w/x#] is not a package ID spec this check can read"]),
    ("an empty name@version fails closed", "{C}[profile.dev.package.\"@1.0.0\"]\ndebug = true", "",
        &["[profile.dev.package.@1.0.0] is not a package ID spec"]),
    ("name@version covers", "{G}[profile.dev.package.\"regalloc2@1.0.0\"]\nopt-level = 2", "", &[]),
    ("name:version covers", "{G}[profile.dev.package.\"regalloc2:1.0.0\"]\nopt-level = 2", "", &[]),
    ("a partial version covers", "{G}[profile.dev.package.\"regalloc2@1\"]\nopt-level = 2", "", &[]),
    ("a registry URL#name@version covers",
        "{G}[profile.dev.package.\"registry+https://github.com/rust-lang/crates.io-index#regalloc2@1.0.0\"]\n\
         opt-level = 2", "", &[]),
    ("a URL spec of another registry does not cover (name@version matches)",
        "{G}[profile.dev.package.\"registry+https://example.invalid/index#regalloc2@1.0.0\"]\n\
         opt-level = 2", "", &["Cargo.lock has regalloc2,"]),
    ("a URL#version of another registry does not cover (name from the path)",
        "{G}[profile.dev.package.\"registry+https://example.invalid/regalloc2#1.0\"]\nopt-level = 2",
        "", &["Cargo.lock has regalloc2,"]),
    ("a path URL does not cover a registry crate",
        "{G}[profile.dev.package.\"path+file:///w/regalloc2#1.0.0\"]\nopt-level = 2",
        "", &["Cargo.lock has regalloc2,"]),
    ("a kind-less crates.io URL covers",
        "{G}[profile.dev.package.\"https://github.com/rust-lang/crates.io-index#regalloc2@1.0.0\"]\n\
         opt-level = 2", "", &[]),
    ("another version does not cover",
        "{G}[profile.dev.package.\"regalloc2@9.9.9\"]\nopt-level = 2", "",
        &["Cargo.lock has regalloc2,"]),
    ("a partial version matches whole components",
        "{G}[profile.dev.package.\"regalloc2@1.0.0\"]\nopt-level = 2\n\
         [profile.dev.package.\"regalloc2@1.1\"]\nopt-level = 2", "regalloc2@1.10.0",
        &["Cargo.lock has regalloc2 1.10.0,"]),
    ("a URL spec of another version does not cover",
        "{G}[profile.dev.package.\"registry+https://example.invalid/index#regalloc2@2.0.0\"]\n\
         opt-level = 2", "", &["Cargo.lock has regalloc2,"]),
    ("a URL-spec test override turning optimisation off",
        "{C}[profile.test.package.\"registry+https://github.com/rust-lang/crates.io-index#cranelift-codegen@1.0.0\"]\n\
         opt-level = 0", "", &["Cargo.lock has cranelift-codegen,"]),
    ("an inline table covers", "{G}[profile.dev.package]\nregalloc2 = { opt-level = 2 }", "", &[]),
    ("a dotted key covers", "[profile.dev]\npackage.regalloc2.opt-level = 2\n{G}", "", &[]),
];

#[test]
fn opt_profile_fixtures() {
    let codegen = "\n[profile.dev.package.cranelift-codegen]\nopt-level = 2\n";
    let both = format!("\n[profile.dev.package.regalloc2]\nopt-level = 2{codegen}");
    let fill = |m: &str| {
        m.replace("{C}", &both)
            .replace("{R}", "{G}[profile.dev.package.regalloc2]\n")
            .replace("{G}", codegen)
    };
    let mut failed = Vec::new();
    // A case that names nothing must pass; any other must fail naming each string.
    let mut check = |name: &str, manifest: &str, extra: &str, named: &[&str]| {
        let manifest: Table = toml::from_str(manifest).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (problems, _) = profile_problems(&manifest, &lock(extra));
        let ok = if named.is_empty() {
            problems.is_empty()
        } else {
            named.iter().all(|n| problems.iter().any(|p| p.contains(n)))
        };
        if !ok {
            failed.push(format!("{name}: got {problems:#?}"));
        }
    };
    for &(name, m, extra, named) in CASES {
        check(name, &fill(m), extra, named);
    }
    // Each workspace key in each workspace table and in each profile's member table.
    for key in ["opt-level", "debug-assertions", "overflow-checks"] {
        for prof in ["dev", "test"] {
            for (table, whose) in [
                ("", ":"),
                (".package.\"*\"", ":"),
                (".package.arc-host", " for"),
            ] {
                let named = format!(
                    "[profile.{prof}{}] sets {key}{whose}",
                    table.replace('"', "")
                );
                let manifest = format!("[profile.{prof}{table}]\n{key} = 1\n{both}");
                check(&named, &manifest, "", &[&named]);
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

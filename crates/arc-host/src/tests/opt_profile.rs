//! The workspace's dev/test profile policy (slice tooling/03, B2; a Rust test since quality/06,
//! B7 (b)), checked on the parsed `Cargo.toml` and `Cargo.lock`:
//! - every Wasm compiler-stack crate in `Cargo.lock` ([`is_compiler_stack`]) is built optimised
//!   in test builds or [`exempt`] with a reason, so a wasmtime bump that adds a crate cannot
//!   silently leave it unoptimised. The effective setting is the test profile's:
//!   `profile.test.package.<name>.opt-level` if set, else `profile.dev.package.<name>.opt-level`
//!   (the test profile inherits dev); it must be 1-3, `"s"` or `"z"` (an integer or a string);
//! - the workspace crates keep opt-level 0 with debug assertions and overflow checks: no
//!   `opt-level`, `debug-assertions` or `overflow-checks` in `profile.dev`, `profile.test`, their
//!   `package."*"` tables, or `profile.{dev,test}.package.<member>` for a workspace member (a name
//!   with any `Cargo.lock` entry that has no `source`).
//!
//! Lives in arc-host, which owns the wasmtime/Cranelift dependency the policy is about and
//! already has `toml`; a module of the lib test binary adds no link step.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use toml::{Table, Value};

use super::workspace_root;

/// The keys that would change how the workspace crates are built in dev/test.
const WORKSPACE_KEYS: [&str; 3] = ["opt-level", "debug-assertions", "overflow-checks"];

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

/// Compiler-stack crates that need no optimisation, with the reason. Only code that runs while
/// tests compile guest components is worth optimising.
fn exempt(name: &str) -> Option<&'static str> {
    Some(match name {
        "cranelift-codegen-meta"
        | "cranelift-isle"
        | "cranelift-srcgen"
        | "cranelift-assembler-x64-meta" => {
            "build-script code generators of cranelift-codegen; run once per build, not by tests"
        }
        "pulley-macros"
        | "wasmtime-internal-component-macro"
        | "wasmtime-internal-versioned-export-macros"
        | "wasmtime-internal-wit-bindgen"
        | "wasmtime-internal-component-util" => {
            "proc macros and their helpers; run at compile time only"
        }
        "pulley-interpreter" => {
            "the Pulley bytecode interpreter; tests compile to the host ISA, never to Pulley"
        }
        "wasm-encoder" | "wasmprinter" | "wasm-metadata" | "wit-parser" | "wit-component" => {
            "component tooling outside the compile path (no Cranelift work)"
        }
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

/// The policy's problems for a manifest/lock pair (empty when it holds), and the compiler-stack
/// crates it found optimised.
fn profile_problems(manifest: &Table, lock: &Table) -> (Vec<String>, Vec<String>) {
    let mut problems = Vec::new();
    let packages: Vec<&Table> = lock
        .get("package")
        .and_then(Value::as_array)
        .map_or_default(|a| a.iter().filter_map(Value::as_table).collect());
    let name = |p: &&Table| p.get("name").and_then(Value::as_str).map(str::to_owned);
    let locked: BTreeSet<String> = packages.iter().filter_map(name).collect();
    let members: BTreeSet<String> = packages
        .iter()
        .filter(|p| !p.contains_key("source"))
        .filter_map(name)
        .collect();

    let profile = sub(Some(manifest), "profile");
    let defaults = "the workspace crates must keep the dev defaults \
                    (opt-level 0, debug assertions, overflow checks)";
    for prof in ["dev", "test"] {
        let table = sub(profile, prof);
        let mut checked = vec![(format!("profile.{prof}"), table, "")];
        for (pkg, settings) in sub(table, "package").into_iter().flatten() {
            let whose = if pkg == "*" {
                ""
            } else if members.contains(pkg) {
                " for a workspace member"
            } else {
                continue;
            };
            checked.push((
                format!("profile.{prof}.package.{pkg}"),
                settings.as_table(),
                whose,
            ));
        }
        for (path, settings, whose) in checked {
            for key in WORKSPACE_KEYS {
                if let Some(v) = settings.and_then(|t| t.get(key)) {
                    let v = match v {
                        Value::String(s) => s.clone(),
                        Value::Integer(n) => n.to_string(),
                        Value::Boolean(b) => b.to_string(),
                        other => format!("{other:?}"),
                    };
                    problems.push(format!("[{path}] sets {key} = {v}{whose}: {defaults}"));
                }
            }
        }
    }

    let opt_level = |prof: &str, crate_name: &str| {
        sub(sub(sub(profile, prof), "package"), crate_name).and_then(|t| t.get("opt-level"))
    };
    let mut covered = Vec::new();
    for crate_name in locked.iter().filter(|n| is_compiler_stack(n)) {
        let level = opt_level("test", crate_name).or_else(|| opt_level("dev", crate_name));
        if optimises(level) {
            covered.push(crate_name.clone());
        } else if exempt(crate_name).is_none() {
            problems.push(format!(
                "Cargo.lock has {crate_name}, a Wasm compiler-stack crate the dev/test profile \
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
    let read = |file: &str| -> Table {
        std::fs::read_to_string(workspace_root().join(file))
            .unwrap()
            .parse()
            .unwrap()
    };
    let (problems, covered) = profile_problems(&read("Cargo.toml"), &read("Cargo.lock"));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    for name in ["wasmtime", "cranelift-codegen", "regalloc2"] {
        assert!(
            covered.iter().any(|c| c == name),
            "{name} not optimised: {covered:?}"
        );
    }
}

/// A lock with the workspace member `arc-host`, the dependency `serde`, two compiler crates and
/// one exempt compiler crate, plus `extra`: a registry entry per name, a path entry (no
/// `source`) for a name written `=name`.
fn lock(extra: &str) -> Table {
    let base = "=arc-host serde regalloc2 cranelift-codegen wasm-encoder";
    let mut text = String::new();
    for entry in format!("{base} {extra}").split_whitespace() {
        let (name, source) = entry
            .strip_prefix('=')
            .map_or((entry, "\nsource = \"registry+x\""), |n| (n, ""));
        writeln!(
            text,
            "[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"{source}"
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
    ("an uncovered cranelift crate", "{C}", "cranelift-x", &["Cargo.lock has cranelift-x,"]),
    ("an uncovered wasmtime crate", "{C}", "wasmtime-x", &["Cargo.lock has wasmtime-x,"]),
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
    ("test 2 over an unset dev passes", "{G}[profile.test.package.regalloc2]\nopt-level = 2", "",
        &[]),
    ("test 3 over dev's 2 passes", "{C}[profile.test.package.regalloc2]\nopt-level = 3", "", &[]),
    ("a non-member package.<dep> passes",
        "{C}[profile.dev.package.serde]\nopt-level = 3\ndebug-assertions = false", "", &[]),
    ("a path and a registry entry make a member",
        "{C}[profile.test.package.serde]\noverflow-checks = false", "=serde",
        &["[profile.test.package.serde] sets overflow-checks = false for a workspace member"]),
    // Other TOML spellings resolve to the same tables (no spelling-specific code). A nested
    // inline table, which the AWK checker refused as unreadable, is judged on its content.
    ("an inline table turning optimisation off",
        "{C}[profile.test.package]\ncranelift-codegen = { opt-level = 0 }", "",
        &["Cargo.lock has cranelift-codegen,"]),
    ("a dotted member key", "[profile.dev]\npackage.arc-host.overflow-checks = false\n{C}", "",
        &["[profile.dev.package.arc-host] sets overflow-checks = false for a workspace member"]),
    ("an inline member table",
        "{C}[profile.dev.package]\narc-host = { opt-level = 1, debug-assertions = false }", "",
        &["[profile.dev.package.arc-host] sets opt-level = 1 for a workspace member",
            "[profile.dev.package.arc-host] sets debug-assertions = false for a workspace member"]),
    ("a dotted package.\"*\" key", "[profile.dev]\npackage.\"*\".debug-assertions = false\n{C}", "",
        &["[profile.dev.package.*] sets debug-assertions = false:"]),
    ("quoted keys",
        "[profile.\"test\"]\n\"overflow-checks\" = false\n\
         [profile.dev.package.\"arc-host\"]\nopt-level = 3\n{C}", "",
        &["[profile.test] sets overflow-checks = false:",
            "[profile.dev.package.arc-host] sets opt-level = 3 for a workspace member"]),
    ("a nested inline member table",
        "[profile.dev]\npackage = { arc-host = { opt-level = 3 }, \
         regalloc2 = { opt-level = 2 }, cranelift-codegen = { opt-level = 2 } }", "",
        &["[profile.dev.package.arc-host] sets opt-level = 3 for a workspace member"]),
    ("a nested inline table covers",
        "[profile.dev]\npackage = { regalloc2 = { opt-level = 2 }, \
         cranelift-codegen = { opt-level = 2 } }", "", &[]),
    ("an inline table covers", "{G}[profile.dev.package]\nregalloc2 = { opt-level = 2 }", "", &[]),
    ("a dotted key covers", "[profile.dev]\npackage.regalloc2.opt-level = 2\n{G}", "", &[]),
];

#[test]
fn opt_profile_fixtures() {
    let codegen = "\n[profile.dev.package.cranelift-codegen]\nopt-level = 2\n";
    let both = format!("\n[profile.dev.package.regalloc2]\nopt-level = 2{codegen}");
    let mut cases: Vec<(String, String, &str, Vec<String>)> = CASES
        .iter()
        .map(|&(name, manifest, extra, named)| {
            let manifest = manifest
                .replace("{C}", &both)
                .replace("{R}", "{G}[profile.dev.package.regalloc2]\n")
                .replace("{G}", codegen);
            (
                name.to_owned(),
                manifest,
                extra,
                named.iter().map(|&n| n.to_owned()).collect(),
            )
        })
        .collect();
    // Each workspace key in each workspace table and in each profile's member table.
    for key in [
        "opt-level = 1",
        "debug-assertions = false",
        "overflow-checks = false",
    ] {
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
                let manifest = format!("[profile.{prof}{table}]\n{key}\n{both}");
                cases.push((named.clone(), manifest, "", vec![named]));
            }
        }
    }
    let mut failed = Vec::new();
    for (name, manifest, extra, named) in cases {
        let manifest: Table = manifest
            .parse()
            .unwrap_or_else(|e| panic!("{name}: fixture: {e}"));
        let (problems, _) = profile_problems(&manifest, &lock(extra));
        // A case that names nothing must pass; any other must fail naming each string.
        let ok = if named.is_empty() {
            problems.is_empty()
        } else {
            named.iter().all(|n| problems.iter().any(|p| p.contains(n)))
        };
        if !ok {
            failed.push(format!("{name}: got {problems:#?}"));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

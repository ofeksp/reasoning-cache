//! The workspace's dev/test profile policy (slice tooling/03, B2; quality/06, B7 (b)), on the
//! parsed `Cargo.toml` and `Cargo.lock`. Every Wasm compiler-stack crate in the lock is optimised
//! in test builds (`profile.test.package.<name>.opt-level`, else dev's: 1-3, `"s"` or `"z"`) or
//! [`exempt`] with a reason, so a wasmtime bump cannot silently add an unoptimised one. The
//! workspace crates keep the dev defaults: no `opt-level`, `debug-assertions` or `overflow-checks`
//! in `profile.{dev,test}`, their `package."*"`, or their `package.<member>` (a member: a name
//! with any lock entry without `source`). Here because arc-host owns the wasmtime dependency and
//! has `toml`; a module of the lib test binary adds no link step.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use toml::{Table, Value};

use super::workspace_root;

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
            let path = format!("profile.{prof}.package.{pkg}");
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
    let read = |f: &str| -> Table {
        toml::from_str(&std::fs::read_to_string(workspace_root().join(f)).unwrap()).unwrap()
    };
    let (problems, covered) = profile_problems(&read("Cargo.toml"), &read("Cargo.lock"));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    for name in ["wasmtime", "cranelift-codegen", "regalloc2"] {
        assert!(covered.iter().any(|c| c == name), "{name}: {covered:?}");
    }
}

/// A lock with the workspace member `arc-host`, the dependency `serde`, two compiler crates and
/// one exempt compiler crate, plus `extra`: a registry entry per name, a path entry (no
/// `source`) for a name written `=name`.
fn lock(extra: &str) -> Table {
    let mut text = String::new();
    for entry in format!("=arc-host serde regalloc2 cranelift-codegen wasm-encoder {extra}")
        .split_whitespace()
    {
        let (name, source) = entry
            .strip_prefix('=')
            .map_or((entry, "\nsource = \"registry+x\""), |n| (n, ""));
        writeln!(text, "[[package]]\nname = \"{name}\"{source}").unwrap();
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
    let mut cases: Vec<_> = CASES
        .iter()
        .map(|&(name, m, extra, named)| (name.to_owned(), fill(m), extra, named.to_vec()))
        .collect();
    // Each workspace key in each workspace table and in each profile's member table.
    let mut generated = Vec::new();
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
                let k = key.split(' ').next().unwrap_or(key);
                let named = format!("[profile.{prof}{}] sets {k}{whose}", table.replace('"', ""));
                generated.push((named, format!("[profile.{prof}{table}]\n{key}\n{both}")));
            }
        }
    }
    for (named, manifest) in &generated {
        cases.push((named.clone(), manifest.clone(), "", vec![named.as_str()]));
    }
    let mut failed = Vec::new();
    for (name, manifest, extra, named) in cases {
        let manifest: Table = toml::from_str(&manifest).unwrap_or_else(|e| panic!("{name}: {e}"));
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

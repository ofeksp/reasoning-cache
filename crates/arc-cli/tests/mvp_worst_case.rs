//! The showcase's worst-case cost from its caps (M5/10 C3, D69 c): `demo/showcase/caps.env`,
//! read with `scripts/showcase`'s key rule, priced against the code's own
//! `PriceTable::max_cost` on the committed `config/prices.toml` and the default roles. Prints
//! the C3 table and fails if a per-call maximum moves, a cap exceeds what the code enforces
//! (D43's `max_build_cost`; `arc serve` and `arc solve` must accept the serve and solve caps;
//! the serve cap stays under E6's default per-serve cap),
//! the hard bound is not $12.00 or the uncapped sum is not $715.06. Not an
//! `e2e*` binary: it runs in every `gate test`, and nothing is sent.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use arc_build::{BuilderConfig, PipelineCaps};
use arc_llm::wire::{Message, MessagesRequest};
use arc_llm::{JsonSchema, MicroUsd, PriceTable, Role, RoleConfig, json_len};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The seven keys `scripts/showcase`'s `read_caps` accepts.
const KEYS: [&str; 7] = [
    "BUILD_CAP_USD",
    "SERVE_CAP_USD",
    "SOLVE_CAP_USD",
    "SERVE_COUNT",
    "SOLVE_STEP",
    "JUDGE_COMMITTEE",
    "SERVE_RECORD",
];

/// `caps.env` by the script's rule: lines split on `\n` alone (as `read -r` reads them, so a
/// CR stays in its line), blank and `#` lines skipped, every other line `KEY=VALUE` with `KEY`
/// in `[A-Z_]+` and `VALUE` in `[a-z0-9.]+`, known keys only with the values `read_caps`
/// accepts for each, each once, all seven present. Never sourced.
fn read_caps(text: &str) -> BTreeMap<String, String> {
    let mut caps = BTreeMap::new();
    for line in text.split('\n') {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("not KEY=VALUE: {line}"));
        assert!(
            !key.is_empty() && key.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'),
            "caps.env: bad key in {line}"
        );
        assert!(
            !value.is_empty()
                && value
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.'),
            "caps.env: bad value in {line}"
        );
        assert!(KEYS.contains(&key), "caps.env: unknown key {key}");
        let allowed = match key {
            "BUILD_CAP_USD" | "SERVE_CAP_USD" | "SOLVE_CAP_USD" => {
                std::panic::catch_unwind(|| dollars(value)).is_ok()
            }
            "SERVE_COUNT" => (1..=12).map(|n| n.to_string()).any(|n| n == value),
            "SOLVE_STEP" => ["solve", "transcript"].contains(&value),
            "JUDGE_COMMITTEE" => ["1", "2"].contains(&value),
            _ => ["fixtures", "off", "skip"].contains(&value),
        };
        assert!(
            allowed,
            "caps.env: {key} has a value the script refuses: {value}"
        );
        assert!(
            caps.insert(key.to_owned(), value.to_owned()).is_none(),
            "caps.env: {key} given twice"
        );
    }
    assert_eq!(caps.len(), KEYS.len(), "caps.env: expected the seven keys");
    caps
}

/// A dollar amount (`^[0-9]+(\.[0-9]{1,6})?$`, the script's rule) in micro-USD; refused (a
/// panic) when it does not fit a `u64`, never wrapped.
fn dollars(text: &str) -> u64 {
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    assert!(
        !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()),
        "not a dollar amount: {text}"
    );
    assert!(
        text.contains('.') != frac.is_empty()
            && frac.len() <= 6
            && frac.bytes().all(|b| b.is_ascii_digit()),
        "not a dollar amount: {text}"
    );
    let frac: u64 = format!("{frac:0<6}").parse().unwrap();
    whole
        .parse::<u64>()
        .ok()
        .and_then(|w| w.checked_mul(1_000_000))
        .and_then(|w| w.checked_add(frac))
        .unwrap_or_else(|| panic!("dollar amount out of range: {text}"))
}

fn usd(micro: u64) -> String {
    format!("${}.{:06}", micro / 1_000_000, micro % 1_000_000)
}

/// `role`'s default request (`RoleConfig::default_for`), structured or not, with its one user
/// turn padded so the serialised request (what `max_cost` counts) is exactly `bytes`.
fn request(role: Role, structured: bool, bytes: u64) -> MessagesRequest {
    let config = RoleConfig::default_for(role);
    let schema = JsonSchema::parse(
        r#"{"type":"object","properties":{"answer":{"type":"string"}},"required":["answer"],"additionalProperties":false}"#,
    )
    .unwrap();
    let build = |text: String| {
        let messages = vec![Message::user(text)];
        if structured {
            config.structured_request(Vec::new(), messages, &schema)
        } else {
            config.request(Vec::new(), messages)
        }
        .unwrap()
    };
    let base = json_len(&build(String::new())).unwrap();
    assert!(base <= bytes, "{role:?}: the bare request is {base} bytes");
    let padded = build("a".repeat(usize::try_from(bytes - base).unwrap()));
    assert_eq!(json_len(&padded).unwrap(), bytes);
    padded
}

/// C3's arithmetic in micro-USD, rounded up as `max_cost` rounds: 1.1 times (prompt tokens
/// times the prompt rate, plus `max_tokens` times the output rate), each rate in tenths of a
/// micro-USD per token: Opus 5.5's dearest prompt and output rates (8 and 20 USD per million
/// tokens), Haiku 5.5's (1 and 2.50). The per-call rows check it against `max_cost`, so the
/// uncapped sum below uses the code's rates.
fn formula(prompt: u64, max_tokens: u64, (prompt_rate, output_rate): (u64, u64)) -> u64 {
    let tenths = prompt * prompt_rate + max_tokens * output_rate;
    (tenths * 11).div_ceil(100)
}
const OPUS: (u64, u64) = (80, 200);
const HAIKU: (u64, u64) = (10, 25);

/// The dollar amount right after `marker` in `arc <cmd> --help` (its first occurrence): the
/// only place `arc serve`'s default per-serve cap (E6) shows, since an explicit
/// `--max-serve-cost` may go up to $200.
fn help_amount(cmd: &str, marker: &str) -> u64 {
    let out = Command::new(env!("CARGO_BIN_EXE_arc"))
        .args([cmd, "--help"])
        .env_clear()
        .output()
        .unwrap();
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    let rest = help
        .split_once(marker)
        .unwrap_or_else(|| panic!("`arc {cmd} --help` has no {marker:?}: {help}"))
        .1;
    let amount: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    dollars(&amount)
}

/// The exit code of `arc <cmd> <flag> <value> --help`. `arc` checks every value before it
/// answers help (a usage error wins over help: exit 2), so 0 means the parser accepts `value`
/// for `flag` under the limit the code enforces, and nothing runs or is sent.
fn accepts(cmd: &str, flag: &str, value: &str) -> i32 {
    let out = Command::new(env!("CARGO_BIN_EXE_arc"))
        .args([cmd, flag, value, "--help"])
        .env_clear()
        .output()
        .unwrap();
    out.status.code().unwrap()
}

#[test]
fn showcase_caps_bound_the_worst_case() {
    let caps = read_caps(&std::fs::read_to_string(repo().join("demo/showcase/caps.env")).unwrap());
    let prices = PriceTable::load(repo().join("config/prices.toml")).unwrap();
    let structured = prices.structured_output_tokens();
    let max_tokens = |role| u64::from(RoleConfig::default_for(role).max_tokens.get());

    // (call, role, structured, request bytes, the table's figure in micro-USD, rounded)
    let rows = [
        (
            "Opus structured, 6 KiB (B Phases 1-4, J)",
            Role::Builder,
            true,
            6 << 10,
            442_000,
            OPUS,
        ),
        (
            "Opus structured, 64 KiB (large Phase 5)",
            Role::Builder,
            true,
            64 << 10,
            965_000,
            OPUS,
        ),
        (
            "S, 1 KiB (serve fallback, no schema)",
            Role::Source,
            false,
            1 << 10,
            361_000,
            OPUS,
        ),
        (
            "T structured, 3 KiB (extraction, equivalence)",
            Role::Target,
            true,
            3 << 10,
            13_500,
            HAIKU,
        ),
    ];
    println!("| call | request bytes | per-call maximum (micro-USD) |");
    let mut maxima = Vec::new();
    for (name, role, is_structured, bytes, figure, rates) in rows {
        let MicroUsd(max) = prices
            .max_cost(&request(role, is_structured, bytes))
            .unwrap();
        println!("| {name} | {bytes} | {max} ({}) |", usd(max));
        let config = RoleConfig::default_for(role);
        let prompt = bytes + if is_structured { structured } else { 0 };
        assert_eq!(
            max,
            formula(prompt, u64::from(config.max_tokens.get()), rates),
            "{name}: max_cost differs from C3's arithmetic"
        );
        // Rounds to the table's figure: within half of its last printed digit.
        let half = if figure % 1_000 == 0 { 500 } else { 50 };
        assert!(
            max.abs_diff(figure) < half,
            "{name}: {max} does not round to {figure}"
        );
        maxima.push(max);
    }
    assert_eq!(maxima, [442_112, 964_762, 361_012, 13_517]);

    let build = dollars(&caps["BUILD_CAP_USD"]);
    let serve = dollars(&caps["SERVE_CAP_USD"]);
    let solve = dollars(&caps["SOLVE_CAP_USD"]);
    let count: u64 = caps["SERVE_COUNT"].parse().unwrap();
    let MicroUsd(max_build_cost) = BuilderConfig::default().max_build_cost;
    assert!(
        build <= max_build_cost,
        "BUILD_CAP_USD {build} > max_build_cost {max_build_cost}"
    );
    // The serve and solve caps by the code's own limits: the parser accepts each cap as the
    // showcase passes it (`--max-serve-cost`, `--max-cost`), and refuses a value one micro-USD
    // over `arc solve`'s maximum, so the check reaches the limit rather than only the syntax.
    assert_eq!(
        accepts("serve", "--max-serve-cost", &caps["SERVE_CAP_USD"]),
        0,
        "arc serve refuses SERVE_CAP_USD {serve}"
    );
    assert_eq!(
        accepts("solve", "--max-cost", &caps["SOLVE_CAP_USD"]),
        0,
        "arc solve refuses SOLVE_CAP_USD {solve} (over its maximum)"
    );
    assert_eq!(accepts("solve", "--max-cost", "0.500001"), 2);
    assert_eq!(accepts("serve", "--max-serve-cost", "200.000001"), 2);
    // C3 also keeps SERVE_CAP_USD at or under E6's default, which the parser does not enforce
    // on an explicit value: read from `arc serve --help` (Codex r2 1).
    let serve_default = help_amount("serve", "decimal number of dollars (default ");
    assert!(
        serve <= serve_default,
        "SERVE_CAP_USD {serve} > E6's default {serve_default}"
    );

    let hard = count
        .checked_mul(serve)
        .and_then(|s| s.checked_add(solve))
        .and_then(|s| s.checked_add(build))
        .expect("the hard bound overflows u64");
    println!(
        "hard bound: SOLVE_CAP_USD + BUILD_CAP_USD + SERVE_COUNT x SERVE_CAP_USD = {}",
        usd(hard)
    );
    assert_eq!(hard, 12_000_000);

    // The call caps alone (C3's "build, uncapped"): every B and J call at Opus's output cap,
    // every T call at T's, all request bytes at Opus's prompt rate, plus each call's
    // structured allowance at its model's rate.
    let caps = PipelineCaps::default();
    let tenths = caps.max_prompt_bytes * OPUS.0
        + u64::from(caps.max_builder_calls)
            * (max_tokens(Role::Builder) * OPUS.1 + structured * OPUS.0)
        + u64::from(caps.max_judge_calls)
            * (max_tokens(Role::Judge) * OPUS.1 + structured * OPUS.0)
        + u64::from(caps.max_target_calls)
            * (max_tokens(Role::Target) * HAIKU.1 + structured * HAIKU.0);
    let uncapped = (tenths * 11).div_ceil(100);
    println!(
        "build, uncapped (PipelineCaps::default()): {}",
        usd(uncapped)
    );
    assert!(
        uncapped > hard,
        "the call caps would bound the money: {uncapped}"
    );
    // D69 (c) and the spec quote this sum as $715.06.
    assert_eq!(
        (uncapped + 5_000) / 10_000,
        71_506,
        "the uncapped sum is no longer $715.06: {}",
        usd(uncapped)
    );
}

#[test]
fn caps_rule_refuses_unknown_and_repeated_keys() {
    let ok = "# c\n\nBUILD_CAP_USD=8\nSERVE_CAP_USD=0.5\nSOLVE_CAP_USD=0.5\nSERVE_COUNT=7\n\
              SOLVE_STEP=solve\nJUDGE_COMMITTEE=2\nSERVE_RECORD=fixtures\n";
    assert_eq!(read_caps(ok).len(), 7);
    for bad in [
        format!("{ok}OTHER=1\n"),
        format!("{ok}SERVE_COUNT=7\n"),
        ok.replace("SERVE_RECORD=fixtures\n", ""),
        ok.replace("=8", "=$(x)"),
        ok.replace("JUDGE_COMMITTEE=2", "JUDGE_COMMITTEE=3"),
        ok.replace("SERVE_COUNT=7", "SERVE_COUNT=07"),
        ok.replace("SERVE_COUNT=7", "SERVE_COUNT=13"),
        ok.replace("=0.5\nSOLVE", "=0.5000000\nSOLVE"),
        ok.replace("SOLVE_STEP=solve", "SOLVE_STEP=other"),
        ok.replace("SERVE_RECORD=fixtures", "SERVE_RECORD=on"),
        // The script reads lines with `read -r`: a CR stays in the line and fails its regex.
        ok.replace('\n', "\r\n"),
        ok.replace("SERVE_COUNT=7\n", "SERVE_COUNT=7\r\n"),
        ok.replace("\n\n", "\n\r\n"),
    ] {
        assert!(
            std::panic::catch_unwind(|| read_caps(&bad)).is_err(),
            "{bad}"
        );
    }
    assert_eq!(dollars("8"), 8_000_000);
    assert_eq!(dollars("0.5"), 500_000);
    // A CR on a comment line is skipped, as the script skips it.
    assert_eq!(read_caps(&ok.replace("# c\n", "# c\r\n")).len(), 7);
    // u64::MAX micro-USD is about $18.4 trillion: larger amounts are refused, never wrapped.
    assert_eq!(dollars("18446744073709.551615"), u64::MAX);
    for bad in [
        "8.",
        ".5",
        "0.1234567",
        "1e3",
        "18446744073709.551616",
        "18446744073710",
        "99999999999999999999",
    ] {
        assert!(std::panic::catch_unwind(|| dollars(bad)).is_err(), "{bad}");
    }
}

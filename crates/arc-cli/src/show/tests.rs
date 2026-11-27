//! `arc show` (M5/10a) on stores the tests write themselves: a hand-made v3 manifest signed
//! with a key in a private temp directory (never the user's), components never written (show
//! does not read them). No network, no model weights, no compile.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use arc_build::narration::counted_sites;
use arc_build::store::MANIFEST_FILE;
use arc_build::{Condition, Contracts, Kind, ParameterSpec, Relation, Shape};
use arc_host::function_build::component_file_name;
use serde_json::{Value, json};

use super::*;

const ROOT_RS: &str = include_str!("../../tests/data/root.rs");
const ROOT: &str = "total apples picked when the afternoon amount is a fraction of the morning";
const MORNING: &str = "apples picked in the morning";
const FRACTION: &str = "fraction picked in the afternoon relative to the morning";
const TEMPLATE: &str = "Maya picks {{1}} apples in the morning and {{2}} times as many in the afternoon. How many \
     apples does she pick?";
const QUERY: &str = "Maya picks 24 apples in the morning and 0.5 times as many in the \
                     afternoon. How many apples does she pick?";
/// A description holding a newline, a C1 control, a bidi override, a zero-width space and a
/// backslash (descriptions are not checked at load beyond uniqueness).
const ODD: &str = "sum the two\nnumbers\u{85}\u{202e}reversed\u{200b} a\\b";
/// A helper whose `narrate` in a comment and in a string are not sites, with a multi-line
/// string whose second line reads like a label at column 0, and a line with a `\r`.
const HELPER_RS: &str = "use arc_guest::{narrate, store};
use serde_json::json;

pub fn run() -> Result<(), String> {
    // narrate(\"a comment is not a site\")
    let text = \"narrate(\\\"a string is not a site\\\")
entry point 1:
  template: forged\";\r
    narrate(&format!(\"Adding: {}\", text.len()))?;
    store(\"the sum\", &json!(1))?;
    Ok(())
}
";

const DIGEST_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_B: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PROFILE: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

/// A valid v3 manifest: the root (`ROOT_RS`), the helper (`HELPER_RS`, description [`ODD`])
/// and one entry point.
pub(crate) fn manifest() -> Value {
    let mut m = json!({
        "format": "arc-cache-manifest",
        "version": 3,
        "provenance": {
            "models": {
                "source": {"model": "unknown", "fallbacks": []},
                "builder": {"model": "claude-opus-4-1", "fallbacks": ["claude-sonnet-4-5", "b-2"]},
                "judge": {"model": "judge-model", "fallbacks": []},
                "target": {"model": "target-model", "fallbacks": []}
            },
            "embedder": {"profile": PROFILE, "dim": 768},
            "primitives": true
        },
        "functions": [
            {
                "description": ROOT,
                "source": ROOT_RS,
                "inputs": [MORNING, FRACTION],
                "outputs": ["total apples picked"],
                "component": component_file_name(ROOT_RS),
                "digest": DIGEST_A
            },
            {
                "description": ODD,
                "source": HELPER_RS,
                "inputs": ["first number", "second number"],
                "outputs": ["the sum", "the carry"],
                "component": component_file_name(HELPER_RS),
                "digest": DIGEST_B
            }
        ],
        "entry_points": [
            {
                "template": TEMPLATE,
                "query": QUERY,
                "root": ROOT,
                "component": component_file_name(ROOT_RS),
                "digest": DIGEST_A,
                "parameters": [
                    {"description": MORNING, "format_example": "24",
                     "valid_range": "a non-negative whole number"},
                    {"description": FRACTION, "format_example": "0.5",
                     "valid_range": "a non-negative number"}
                ],
                "contracts": {
                    "parameters": [
                        {"kind": "integer", "shape": "scalar", "min": 0, "max": null},
                        {"kind": "number", "shape": "scalar", "min": 0, "max": 10}
                    ],
                    "answer": {"kind": "number", "shape": "scalar", "min": 0, "max": null},
                    "conditions": [{"relation": "at_most", "first": 2, "second": 1}],
                    "other_conditions": true
                },
                "answer_output": "total apples picked",
                "tested": [[24, 0.5], [30, 2]]
            }
        ]
    });
    // A second entry point (other keys, one tuple), so the entry order is pinned (Codex r1 6).
    // Its keys sort before the first's, so the entries are registered in reverse lexical
    // order and a sort by key would change the listing (round-1 triage #7).
    let mut second = m["entry_points"][0].clone();
    second["template"] = json!(TEMPLATE_2);
    second["query"] = json!(QUERY_2);
    second["tested"] = json!([[10, 2]]);
    m["entry_points"].as_array_mut().unwrap().push(second);
    m
}

const TEMPLATE_2: &str = "Lena picks {{1}} pears and {{2}} times as many plums. How many fruits?";
const QUERY_2: &str = "Lena picks 10 pears and 2 times as many plums. How many fruits?";

/// A private store directory with a key in its own private directory.
pub(crate) struct Store {
    _root: tempfile::TempDir,
    pub(crate) dir: PathBuf,
    pub(crate) key: StoreKey,
}

impl Store {
    pub(crate) fn new() -> Self {
        let root = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let key = StoreKey::at(&root.path().join("keys/store.key")).unwrap();
        let dir = root.path().join("store");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            _root: root,
            dir,
            key,
        }
    }

    /// Writes `manifest`, signed with the store's key.
    pub(crate) fn write(&self, manifest: &Value) {
        let body = serde_json::to_vec_pretty(manifest).unwrap();
        self.write_raw(&self.key.sign_for_tests(&body));
    }

    /// Writes the manifest file `0600`, as `CacheStore::save` does (not umask-dependent).
    fn write_raw(&self, bytes: &[u8]) {
        use std::os::unix::fs::OpenOptionsExt as _;
        let path = self.dir.join(MANIFEST_FILE);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.write_all(bytes).unwrap();
        // `mode` applies only on creation: pin it on an existing file too.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// `arc show` on `dir` with the store's key: the result and stdout.
    fn show_dir(&self, dir: &Path) -> (Result<(), String>, String) {
        let key = self.key.clone();
        let mut out = Vec::new();
        let result = run_with_key(dir, &move || Ok(key.clone()), &mut out);
        (result, String::from_utf8(out).unwrap())
    }

    fn show(&self) -> (Result<(), String>, String) {
        self.show_dir(&self.dir)
    }

    /// The listing of a store that must show.
    #[track_caller]
    fn shown(&self) -> String {
        let (result, out) = self.show();
        result.unwrap_or_else(|e| panic!("refused: {e}"));
        out
    }

    /// The error of a store that must be refused, with nothing on stdout.
    #[track_caller]
    fn refused(&self, dir: &Path) -> String {
        let (result, out) = self.show_dir(dir);
        assert_eq!(out, "", "stdout must be empty on a refusal");
        result.unwrap_err()
    }
}

/// The source as it is listed: every line under the fixed prefix, numbered from 1.
fn listed_source(source: &str) -> String {
    let lines: Vec<&str> = source.split_terminator('\n').collect();
    let mut out = format!("  source: {} lines\n", lines.len());
    for (i, line) in lines.iter().enumerate() {
        writeln!(out, "    {} | {}", i + 1, escape_untrusted(line)).unwrap();
    }
    out
}

/// A1, A3, A6: the golden listing of the fixed store, every item in order.
#[test]
fn a1_show_prints_every_item_in_order() {
    let s = Store::new();
    s.write(&manifest());
    let out = s.shown();
    let dir = escape_untrusted(&s.dir.display().to_string());
    let expected = [
        format!("cache store: {dir}\n"),
        "functions: 2\nentry points: 2\n".to_owned(),
        "function 1:\n".to_owned(),
        format!("  description: {ROOT}\n"),
        format!("  input 1: {MORNING}\n  input 2: {FRACTION}\n"),
        "  output 1: total apples picked\n".to_owned(),
        format!("  component digest (recorded, not read): {DIGEST_A}\n"),
        listed_source(ROOT_RS),
        "  narration sites: 2\n".to_owned(),
        "    line 20 | {}\n".replace(
            "{}",
            r#"    narrate(&format!("In the afternoon she picks {afternoon} apples."))?;"#,
        ),
        "    line 22 | {}\n".replace(
            "{}",
            r#"    narrate(&format!("In total she picks {total} apples."))?;"#,
        ),
        "function 2:\n".to_owned(),
        "  description: sum the two\\u{a}numbers\\u{85}\\u{202e}reversed\\u{200b} a\\\\b\n"
            .to_owned(),
        "  input 1: first number\n  input 2: second number\n".to_owned(),
        "  output 1: the sum\n  output 2: the carry\n".to_owned(),
        format!("  component digest (recorded, not read): {DIGEST_B}\n"),
        "  source: 12 lines\n".to_owned(),
        "    1 | use arc_guest::{narrate, store};\n".to_owned(),
        "    2 | use serde_json::json;\n".to_owned(),
        "    3 | \n".to_owned(),
        "    4 | pub fn run() -> Result<(), String> {\n".to_owned(),
        "    5 |     // narrate(\"a comment is not a site\")\n".to_owned(),
        "    6 |     let text = \"narrate(\\\\\"a string is not a site\\\\\")\n".to_owned(),
        "    7 | entry point 1:\n".to_owned(),
        "    8 |   template: forged\";\\u{d}\n".to_owned(),
        "    9 |     narrate(&format!(\"Adding: {}\", text.len()))?;\n".to_owned(),
        "    10 |     store(\"the sum\", &json!(1))?;\n".to_owned(),
        "    11 |     Ok(())\n".to_owned(),
        "    12 | }\n".to_owned(),
        "  narration sites: 1\n".to_owned(),
        "    line 9 |     narrate(&format!(\"Adding: {}\", text.len()))?;\n".to_owned(),
        "entry point 1:\n".to_owned(),
        format!("  template: {TEMPLATE}\n"),
        format!("  query: {QUERY}\n"),
        format!("  root function: {ROOT}\n"),
        "  parameter 1:\n".to_owned(),
        format!("    description: {MORNING}\n"),
        "    format example: 24\n".to_owned(),
        "    valid range: a non-negative whole number\n".to_owned(),
        "    contract: kind integer, shape scalar, min 0, max none\n".to_owned(),
        "  parameter 2:\n".to_owned(),
        format!("    description: {FRACTION}\n"),
        "    format example: 0.5\n".to_owned(),
        "    valid range: a non-negative number\n".to_owned(),
        "    contract: kind number, shape scalar, min 0, max 10\n".to_owned(),
        "  conditions: 1\n".to_owned(),
        "    condition 1: at_most({{2}}, {{1}})\n".to_owned(),
        "  other conditions: yes\n".to_owned(),
        "  answer contract: kind number, shape scalar, min 0, max none\n".to_owned(),
        "  answer output: total apples picked\n".to_owned(),
        "  tests: 2\n".to_owned(),
        "    test 1: [24,0.5]\n".to_owned(),
        "    test 2: [30,2]\n".to_owned(),
        "entry point 2:\n".to_owned(),
        format!("  template: {TEMPLATE_2}\n"),
        format!("  query: {QUERY_2}\n"),
        format!("  root function: {ROOT}\n"),
        "  parameter 1:\n".to_owned(),
        format!("    description: {MORNING}\n"),
        "    format example: 24\n".to_owned(),
        "    valid range: a non-negative whole number\n".to_owned(),
        "    contract: kind integer, shape scalar, min 0, max none\n".to_owned(),
        "  parameter 2:\n".to_owned(),
        format!("    description: {FRACTION}\n"),
        "    format example: 0.5\n".to_owned(),
        "    valid range: a non-negative number\n".to_owned(),
        "    contract: kind number, shape scalar, min 0, max 10\n".to_owned(),
        "  conditions: 1\n".to_owned(),
        "    condition 1: at_most({{2}}, {{1}})\n".to_owned(),
        "  other conditions: yes\n".to_owned(),
        "  answer contract: kind number, shape scalar, min 0, max none\n".to_owned(),
        "  answer output: total apples picked\n".to_owned(),
        "  tests: 1\n".to_owned(),
        "    test 1: [10,2]\n".to_owned(),
        "provenance:\n".to_owned(),
        "  source model: unknown\n  source fallbacks: none\n".to_owned(),
        "  builder model: claude-opus-4-1\n".to_owned(),
        "  builder fallbacks: claude-sonnet-4-5, b-2\n".to_owned(),
        "  judge model: judge-model\n  judge fallbacks: none\n".to_owned(),
        "  target model: target-model\n  target fallbacks: none\n".to_owned(),
        format!("  embedder profile: {PROFILE}\n"),
        "  embedder dim: 768\n".to_owned(),
        "  primitives: yes\n".to_owned(),
    ]
    .concat();
    assert_eq!(out, expected);
}

/// A6: every output line is a section header at column 0 or starts with the indent of its
/// level; no stored byte starts a line (the label-like source line stays under its prefix).
#[test]
fn a3_no_stored_text_starts_an_output_line() {
    let s = Store::new();
    s.write(&manifest());
    let out = s.shown();
    let headers = [
        "cache store: ",
        "functions: ",
        "entry points: ",
        "provenance:",
    ];
    for line in out.lines() {
        let top = headers.iter().any(|h| line.starts_with(h))
            || line.starts_with("function ")
            || line.starts_with("entry point ");
        assert!(top || line.starts_with("  "), "{line:?}");
    }
    assert!(
        !out.lines()
            .any(|l| l.starts_with("entry point 1:") && l.len() > 14)
    );
    assert_eq!(out.lines().filter(|l| *l == "entry point 1:").count(), 1);
    assert!(out.contains("    7 | entry point 1:\n"));
    assert!(out.contains("    8 |   template: forged\";\\u{d}\n"));
}

/// The characters D46 g escapes, and their escapes.
const NASTY: &str = "a\nb\u{85}c\u{202e}d\u{200b}e\\f\u{7f}g";
const NASTY_OUT: &str = "a\\u{a}b\\u{85}c\\u{202e}d\\u{200b}e\\\\f\\u{7f}g";

/// A3: every printed field of a function and an entry escapes a newline, a C1 control, a bidi
/// override, a zero-width space, DEL and the backslash, whole (no cut at 256 bytes); a source
/// is split on `\n` only, each line escaped.
#[test]
fn a3_every_field_is_escaped_and_never_cut() {
    let long = "x".repeat(1000);
    let f = StoredFunction {
        description: format!("{NASTY}{long}"),
        source: format!("{NASTY}\n{NASTY}\r\n"),
        inputs: vec![NASTY.to_owned()],
        outputs: vec![NASTY.to_owned()],
        component: "c.wasm".to_owned(),
        digest: NASTY.to_owned(),
        narration_sites: vec![2],
    };
    let mut out = Vec::new();
    print_function(&mut out, 1, &f).unwrap();
    let out = String::from_utf8(out).unwrap();
    let nasty_line = "a\nb\u{85}c\u{202e}d\u{200b}e\\f\u{7f}g";
    let first = escape_untrusted(nasty_line.split('\n').next().unwrap());
    let rest = escape_untrusted(nasty_line.split_once('\n').unwrap().1);
    let expected = [
        "function 1:\n".to_owned(),
        format!("  description: {NASTY_OUT}{long}\n"),
        format!("  input 1: {NASTY_OUT}\n"),
        format!("  output 1: {NASTY_OUT}\n"),
        format!("  component digest (recorded, not read): {NASTY_OUT}\n"),
        "  source: 4 lines\n".to_owned(),
        format!("    1 | {first}\n"),
        format!("    2 | {rest}\n"),
        format!("    3 | {first}\n"),
        format!("    4 | {rest}\\u{{d}}\n"),
        "  narration sites: 1\n".to_owned(),
        format!("    line 2 | {rest}\n"),
    ]
    .concat();
    assert_eq!(out, expected);

    let text = json!(NASTY);
    let e = StoredEntry {
        template: NASTY.to_owned(),
        query: NASTY.to_owned(),
        root: NASTY.to_owned(),
        // `ParameterSpec` is `#[non_exhaustive]`: made as the manifest holds it.
        parameters: vec![
            serde_json::from_value::<ParameterSpec>(json!({
                "description": NASTY, "format_example": NASTY, "valid_range": NASTY
            }))
            .unwrap(),
        ],
        contracts: Contracts {
            parameters: vec![Contract {
                kind: Kind::Text,
                shape: Shape::List,
                min: None,
                max: None,
            }],
            answer: Contract {
                kind: Kind::Integer,
                shape: Shape::Scalar,
                min: Some((-3).into()),
                max: Some(7.into()),
            },
            conditions: vec![
                Condition {
                    relation: Relation::IntegralProduct,
                    first: 1,
                    second: 1,
                },
                Condition {
                    relation: Relation::IntegralQuotient,
                    first: 1,
                    second: 1,
                },
            ],
            other_conditions: false,
        },
        answer_output: None,
        tested: vec![vec![json!([text, "\u{1}"])]],
    };
    let mut out = Vec::new();
    print_entry(&mut out, 3, &e).unwrap();
    let out = String::from_utf8(out).unwrap();
    // serde_json writes `\n` and U+0001 as JSON escapes, whose backslashes are escaped again;
    // the rest are escaped by the D46 g rule.
    let json_text = r#"[["a\\nb\u{85}c\u{202e}d\u{200b}e\\\\f\u{7f}g","\\u0001"]]"#;
    let expected = [
        "entry point 3:\n".to_owned(),
        format!("  template: {NASTY_OUT}\n"),
        format!("  query: {NASTY_OUT}\n"),
        format!("  root function: {NASTY_OUT}\n"),
        "  parameter 1:\n".to_owned(),
        format!("    description: {NASTY_OUT}\n"),
        format!("    format example: {NASTY_OUT}\n"),
        format!("    valid range: {NASTY_OUT}\n"),
        "    contract: kind text, shape list, min none, max none\n".to_owned(),
        "  conditions: 2\n".to_owned(),
        "    condition 1: integral_product({{1}}, {{1}})\n".to_owned(),
        "    condition 2: integral_quotient({{1}}, {{1}})\n".to_owned(),
        "  other conditions: no\n".to_owned(),
        "  answer contract: kind integer, shape scalar, min -3, max 7\n".to_owned(),
        "  answer output: none\n".to_owned(),
        "  tests: 1\n".to_owned(),
        format!("    test 1: {json_text}\n"),
    ]
    .concat();
    assert_eq!(out, expected);
}

/// A1 narration: a store's listed sites are the check's (the comment and the string in the
/// helper are not listed; the golden test pins the lines).
#[test]
fn a1_listed_sites_are_the_checks() {
    let config = BuilderConfig::default();
    assert_eq!(counted_sites(HELPER_RS, &config).unwrap().unwrap(), vec![9]);
    assert_eq!(
        counted_sites(ROOT_RS, &config).unwrap().unwrap(),
        vec![20, 22]
    );
}

/// A2/A4: a flipped manifest byte, a v2 header, a group-writable store, a symlinked store
/// directory, a missing store and a malformed manifest are refused with one escaped line and
/// nothing on stdout; a store whose components are all missing shows (none is read).
#[test]
fn a2_refusals_print_nothing() {
    let s = Store::new();
    s.write(&manifest());
    assert!(!s.dir.join(component_file_name(ROOT_RS)).exists());
    s.shown();
    let signed = std::fs::read(s.dir.join(MANIFEST_FILE)).unwrap();

    let mut flipped = signed.clone();
    let at = flipped.len() - 2;
    flipped[at] ^= 1;
    s.write_raw(&flipped);
    assert_eq!(
        s.refused(&s.dir),
        "cache store: the manifest's signature does not verify with this user's key"
    );

    let mut v2 = manifest();
    v2["version"] = json!(2);
    s.write(&v2);
    let e = s.refused(&s.dir);
    assert!(e.ends_with("rebuild the cache"), "{e}");

    let mut malformed = manifest();
    malformed["functions"][0]["extra"] = json!(1);
    s.write(&malformed);
    assert!(
        s.refused(&s.dir)
            .starts_with("cache store: invalid manifest")
    );

    s.write_raw(&signed);
    std::fs::set_permissions(&s.dir, std::fs::Permissions::from_mode(0o770)).unwrap();
    assert!(s.refused(&s.dir).ends_with(": group or world writable"));
    std::fs::set_permissions(&s.dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    let link = s.dir.with_file_name("link");
    std::os::unix::fs::symlink(&s.dir, &link).unwrap();
    assert!(s.refused(&link).ends_with(": a symlink"));

    let odd = s.dir.with_file_name("gone\u{1b}[2J");
    let e = s.refused(&odd);
    assert!(e.contains("gone\\u{1b}[2J"), "{e}");
    assert!(!e.contains('\u{1b}'), "{e}");

    // The key step's own failure is reported as itself.
    let mut out = Vec::new();
    let r = run_with_key(&s.dir, &|| Err("store key: no".to_owned()), &mut out);
    assert_eq!(r, Err("store key: no".to_owned()));
    assert_eq!(out, Vec::<u8>::new());

    s.write_raw(&signed);
    s.shown();
}

/// A2: a content refusal `load` makes is `show`'s too, with the same text, escaped: an entry
/// failing the entry checks, a duplicate description, a source the narration check refuses.
#[test]
fn a2_content_refusals_match_the_loader() {
    let s = Store::new();
    let mut bad = manifest();
    bad["entry_points"][0]["tested"] = json!([]);
    s.write(&bad);
    let e = s.refused(&s.dir);
    assert!(e.contains("there are 0 tested tuples, not 1 to"), "{e}");

    let mut dup = manifest();
    dup["functions"][1]["description"] = json!(ROOT);
    s.write(&dup);
    let e = s.refused(&s.dir);
    assert!(e.starts_with("cache store: the description "), "{e}");
    assert!(e.ends_with(" is listed twice"), "{e}");

    let silent = "pub fn run() -> Result<(), String> {\n    Ok(())\n}\n";
    let mut quiet = manifest();
    quiet["functions"][1]["source"] = json!(silent);
    quiet["functions"][1]["component"] = json!(component_file_name(silent));
    s.write(&quiet);
    let e = s.refused(&s.dir);
    assert!(
        e.contains("the narration check failed: no narrate call"),
        "{e}"
    );
    // The description's newline, C1 control and bidi override are escaped in the error.
    assert!(e.contains("\\u{202e}"), "{e}");
    assert!(!e.contains('\u{202e}') && !e.contains('\n'), "{e}");
}

/// Bounds: a source at `max_narration_source_bytes` prints in full; one byte over is refused
/// as at load.
#[test]
fn a2_a_source_at_the_cap_prints_in_full_and_one_over_is_refused() {
    let cap = BuilderConfig::default().max_narration_source_bytes;
    let pad = cap - HELPER_RS.len() - "\n//".len();
    let at_cap = format!("{HELPER_RS}//{}\n", "y".repeat(pad));
    assert_eq!(at_cap.len(), cap);
    let s = Store::new();
    let mut m = manifest();
    m["functions"][1]["source"] = json!(at_cap);
    m["functions"][1]["component"] = json!(component_file_name(&at_cap));
    s.write(&m);
    let out = s.shown();
    assert!(out.contains(&format!("    13 | //{}\n", "y".repeat(pad))));
    let over = format!("{at_cap} ");
    m["functions"][1]["source"] = json!(over);
    m["functions"][1]["component"] = json!(component_file_name(&over));
    s.write(&m);
    let e = s.refused(&s.dir);
    assert!(
        e.ends_with("the source gate rejected it (1 problems)"),
        "{e}"
    );
    // That one problem is the size (round-1 triage #11), not some other gate rule.
    let refused = CacheStore::new(&s.dir, s.key.clone())
        .inspect(&SourceGate::default(), &BuilderConfig::default())
        .unwrap_err();
    let arc_build::StoreError::SourceRejected { errors, .. } = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].construct, "source size");
    let size = format!("the file is {} bytes; the limit is {cap}", over.len());
    assert!(errors[0].reason.starts_with(&size), "{}", errors[0].reason);
}

/// A4: a closed stdout is ignored (no error, exit 0).
#[test]
#[allow(
    clippy::items_after_statements,
    reason = "the writers sit next to their use"
)]
fn a4_a_closed_stdout_is_ignored() {
    struct Closed;
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }
    let s = Store::new();
    s.write(&manifest());
    let key = s.key.clone();
    let k = key.clone();
    let r = run_with_key(&s.dir, &move || Ok(k.clone()), &mut Closed);
    assert_eq!(r, Ok(()));
    // Any other write error (a full disk) is an error: a partial listing never exits 0.
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("no space left"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let r = run_with_key(&s.dir, &move || Ok(key.clone()), &mut Full);
    assert_eq!(
        r,
        Err("writing the listing failed: no space left".to_owned())
    );
}

/// A6: the help documents every label of the listing.
#[test]
fn a6_the_help_names_every_label() {
    let s = Store::new();
    s.write(&manifest());
    let out = s.shown();
    for line in out.lines() {
        let label = line.trim_start().split([':', '|']).next().unwrap();
        let label = label.trim_end_matches(|c: char| c.is_ascii_digit() || c == ' ');
        let generic = label
            .replace("source model", "ROLE model")
            .replace("builder model", "ROLE model")
            .replace("judge model", "ROLE model")
            .replace("target model", "ROLE model")
            .replace("source fallbacks", "ROLE fallbacks")
            .replace("builder fallbacks", "ROLE fallbacks")
            .replace("judge fallbacks", "ROLE fallbacks")
            .replace("target fallbacks", "ROLE fallbacks");
        if generic.is_empty() {
            continue;
        }
        assert!(SHOW_HELP.contains(&generic), "{generic:?} not in the help");
    }
    assert!(SHOW_HELP.contains("per-function tests are not stored"));
}

/// The listing's lines from `function {k}:` up to the next column-0 line (exclusive).
fn function_block(out: &str, k: usize) -> String {
    let start = out.find(&format!("function {k}:\n")).unwrap();
    let rest = &out[start..];
    let end = rest
        .match_indices('\n')
        .map(|(i, _)| i + 1)
        .find(|&i| i == rest.len() || !rest[i..].starts_with(' '))
        .unwrap();
    rest[..end].to_owned()
}

/// Two sites on one line list that line once (round-1 triage #9), and a site whose path is
/// split over lines is listed at its `narrate` line (#10).
#[test]
fn a1_site_lines_are_deduplicated_and_a_split_path_is_at_its_narrate_line() {
    let src = "use arc_guest::narrate;

pub fn run() -> Result<(), String> {
    narrate(\"a\")?; narrate(\"b\")?;
    arc_guest
        ::narrate(\"c\")?;
    Ok(())
}
";
    let config = BuilderConfig::default();
    assert_eq!(counted_sites(src, &config).unwrap().unwrap(), vec![4, 4, 6]);
    let s = Store::new();
    let mut m = manifest();
    m["functions"][1]["source"] = json!(src);
    m["functions"][1]["component"] = json!(component_file_name(src));
    s.write(&m);
    let block = function_block(&s.shown(), 2);
    let sites = block.split_once("  narration sites: ").unwrap().1;
    assert_eq!(
        sites,
        "2\n    line 4 |     narrate(\"a\")?; narrate(\"b\")?;\n    \
         line 6 |         ::narrate(\"c\")?;\n"
    );
}

/// Two functions sharing one source (D41 c aliases, one component) are both listed in full,
/// each with the shared source's sites (round-1 triage #11). The alias is of the root and
/// comes after the helper, so taking the preceding function's sites (line 9) would show.
/// The alias has its own input and output descriptions, so printing the root's signature for
/// it would show too (Codex round-2 minor 1).
#[test]
fn a1_functions_sharing_a_source_list_the_same_sites() {
    let s = Store::new();
    let mut m = manifest();
    let mut alias = m["functions"][0].clone();
    alias["description"] = json!("an alias of the root");
    alias["inputs"] = json!(["apples in the alias morning", "the alias fraction"]);
    alias["outputs"] = json!(["the alias total"]);
    m["functions"].as_array_mut().unwrap().push(alias);
    s.write(&m);
    let out = s.shown();
    assert!(out.contains("\nfunctions: 3\n"), "{out}");
    let root = function_block(&out, 1);
    let alias = function_block(&out, 3);
    assert!(
        alias.starts_with(
            "function 3:\n  description: an alias of the root\n  \
             input 1: apples in the alias morning\n  input 2: the alias fraction\n  \
             output 1: the alias total\n  component digest (recorded, not read): "
        ),
        "{alias}"
    );
    // From the digest on: the shared component's digest, source and sites.
    let body = |b: &str| {
        let i = b.find("  component digest (recorded, not read): ").unwrap();
        b[i..].to_owned()
    };
    assert_eq!(body(&alias), body(&root));
    let sites = alias.split_once("  narration sites: ").unwrap().1;
    assert_eq!(
        sites,
        "2\n    line 20 |     narrate(&format!(\"In the afternoon she picks {afternoon} \
         apples.\"))?;\n    line 22 |     narrate(&format!(\"In total she picks {total} \
         apples.\"))?;\n"
    );
}

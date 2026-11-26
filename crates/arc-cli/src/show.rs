//! `arc show --store DIR` (M5/10a, D69 a): prints a saved cache (paper §2.2.1's function
//! registry and entry points, plus the D67 b provenance) without running anything.
//!
//! The store is read by [`CacheStore::inspect`]: `load`'s directory, cap, MAC-before-parse,
//! header, schema, provenance, source and entry checks, with the configuration `arc build`
//! uses, and nothing after them (no component read, compile or embedding). Every check,
//! including the narration site listing, runs before the first output line, so a failure
//! prints nothing on stdout. Every string from the store is escaped with D46 g's character
//! rule ([`escape_untrusted`]) and never cut; a source is split on `\n` only and each line is
//! printed under a fixed prefix, so no stored byte can start an output line.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use arc_build::narration::counted_sites;
use arc_build::store::{StoredCache, StoredEntry, StoredFunction};
use arc_build::{BuilderConfig, CacheStore, Contract, Provenance, StoreKey};
use arc_host::SourceGate;
use arc_llm::Role;
use arc_llm::escape::escape_untrusted;

use crate::args::ShowArgs;

/// `arc show --help`: the output format (D69 a).
pub(crate) const SHOW_HELP: &str = "\
arc show: print a saved reasoning cache (paper §2.2.1 registries) without running it

usage: arc show --store DIR

  --store DIR  the cache directory `arc build` saved (it printed `store: DIR`)

The store is checked as the loader checks it: the directory (owned by you, not group or world
writable, not a symlink), the manifest cap, the signature with your store key before anything
is parsed, version 3 (another is refused: rebuild the cache), the schema, the provenance, every
source (the source gate and the narration check) and every entry point. Nothing is compiled,
run or embedded and the component files are not read: a component digest is printed as the
manifest records it. Any refusal prints one `arc show: ...` line on stderr and nothing on
stdout.

Output, in this order. A line is `LABEL: VALUE`, or a section header `LABEL:` alone; the
indent says what it belongs to: 0 spaces a section, 2 a field of it, 4 an item of a field.
  cache store: DIR
  functions: N                         then N function sections
  entry points: M                      then M entry point sections
  function K:                          K from 1, in registration order
    description: TEXT
    input I: TEXT                      one per input, in order
    output O: TEXT                     one per output, in order
    component digest (recorded, not read): HEX
    source: L lines
      N | TEXT                         every source line, N from 1
    narration sites: S                 source lines holding a narrate call the narration
      line N | TEXT                    check counted (reachable from run, not narrate(\"\"))
  entry point K:                       K from 1, in registration order
    template: TEXT
    query: TEXT
    root function: TEXT
    parameter P:                       one per slot {{P}}
      description: TEXT
      format example: TEXT
      valid range: TEXT
      contract: kind KIND, shape SHAPE, min BOUND, max BOUND
    conditions: C
      condition I: RELATION({{A}}, {{B}})
    other conditions: yes|no
    answer contract: kind KIND, shape SHAPE, min BOUND, max BOUND
    answer output: TEXT                or `answer output: none`
    tests: T                           the value tuples the root was tested on at build
      test I: JSON                     (entry level; per-function tests are not stored)
  provenance:
    ROLE model: ID                     ROLE: source, builder, judge, target
    ROLE fallbacks: ID, ID             or `none`
    embedder profile: HEX
    embedder dim: N
    primitives: yes|no

Every text from the store is printed whole, with control and format characters (bidi,
zero-width, line breaks) and the backslash escaped as \\u{..} and \\\\. A BOUND is a JSON number
or `none`; a JSON value is compact JSON, escaped the same way.

Exit status: 0 on success (also when the reader closes stdout early), 1 when the store cannot
be read or is refused or the listing cannot be written (a full disk), 2 on a usage error.
";

/// Runs `arc show` with the user's store key: the help, or the cache in the store printed to
/// stdout. The error is one escaped line for stderr (without the `arc show: ` prefix).
pub(crate) fn run(args: &ShowArgs) -> Result<(), String> {
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    match args {
        ShowArgs::Help => write_output(&mut out, |out| out.write_all(SHOW_HELP.as_bytes())),
        ShowArgs::Store(dir) => run_with_key(dir, &user_key, &mut out),
    }
}

/// The per-user store key (`StoreKey::user`, which creates it if missing, D45 c).
fn user_key() -> Result<StoreKey, String> {
    StoreKey::user().map_err(|e| format!("store key: {}", escape_untrusted(&e.to_string())))
}

/// [`run`] for `--store dir` with the key step injected (tests use a key in a temp
/// directory, never the user's) and the output given.
pub(crate) fn run_with_key(
    dir: &Path,
    key: &dyn Fn() -> Result<StoreKey, String>,
    out: &mut dyn Write,
) -> Result<(), String> {
    let key = key()?;
    let config = BuilderConfig::default();
    let cache = CacheStore::new(dir, key)
        .inspect(&SourceGate::default(), &config)
        .map_err(|e| escape_untrusted(&e.to_string()))?;
    // Once per distinct source: aliases share a source (D41 c), as `inspect` checks it once.
    let mut by_source: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut sites = Vec::with_capacity(cache.functions.len());
    for f in &cache.functions {
        if let Some(lines) = by_source.get(f.source.as_str()) {
            sites.push(lines.clone());
            continue;
        }
        let lines = counted_sites(&f.source, &config)
            .map_err(|e| escape_untrusted(&e.to_string()))?
            .map_err(|problems| {
                // Not reached: `inspect` ran the same check on every source.
                let what = escape_untrusted(&f.description);
                let why = escape_untrusted(&problems.join("; "));
                format!("\"{what}\": the narration check failed: {why}")
            })?;
        by_source.insert(&f.source, lines.clone());
        sites.push(lines);
    }
    write_output(out, |out| print_cache(out, dir, &cache, &sites))
}

/// Runs `write` and flushes. A closed stdout (`BrokenPipe`, `arc show … | head`) is ignored,
/// as `arc build` does: there is nobody left to tell. Any other write error (a full disk) is
/// an error, so a partial listing never exits 0.
fn write_output<W: Write + ?Sized>(
    out: &mut W,
    write: impl FnOnce(&mut W) -> std::io::Result<()>,
) -> Result<(), String> {
    match write(out).and_then(|()| out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(format!(
            "writing the listing failed: {}",
            escape_untrusted(&e.to_string())
        )),
        _ => Ok(()),
    }
}

/// The whole listing (A1, A6), written line by line.
fn print_cache(
    out: &mut (impl Write + ?Sized),
    dir: &Path,
    cache: &StoredCache,
    sites: &[Vec<usize>],
) -> std::io::Result<()> {
    let dir = escape_untrusted(&dir.display().to_string());
    writeln!(out, "cache store: {dir}")?;
    writeln!(out, "functions: {}", cache.functions.len())?;
    writeln!(out, "entry points: {}", cache.entry_points.len())?;
    for (k, (f, lines)) in cache.functions.iter().zip(sites).enumerate() {
        print_function(out, k + 1, f, lines)?;
    }
    for (k, e) in cache.entry_points.iter().enumerate() {
        print_entry(out, k + 1, e)?;
    }
    print_provenance(out, &cache.provenance)
}

/// One function: description, signature, recorded digest, source, narration sites.
fn print_function(
    out: &mut (impl Write + ?Sized),
    k: usize,
    f: &StoredFunction,
    sites: &[usize],
) -> std::io::Result<()> {
    let e = escape_untrusted;
    writeln!(out, "function {k}:")?;
    writeln!(out, "  description: {}", e(&f.description))?;
    for (i, input) in f.inputs.iter().enumerate() {
        writeln!(out, "  input {}: {}", i + 1, e(input))?;
    }
    for (i, output) in f.outputs.iter().enumerate() {
        writeln!(out, "  output {}: {}", i + 1, e(output))?;
    }
    writeln!(
        out,
        "  component digest (recorded, not read): {}",
        e(&f.digest)
    )?;
    let lines: Vec<&str> = f.source.split_terminator('\n').collect();
    writeln!(out, "  source: {} lines", lines.len())?;
    for (i, line) in lines.iter().enumerate() {
        writeln!(out, "    {} | {}", i + 1, e(line))?;
    }
    let mut site_lines = sites.to_vec();
    site_lines.dedup();
    writeln!(out, "  narration sites: {}", site_lines.len())?;
    for n in site_lines {
        let text = n
            .checked_sub(1)
            .and_then(|i| lines.get(i))
            .map_or("", |l| l);
        writeln!(out, "    line {n} | {}", e(text))?;
    }
    Ok(())
}

/// One entry point: keys, root, parameters, contracts, answer, tested tuples.
fn print_entry(out: &mut (impl Write + ?Sized), k: usize, en: &StoredEntry) -> std::io::Result<()> {
    let e = escape_untrusted;
    writeln!(out, "entry point {k}:")?;
    writeln!(out, "  template: {}", e(&en.template))?;
    writeln!(out, "  query: {}", e(&en.query))?;
    writeln!(out, "  root function: {}", e(&en.root))?;
    for (i, p) in en.parameters.iter().enumerate() {
        writeln!(out, "  parameter {}:", i + 1)?;
        writeln!(out, "    description: {}", e(&p.description))?;
        writeln!(out, "    format example: {}", e(&p.format_example))?;
        writeln!(out, "    valid range: {}", e(&p.valid_range))?;
        if let Some(c) = en.contracts.parameters.get(i) {
            writeln!(out, "    contract: {}", contract(c))?;
        }
    }
    let conditions = &en.contracts.conditions;
    writeln!(out, "  conditions: {}", conditions.len())?;
    for (i, c) in conditions.iter().enumerate() {
        let (name, a, b) = (c.relation.name(), c.first, c.second);
        writeln!(
            out,
            "    condition {}: {name}({{{{{a}}}}}, {{{{{b}}}}})",
            i + 1
        )?;
    }
    writeln!(
        out,
        "  other conditions: {}",
        yes_no(en.contracts.other_conditions)
    )?;
    writeln!(out, "  answer contract: {}", contract(&en.contracts.answer))?;
    let answer = en.answer_output.as_deref().map_or("none".to_owned(), e);
    writeln!(out, "  answer output: {answer}")?;
    writeln!(out, "  tests: {}", en.tested.len())?;
    for (i, tuple) in en.tested.iter().enumerate() {
        writeln!(out, "    test {}: {}", i + 1, json_tuple(tuple))?;
    }
    Ok(())
}

/// Each role's model and fallbacks, the embedder, the primitives flag.
fn print_provenance(out: &mut (impl Write + ?Sized), p: &Provenance) -> std::io::Result<()> {
    let e = escape_untrusted;
    writeln!(out, "provenance:")?;
    for (name, role) in [
        ("source", Role::Source),
        ("builder", Role::Builder),
        ("judge", Role::Judge),
        ("target", Role::Target),
    ] {
        // Every role here is recorded (`None` is only the generator's).
        let (model, fallbacks) = p.model(role).unwrap_or(("none", &[]));
        writeln!(out, "  {name} model: {}", e(model))?;
        let fallbacks = if fallbacks.is_empty() {
            "none".to_owned()
        } else {
            e(&fallbacks.join(", "))
        };
        writeln!(out, "  {name} fallbacks: {fallbacks}")?;
    }
    let embedder = p.embedder();
    writeln!(out, "  embedder profile: {}", e(embedder.profile()))?;
    writeln!(out, "  embedder dim: {}", embedder.dim())?;
    writeln!(out, "  primitives: {}", yes_no(p.primitives()))
}

/// `kind K, shape S, min B, max B` (a bound as compact JSON, escaped, or `none`).
fn contract(c: &Contract) -> String {
    let (min, max) = (bound(c.min.as_ref()), bound(c.max.as_ref()));
    let (kind, shape) = (c.kind.name(), c.shape.name());
    format!("kind {kind}, shape {shape}, min {min}, max {max}")
}

/// A bound as compact JSON (a JSON number's `Display`), escaped, or `none`.
fn bound(b: Option<&impl ToString>) -> String {
    b.map_or_else(|| "none".to_owned(), |n| escape_untrusted(&n.to_string()))
}

/// A tuple of JSON values as one compact JSON array (each value's `Display` is its compact
/// JSON), escaped.
fn json_tuple<T: ToString>(tuple: &[T]) -> String {
    let items: Vec<String> = tuple.iter().map(ToString::to_string).collect();
    escape_untrusted(&format!("[{}]", items.join(",")))
}

fn yes_no(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

#[cfg(test)]
mod tests;

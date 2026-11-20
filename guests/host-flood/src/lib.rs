//! Test fixture: loops on one host import until the host refuses a call, then narrates how many
//! calls it accepted and how the last one was refused (D29 per-invocation host caps).
//!
//! The payload entry "the flood mode" picks the loop:
//! - `load`: `load("x")` (one embedder call each);
//! - `parse`: overwrite one description with a 1 MiB JSON string (parse work, no new entry);
//! - `entries`: store small values under distinct descriptions;
//! - `bytes`: overwrite one description with a 1 MiB value 8 times (must all be accepted),
//!   then store 1 MiB values under distinct descriptions.
//!
//! It reports through `narrate`, which neither embeds nor parses.

/// The `host-error` case name, as the WIT spells it.
fn kind(e: &arc_guest::HostError) -> &'static str {
    match e {
        arc_guest::HostError::Limit(_) => "limit",
        arc_guest::HostError::InvalidJson(_) => "invalid-json",
        _ => "other",
    }
}

/// Calls `f(i)` for `i = 0, 1, …` until it fails (or a million calls), and returns how many
/// calls succeeded and the failure kind.
fn flood(mut f: impl FnMut(u64) -> Result<(), arc_guest::HostError>) -> (u64, &'static str) {
    let mut accepted = 0;
    while accepted < 1_000_000 {
        if let Err(e) = f(accepted) {
            return (accepted, kind(&e));
        }
        accepted += 1;
    }
    (accepted, "never refused")
}

fn report(what: &str, (accepted, refusal): (u64, &str)) -> Result<(), String> {
    arc_guest::narrate(&format!("{what}: {accepted} then {refusal}")).map_err(|e| e.to_string())
}

/// The semantic function.
pub fn run() -> Result<(), String> {
    let mode = arc_guest::load("the flood mode")
        .map_err(|e| e.to_string())?
        .ok_or("no flood mode")?
        .value;
    let mib = format!("\"{}\"", "x".repeat(1024 * 1024 - 2));
    use arc_guest::host::{load, store};
    match mode.as_str() {
        Some("load") => report("load", flood(|_| load("x").map(|_| ()))),
        Some("parse") => report("parse", flood(|_| store("one value", &mib))),
        Some("entries") => report("entries", flood(|i| store(&format!("entry {i}"), "1"))),
        Some("bytes") => {
            report(
                "overwrite",
                flood(|i| {
                    if i == 8 {
                        return Err(arc_guest::HostError::Unsupported(String::new()));
                    }
                    store("big", &mib)
                }),
            )?;
            report("distinct", flood(|i| store(&format!("d{i}"), &mib)))
        }
        _ => Err("unknown flood mode".into()),
    }
}

arc_guest::export_function!(run);

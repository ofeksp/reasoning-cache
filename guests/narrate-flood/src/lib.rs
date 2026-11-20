//! Test fixture: narrates one line over the text limit, then short lines until the host
//! refuses one, and stores what happened (D29).

use arc_guest::Value;

/// The `host-error` case name, as the WIT spells it.
fn kind(e: &arc_guest::Error) -> &'static str {
    match e {
        arc_guest::Error::Host(arc_guest::HostError::InvalidJson(_)) => "invalid-json",
        arc_guest::Error::Host(arc_guest::HostError::Limit(_)) => "limit",
        arc_guest::Error::Host(_) => "other-host-error",
        _ => "other",
    }
}

/// The semantic function.
pub fn run() -> Result<(), String> {
    let long = "y".repeat(70 * 1024);
    let long_result = match arc_guest::narrate(&long) {
        Ok(()) => "accepted",
        Err(e) => kind(&e),
    };
    let mut accepted: u64 = 0;
    let stop = loop {
        if accepted == 1_000_000 {
            break "never refused";
        }
        match arc_guest::narrate(&format!("line {accepted}")) {
            Ok(()) => accepted += 1,
            Err(e) => break kind(&e),
        }
    };
    let store = |d: &str, v: Value| arc_guest::store(d, &v).map_err(|e| e.to_string());
    store("the long line result", Value::from(long_result))?;
    store("the number of accepted lines", Value::from(accepted))?;
    store("the refusal", Value::from(stop))
}

arc_guest::export_function!(run);

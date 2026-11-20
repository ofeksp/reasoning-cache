//! Test fixture: stores JSON nested 200 deep, then a value over 1 MiB, and narrates the
//! `host-error` kind of each (D26, D29). It then stores one small value, so the host can show
//! the guest kept running.

/// The `host-error` case name, as the WIT spells it.
fn kind(e: &arc_guest::Error) -> &'static str {
    match e {
        arc_guest::Error::Host(arc_guest::HostError::InvalidJson(_)) => "invalid-json",
        arc_guest::Error::Host(arc_guest::HostError::Limit(_)) => "limit",
        arc_guest::Error::Host(_) => "other-host-error",
        _ => "other",
    }
}

fn attempt(description: &str, json: &str) -> Result<(), String> {
    let text = match arc_guest::host::store(description, json) {
        Ok(()) => "accepted",
        Err(e) => kind(&arc_guest::Error::Host(e)),
    };
    arc_guest::narrate(&format!("{description}: {text}")).map_err(|e| e.to_string())
}

/// The semantic function.
pub fn run() -> Result<(), String> {
    let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
    attempt("deep", &deep)?;
    let big = format!("\"{}\"", "x".repeat(2 * 1024 * 1024));
    attempt("big", &big)?;
    arc_guest::store("still running", &arc_guest::Value::from(true)).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

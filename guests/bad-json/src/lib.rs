//! Test fixture: stores invalid JSON and narrates the `host-error` it gets back (D26).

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
    // Raw host call: the SDK's `store` only sends valid JSON.
    let result = arc_guest::host::store("a broken value", "{\"bad_json_marker_5c1e\": [");
    let text = match result {
        Ok(()) => "accepted".to_owned(),
        Err(e) => {
            let e = arc_guest::Error::Host(e);
            format!("{}: {e}", kind(&e))
        }
    };
    arc_guest::narrate(&text).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

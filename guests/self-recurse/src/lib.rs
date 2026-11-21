//! Test fixture (recursion bomb, D29 `max_call_depth`): calls `do("recurse into myself", {})`,
//! which the test registers as this very function. The innermost call gets `limit`, narrates it
//! and returns `Ok`; every outer call stores how deep it is below the limit.

use arc_guest::{HostError, Value};

/// The semantic function.
pub fn run() -> Result<(), String> {
    match arc_guest::host::do_("recurse into myself", "{}") {
        Ok(outputs) => {
            let below = match outputs
                .get("levels below")
                .map_err(|e| arc_guest::Error::Host(e).to_string())?
            {
                Some(text) => text.parse::<Value>().map_err(|e| e.to_string())?,
                None => Value::from(0),
            };
            let below = below.as_i64().ok_or("levels below is not an integer")? + 1;
            arc_guest::store("levels below", &Value::from(below)).map_err(|e| e.to_string())
        }
        Err(HostError::Limit(_)) => arc_guest::narrate("refused: limit").map_err(|e| e.to_string()),
        Err(e) => Err(arc_guest::Error::Host(e).to_string()),
    }
}

arc_guest::export_function!(run);

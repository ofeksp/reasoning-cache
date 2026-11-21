//! Test fixture (D31): calls `do("fail on purpose", {})`, whose callee returns `Err`; it gets
//! `callee-failed`, stores the length of the message and recovers.

use arc_guest::{HostError, Value};

/// The semantic function.
pub fn run() -> Result<(), String> {
    match arc_guest::host::do_("fail on purpose", "{}") {
        Err(HostError::CalleeFailed(msg)) => {
            let prefix: String = msg.chars().take(14).collect();
            arc_guest::store("the callee failure", &Value::from(prefix))
                .map_err(|e| e.to_string())?;
            arc_guest::store("the callee failure length", &Value::from(msg.len()))
                .map_err(|e| e.to_string())
        }
        Ok(_) => Err("the callee unexpectedly succeeded".into()),
        Err(e) => Err(arc_guest::Error::Host(e).to_string()),
    }
}

arc_guest::export_function!(run);

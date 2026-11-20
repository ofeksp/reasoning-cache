//! Test fixture (D31): stores a value, then calls `do("spin forever", {})`, whose callee traps;
//! the trap must abort the whole invocation, so nothing after the call runs.

use arc_guest::Value;

/// The semantic function.
pub fn run() -> Result<(), String> {
    arc_guest::store("before the call", &Value::from(true)).map_err(|e| e.to_string())?;
    let result = arc_guest::host::do_("spin forever", "{}");
    arc_guest::store("after the call", &Value::from(result.is_ok())).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

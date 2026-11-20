//! Test fixture: reads the process environment through std, which calls the trapped
//! `wasi:cli/environment` stub (D28).

use arc_guest::Value;

/// The semantic function.
pub fn run() -> Result<(), String> {
    let vars: Vec<(String, String)> = std::env::vars().collect();
    let text = format!("{vars:?}");
    arc_guest::store("the environment", &Value::from(text)).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

//! Test fixture: increments the payload's counter in place, under its own description (D11,
//! D27).

use arc_guest::Value;

/// The semantic function.
pub fn run() -> Result<(), String> {
    let entry = arc_guest::load("the counter")
        .map_err(|e| e.to_string())?
        .ok_or("no counter")?;
    let next = entry.value.as_i64().ok_or("counter is not an integer")? + 1;
    arc_guest::store(&entry.description, &Value::from(next)).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

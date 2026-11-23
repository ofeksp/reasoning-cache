//! Test fixture: loads a value from a layer below its payload layer (§2.1 top-down search,
//! D12) and stores a copy plus a scratch entry.

use arc_guest::Value;

/// The semantic function.
pub fn run() -> Result<(), String> {
    let entry = arc_guest::load("the secret in the root layer")?.ok_or("nothing found below")?;
    arc_guest::store("the copied secret", &entry.value)?;
    arc_guest::store("a scratch note", &Value::from("scratch")).map_err(String::from)
}

arc_guest::export_function!(run);

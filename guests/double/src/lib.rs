//! Test fixture (`do` callee, §2.1): loads "the number" from its payload, narrates and stores
//! "the doubled number".

use arc_guest::Value;

/// The semantic function.
pub fn run() -> Result<(), String> {
    let n = arc_guest::load("the number")
        .map_err(|e| e.to_string())?
        .ok_or("no number in the payload")?
        .value
        .as_i64()
        .ok_or("the number is not an integer")?;
    arc_guest::narrate(&format!("doubling {n}")).map_err(|e| e.to_string())?;
    arc_guest::store("the doubled number", &Value::from(n * 2)).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

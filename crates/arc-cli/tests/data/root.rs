// Test fixture of `arc build` (M4/06b): a one-function cache, "compute the total picked when the
// afternoon amount is a fraction of the morning amount". `root_lm.rs` is the same plus one `lm`
// call whose result it narrates.

use arc_guest::{load, narrate, store};
use serde_json::json;

fn context_number(query: &str) -> Result<f64, String> {
    let entry = load(query)?.ok_or_else(|| format!("no context entry matches {query:?}"))?;
    entry
        .value
        .as_f64()
        .ok_or_else(|| format!("{query:?} is not a number: {}", entry.value))
}

pub fn run() -> Result<(), String> {
    let morning = context_number("apples picked in the morning")?;
    let fraction = context_number("fraction picked in the afternoon relative to the morning")?;
    let afternoon = morning * fraction;
    narrate(&format!("In the afternoon she picks {afternoon} apples."))?;
    let total = morning + afternoon;
    narrate(&format!("In total she picks {total} apples."))?;
    store("total apples picked", &json!(total))?;
    Ok(())
}

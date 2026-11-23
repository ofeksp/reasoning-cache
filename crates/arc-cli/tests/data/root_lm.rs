// Test fixture of `arc build` (M4/06b): `root.rs` plus one `lm` call whose result (the reply, or
// the host error, e.g. `Unsupported` without a primitives client) it narrates.

use arc_guest::{Error, host, load, narrate, store};
use serde_json::json;

fn err(e: Error) -> String {
    e.to_string()
}

fn context_number(query: &str) -> Result<f64, String> {
    let entry = load(query)
        .map_err(err)?
        .ok_or_else(|| format!("no context entry matches {query:?}"))?;
    entry
        .value
        .as_f64()
        .ok_or_else(|| format!("{query:?} is not a number: {}", entry.value))
}

pub fn run() -> Result<(), String> {
    let morning = context_number("apples picked in the morning")?;
    let fraction = context_number("fraction picked in the afternoon relative to the morning")?;
    let said = host::lm("say yes");
    narrate(&format!("lm said {said:?}")).map_err(err)?;
    let afternoon = morning * fraction;
    narrate(&format!("In the afternoon she picks {afternoon} apples.")).map_err(err)?;
    let total = morning + afternoon;
    narrate(&format!("In total she picks {total} apples.")).map_err(err)?;
    store("total apples picked", &json!(total)).map_err(err)
}

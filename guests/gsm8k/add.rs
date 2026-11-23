// GSM8K-style cache, helper (slice 05): "add two quantities". One `generated.rs` for
// `build_function` (D30).

use arc_guest::{Value, load, narrate, store};
use serde_json::json;

/// An exactly integral number with |x| < 2^53 (exact in a JSON double) as a JSON integer
/// (e.g. 72, not 72.0), anything else, a value within 1e-9 of an integer included, as a float.
fn number_json(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

fn context_number(query: &str) -> Result<f64, String> {
    let entry = load(query)?.ok_or_else(|| format!("no context entry matches {query:?}"))?;
    entry
        .value
        .as_f64()
        .ok_or_else(|| format!("{query:?} is not a number: {}", entry.value))
}

pub fn run() -> Result<(), String> {
    let first = context_number("the first quantity to add")?;
    let second = context_number("the second quantity to add")?;
    let sum = first + second;
    narrate(&format!("{first} + {second} = {sum}"))?;
    store("the sum", &number_json(sum))?;
    Ok(())
}

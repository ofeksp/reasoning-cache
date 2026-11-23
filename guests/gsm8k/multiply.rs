// GSM8K-style cache, helper (slice 05): "multiply a quantity by a fraction". One
// `generated.rs` for `build_function` (D30).

use arc_guest::{Error, Value, load, narrate, store};
use serde_json::json;

fn err(e: Error) -> String {
    e.to_string()
}

/// An exactly integral number with |x| < 2^53 (exact in a JSON double) as a JSON integer
/// (e.g. 24, not 24.0), anything else, a value within 1e-9 of an integer included, as a float.
fn number_json(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        json!(x as i64)
    } else {
        json!(x)
    }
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
    let quantity = context_number("the quantity to multiply")?;
    let fraction = context_number("the fraction to multiply by")?;
    let product = quantity * fraction;
    narrate(&format!("{quantity} × {fraction} = {product}")).map_err(err)?;
    store("the product", &number_json(product)).map_err(err)
}

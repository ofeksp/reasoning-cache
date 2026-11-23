// GSM8K-style cache, entry function (slice 05b): "compute the total picked when the afternoon
// amount is a fraction of the morning amount". One `generated.rs` for `build_function`
// (D30): it passes the source gate and uses only the `arc-guest` SDK.

use arc_guest::{Error, Outputs, Value, call, load, narrate, store};
use serde_json::json;

fn err(e: Error) -> String {
    e.to_string()
}

/// An exactly integral number with |x| < 2^53 (exact in a JSON double) as a JSON integer (e.g.
/// 72, not 72.0), anything else as a float: a value merely close to an integer stays a float.
fn number_json(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// The number stored under the best match for `query` in the context.
fn context_number(query: &str) -> Result<f64, String> {
    let entry = load(query)
        .map_err(err)?
        .ok_or_else(|| format!("no context entry matches {query:?}"))?;
    entry
        .value
        .as_f64()
        .ok_or_else(|| format!("{query:?} is not a number: {}", entry.value))
}

/// The number stored under the best match for `query` in a callee's outputs.
fn output_number(outputs: &Outputs, query: &str) -> Result<f64, String> {
    let loaded = outputs
        .load(query)
        .map_err(|e| err(Error::from(e)))?
        .ok_or_else(|| format!("no output matches {query:?}"))?;
    let value: Value = serde_json::from_str(&loaded.value).map_err(|e| e.to_string())?;
    value
        .as_f64()
        .ok_or_else(|| format!("{query:?} is not a number: {value}"))
}

pub fn run() -> Result<(), String> {
    let morning = context_number("apples picked in the morning")?;
    let fraction = context_number("fraction picked in the afternoon relative to the morning")?;
    narrate(&format!(
        "Maya picks {morning} apples in the morning and {fraction} times as many in the afternoon."
    ))
    .map_err(err)?;

    let product = call(
        "multiply a number by a fraction",
        &json!({
            "quantity to multiply": number_json(morning),
            "fraction to multiply by": number_json(fraction),
        }),
    )
    .map_err(err)?;
    let afternoon = output_number(&product, "the product")?;
    narrate(&format!("In the afternoon she picks {afternoon} apples.")).map_err(err)?;

    let sum = call(
        "add the two quantities together",
        &json!({
            "first quantity to add": number_json(morning),
            "second quantity to add": number_json(afternoon),
        }),
    )
    .map_err(err)?;
    let total = output_number(&sum, "the sum")?;
    narrate(&format!("In total she picks {total} apples.")).map_err(err)?;
    store("total apples picked", &number_json(total)).map_err(err)
}

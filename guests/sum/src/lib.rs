//! Test fixture: loads two payload numbers, stores their sum and narrates (§2.1, D27).

use arc_guest::Value;

fn number(query: &str) -> Result<i64, String> {
    let entry = arc_guest::load(query)?.ok_or_else(|| format!("nothing matches {query:?}"))?;
    entry
        .value
        .as_i64()
        .ok_or_else(|| format!("{query:?} is not an integer"))
}

/// The semantic function.
pub fn run() -> Result<(), String> {
    let sum = number("the first number")? + number("the second number")?;
    arc_guest::store("the sum of the numbers", &Value::from(sum))?;
    arc_guest::narrate(&format!("added the two numbers: {sum}")).map_err(String::from)
}

arc_guest::export_function!(run);

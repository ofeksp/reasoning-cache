//! Test fixture (M5/08e2, serve tests 7 and 13): loads "the number" from its payload, narrates,
//! and stores "the half" (the number halved, a fraction for an odd number) and "the seed half"
//! (always 4, the half of the seed number 8, whatever the input: a root that is right only on
//! the seed question).

use arc_guest::Value;

/// The semantic function.
pub fn run() -> Result<(), String> {
    let n = arc_guest::load("the number")?
        .ok_or("no number in the payload")?
        .value
        .as_f64()
        .ok_or("the number is not a number")?;
    arc_guest::narrate(&format!("halving {n}"))?;
    arc_guest::store("the half", &Value::from(n / 2.0))?;
    arc_guest::store("the seed half", &Value::from(4)).map_err(String::from)
}

arc_guest::export_function!(run);

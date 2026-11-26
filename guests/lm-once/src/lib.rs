//! Test fixture (M5/08e2, serve test 10): loads "the number" from its payload, narrates, asks
//! the model once (`lm`, §2.1) and stores its text as "the answer". A refused `lm` call is the
//! guest's error.

use arc_guest::{Value, host};

/// The semantic function.
pub fn run() -> Result<(), String> {
    let n = arc_guest::load("the number")?
        .ok_or("no number in the payload")?
        .value;
    arc_guest::narrate(&format!("asking the model about {n}"))?;
    let text = host::lm(&format!("Say something about {n}.")).map_err(|e| format!("{e:?}"))?;
    arc_guest::store("the answer", &Value::from(text)).map_err(String::from)
}

arc_guest::export_function!(run);

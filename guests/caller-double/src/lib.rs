//! Test fixture (`do` caller, §2.1, Figure 2): calls `do("double a number", {"the number": 7})`,
//! loads from the returned outputs and stores the result. It also records what `get` and
//! `to-json` return and whether the callee's store is visible to its own `load` after `do`
//! returned (it must not be, D27).

use arc_guest::Value;

fn err(e: impl ToString) -> String {
    e.to_string()
}

/// The semantic function.
pub fn run() -> Result<(), String> {
    arc_guest::narrate("calling the doubler").map_err(err)?;
    let payload: Value = r#"{"the number": 7}"#.parse().map_err(err)?;
    let outputs = arc_guest::call("double a number", &payload).map_err(err)?;
    let hit = outputs
        .load("doubled")
        .map_err(err)?
        .ok_or("the outputs have nothing like 'doubled'")?;
    let value: Value = hit.value.parse().map_err(err)?;
    arc_guest::store("the result", &value).map_err(err)?;
    let exact = match outputs.get("the doubled number").map_err(err)? {
        Some(text) => text.parse().map_err(err)?,
        None => Value::Null,
    };
    let all: Value = outputs.to_json().map_err(err)?.parse().map_err(err)?;
    let visible = arc_guest::load("the doubled number")
        .map_err(err)?
        .is_some();
    let saw = Value::Array(vec![
        Value::from(hit.description),
        exact,
        all,
        Value::from(visible),
    ]);
    arc_guest::store("what the caller saw", &saw).map_err(err)?;
    arc_guest::narrate("done").map_err(err)
}

arc_guest::export_function!(run);

//! Test fixture (§2.1 layers below, D27): plays both roles of one `do`, registered under
//! "copy the caller's secret".
//!
//! - **Callee** (it can `load` "the caller's secret" from a layer below): stores a copy as "the
//!   secret seen by the callee".
//! - **Caller** (it cannot): stores "the caller's secret", calls `do("copy the caller's
//!   secret", {})`, then stores what `outputs.get` returned and whether its own `load` can see
//!   the callee's store (it must not).

use arc_guest::Value;

fn err(e: impl ToString) -> String {
    e.to_string()
}

/// The semantic function.
pub fn run() -> Result<(), String> {
    // Only an exact hit means a caller below stored it (another entry may score above the
    // threshold).
    if let Some(secret) = arc_guest::load("the caller's secret").map_err(err)?
        && secret.description == "the caller's secret"
    {
        return arc_guest::store("the secret seen by the callee", &secret.value).map_err(err);
    }
    arc_guest::store("the caller's secret", &Value::from("s3cret")).map_err(err)?;
    let outputs = arc_guest::call(
        "copy the caller's secret",
        &Value::Object(Default::default()),
    )
    .map_err(err)?;
    let returned = match outputs.get("the secret seen by the callee").map_err(err)? {
        Some(text) => text.parse().map_err(err)?,
        None => Value::Null,
    };
    arc_guest::store("the secret returned", &returned).map_err(err)?;
    let visible = arc_guest::load("the secret seen by the callee")
        .map_err(err)?
        .is_some_and(|hit| hit.description == "the secret seen by the callee");
    arc_guest::store("callee store visible", &Value::from(visible)).map_err(err)
}

arc_guest::export_function!(run);

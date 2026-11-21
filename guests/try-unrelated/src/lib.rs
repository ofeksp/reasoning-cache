//! Test fixture (§2 resolution by meaning): calls `do` with a description unrelated to any
//! registered function, handles `not-found` and stores what it got.

use arc_guest::{HostError, Value};

/// The semantic function.
pub fn run() -> Result<(), String> {
    let got = match arc_guest::host::do_("zebra xylophone quartz", "{}") {
        Err(HostError::NotFound(what)) => format!("not-found: {what}"),
        Ok(_) => "resolved".to_owned(),
        Err(e) => arc_guest::Error::Host(e).to_string(),
    };
    arc_guest::store("the do result", &Value::from(got)).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

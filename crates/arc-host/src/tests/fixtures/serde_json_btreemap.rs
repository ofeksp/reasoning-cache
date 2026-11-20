// Accepted-source fixture (slice 01b): `serde` derive, `json!`, `BTreeMap` and `format!` in
// one `generated.rs` for `build_function` (D30). Not a module of `arc-host`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::json;

/// How often one item occurs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Tally {
    item: String,
    count: u32,
}

pub fn run() -> Result<(), String> {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for word in ["apple", "pear", "apple"] {
        *counts.entry(word.to_owned()).or_default() += 1;
    }
    let tallies: Vec<Tally> = counts
        .iter()
        .map(|(item, count)| Tally {
            item: item.clone(),
            count: *count,
        })
        .collect();
    let value = serde_json::to_value(&tallies).map_err(|e| e.to_string())?;
    let back: Vec<Tally> = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
    if back != tallies {
        return Err(format!("round trip changed {tallies:?} into {back:?}"));
    }
    let summary = json!({ "tallies": value, "distinct": counts.len() });
    arc_guest::narrate(&format!("tallied {} items: {summary}", back.len()))
        .map_err(|e| e.to_string())?;
    arc_guest::store("item tallies", &json!(counts)).map_err(|e| e.to_string())
}

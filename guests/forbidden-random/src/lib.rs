//! Negative fixture: std `HashMap` seeds its hasher from `wasi:random` (D28).

/// The semantic function.
pub fn run() -> Result<(), String> {
    let mut map = std::collections::HashMap::new();
    map.insert("k".to_owned(), 1_u32);
    arc_guest::narrate(&format!("{map:?}")).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

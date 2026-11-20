//! Negative fixture: reads the wall clock, so the component imports `wasi:clocks/wall-clock` (D28).

/// The semantic function.
pub fn run() -> Result<(), String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    arc_guest::narrate(&now.as_secs().to_string()).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

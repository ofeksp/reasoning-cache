//! Negative fixture: reads a file, so the component imports `wasi:filesystem` (D28).

/// The semantic function.
pub fn run() -> Result<(), String> {
    let bytes = std::fs::read("/etc/passwd").map_err(|e| e.to_string())?;
    arc_guest::narrate(&bytes.len().to_string()).map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

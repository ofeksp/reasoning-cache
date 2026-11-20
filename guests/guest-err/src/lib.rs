//! Test fixture: returns `Err` with a non-ASCII message longer than the host's 64 KiB text
//! limit (D29, D31).

/// The semantic function.
pub fn run() -> Result<(), String> {
    arc_guest::narrate("about to fail").map_err(|e| e.to_string())?;
    // Two-byte characters, so the host must cut on a char boundary.
    Err(format!("guest failure: {}", "é".repeat(40_000)))
}

arc_guest::export_function!(run);

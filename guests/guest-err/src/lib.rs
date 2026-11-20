//! Test fixture: returns `Err` with a message longer than the host's 64 KiB text limit
//! (D29, D31).

/// The semantic function.
pub fn run() -> Result<(), String> {
    arc_guest::narrate("about to fail").map_err(|e| e.to_string())?;
    Err(format!("guest failure: {}", "x".repeat(70_000)))
}

arc_guest::export_function!(run);

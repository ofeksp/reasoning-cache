//! Test fixture: narrates `"echo"` and succeeds. Imports only the allow-listed interfaces (D28).

/// The semantic function.
pub fn run() -> Result<(), String> {
    arc_guest::narrate("echo").map_err(|e| e.to_string())
}

arc_guest::export_function!(run);

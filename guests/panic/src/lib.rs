//! Test fixture: panics (D31). With `panic = "abort"` this ends in a trap.

/// The semantic function.
pub fn run() -> Result<(), String> {
    if std::hint::black_box(true) {
        panic!("the guest panicked on purpose");
    }
    Ok(())
}

arc_guest::export_function!(run);

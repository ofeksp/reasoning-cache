//! Test fixture: narrates once, then loops forever; only fuel or the guest-time budget stops
//! it (D29, D31).

/// The semantic function.
pub fn run() -> Result<(), String> {
    arc_guest::narrate("spinning").map_err(|e| e.to_string())?;
    let mut n: u64 = 0;
    loop {
        n = std::hint::black_box(n.wrapping_add(1));
    }
}

arc_guest::export_function!(run);

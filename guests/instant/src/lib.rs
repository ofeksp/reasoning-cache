//! Test fixture: reads the monotonic clock through std, which calls the trapped
//! `wasi:clocks/monotonic-clock` stub (D28).

/// The semantic function.
pub fn run() -> Result<(), String> {
    let now = std::time::Instant::now();
    std::hint::black_box(now);
    Ok(())
}

arc_guest::export_function!(run);

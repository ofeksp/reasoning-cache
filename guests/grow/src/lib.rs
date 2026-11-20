//! Test fixture: allocates 1 MiB blocks until linear-memory growth fails (D29). Its memory
//! declares no maximum, so only the host's `StoreLimits` stop it.

/// The semantic function.
pub fn run() -> Result<(), String> {
    let mut blocks: Vec<Vec<u8>> = Vec::new();
    loop {
        blocks.push(vec![1; 1 << 20]);
        std::hint::black_box(&blocks);
    }
}

arc_guest::export_function!(run);

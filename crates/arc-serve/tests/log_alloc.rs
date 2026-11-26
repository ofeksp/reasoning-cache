//! The serve log's writer works in bounded scratch (M5/08f1 review C6): an oversized raw
//! field is measured with a counting writer that stops past the cap and never cloned or
//! serialised whole, so what an append allocates does not grow with the field beyond the
//! secret scan's lower-cased windows. One test per binary (global allocator).
#![allow(clippy::unwrap_used)]

use std::alloc::System;

use arc_serve::log::{LogRecord, ServeLog};
use serde_json::json;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

#[test]
fn oversized_raw_field_uses_bounded_scratch() {
    let tmp = tempfile::tempdir().unwrap();
    let log = ServeLog::in_dir(tmp.path().join("reasoning-cache").join("serve-log"));
    for mib in [4usize, 16] {
        let size = mib << 20;
        // U+0001 escapes to six bytes: serialising it to measure would take 6x the input.
        let mut r = LogRecord::at(1, "fallback", None);
        r.insert("n", json!(1));
        r.insert_raw("question", json!("\u{1}".repeat(size)));
        let region = Region::new(GLOBAL);
        let w = log.append(&r).unwrap();
        let allocated = region.change().bytes_allocated;
        assert_eq!(w.cut, ["raw"]);
        eprintln!("{mib} MiB raw field: allocated {allocated}");
        // Two scan streams, each lower-casing its windows once (about 1.07x of the text).
        assert!(
            allocated < size * 5 / 2,
            "{mib} MiB raw field: allocated {allocated}"
        );
        drop(r);
    }
}

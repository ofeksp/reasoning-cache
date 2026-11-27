//! The serve log's writer works in bounded scratch (M5/08f1 review C6, round 2 K2): a string
//! over 64 KiB or a container over 4,096 members is dropped whole before any scan or
//! measurement, so what an append allocates does not grow with the input. The tests share
//! the global allocator's counters, so they take turns (`SERIAL`).
#![allow(clippy::unwrap_used)]

use std::alloc::System;
use std::sync::{Mutex, PoisonError};

use arc_serve::log::{LogRecord, ServeLog};
use serde_json::{Value, json};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// One measured region at a time.
static SERIAL: Mutex<()> = Mutex::new(());

/// Most an append may allocate here: the line (at most 64 KiB), paths and file handles.
const BOUND: usize = 256 * 1024;

#[test]
fn oversized_raw_field_uses_bounded_scratch() {
    let _turn = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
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
        assert!(
            allocated < BOUND,
            "{mib} MiB raw field: allocated {allocated}"
        );
        drop(r);
    }
    // Replacing a wide object disposes of it with scratch bounded by its depth, not its
    // width (Codex r2 #4: `replacing_wide_object_uses_bounded_scratch`).
    let wide: serde_json::Map<String, Value> = (0..1_000_000)
        .map(|i| (i.to_string(), Value::Null))
        .collect();
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("values", Value::Object(wide));
    let region = Region::new(GLOBAL);
    r.insert("values", json!(1));
    let allocated = region.change().bytes_allocated;
    eprintln!("replacing a 1,000,000-member object: allocated {allocated}");
    assert!(allocated < 64 * 1024, "allocated {allocated}");
}

/// A flat array of a million members, in the raw part and in a field, is dropped whole
/// without visiting its members (Codex r2 M1: the depth check pushed every member on its
/// stack), so the append's scratch stays bounded (K2).
#[test]
fn wide_raw_array_append_uses_bounded_scratch() {
    let _turn = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let tmp = tempfile::tempdir().unwrap();
    let log = ServeLog::in_dir(tmp.path().join("reasoning-cache").join("serve-log"));
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("n", json!(1));
    r.insert("wide", Value::Array(vec![Value::Null; 1_000_000]));
    r.insert_raw("values", Value::Array(vec![json!(0); 1_000_000]));
    let region = Region::new(GLOBAL);
    let w = log.append(&r).unwrap();
    let allocated = region.change().bytes_allocated;
    eprintln!("1,000,000-member arrays: allocated {allocated}");
    assert_eq!(w.cut, ["raw", "wide"]);
    assert!(allocated < BOUND, "allocated {allocated}");
}

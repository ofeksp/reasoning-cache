//! quality/07 item 2: the shared pre-parse walk and parse thread. The callers' own boundary
//! tests (`source_gate`, `arc-build`'s `narration`) still run through them.

use std::str::FromStr;

use proc_macro2::TokenStream;

use super::*;

/// `check` on `source` with these limits: `Ok`, `"depth"` or `"run"`, and the 1-based column of
/// the token it stopped at.
fn walk(source: &str, depth: usize, run: usize) -> Result<(), (&'static str, usize)> {
    let tokens = TokenStream::from_str(source).unwrap();
    check_nesting(&tokens, depth, run).map_err(|e| match e {
        Exceeded::Depth { at } => ("depth", at.start().column + 1),
        Exceeded::Run { at, limit } => {
            assert_eq!(limit, run.min(MAX_RUN_CEILING), "the applied run limit");
            ("run", at.start().column + 1)
        }
    })
}

fn idents(n: usize) -> String {
    vec!["a"; n].join(" ")
}

#[test]
fn run_at_the_limit_passes_and_one_over_fails() {
    assert_eq!(walk(&idents(10), 128, 10), Ok(()));
    // The 11th `a` is at column 21.
    assert_eq!(walk(&idents(11), 128, 10), Err(("run", 21)));
}

#[test]
fn semicolon_and_fat_arrow_end_a_run() {
    // Each separator counts as one token of the run it ends.
    assert_eq!(walk("a a a ; a a a ; a a a", 128, 4), Ok(()));
    assert_eq!(walk("a a a a a", 128, 4), Err(("run", 9)));
    assert_eq!(walk("a => a => a => a", 128, 3), Ok(()));
    // A `=` not joined to the `>` is no `=>`.
    assert!(walk("a = > a = > a", 128, 3).is_err());
}

#[test]
fn comma_ends_a_run_only_outside_generics_and_closure_parameters() {
    assert_eq!(walk("a , a , a , a , a", 128, 2), Ok(()));
    assert_eq!(walk("< a , a", 128, 3), Err(("run", 7)));
    assert_eq!(walk("| a , a", 128, 3), Err(("run", 7)));
    // `;` and `=>` end the nesting too, so a comma ends a run again after them.
    assert_eq!(walk("< ; a , a , a , a", 128, 2), Ok(()));
    assert_eq!(walk("< => a , a , a", 128, 3), Ok(()));
}

#[test]
fn run_is_summed_over_enclosing_groups() {
    assert_eq!(walk("a a ( a a )", 128, 5), Ok(()));
    assert_eq!(walk("a a ( a a )", 128, 4), Err(("run", 9)));
    // A separator inside a group ends only the inner run.
    assert_eq!(walk("a a ( a ; a ; a )", 128, 5), Ok(()));
    assert!(walk("a a a ( a ; a ) a", 128, 5).is_err());
}

#[test]
fn depth_at_the_limit_passes_and_one_over_fails() {
    assert_eq!(walk("((( a )))", 3, 1024), Ok(()));
    assert_eq!(walk("((( a )))", 2, 1024), Err(("depth", 3)));
    assert_eq!(walk("[{ a }]", 2, 1024), Ok(()));
    assert_eq!(walk("a", 0, 1024), Ok(()));
    assert_eq!(walk("()", 0, 1024), Err(("depth", 1)));
}

#[test]
fn a_run_above_the_ceiling_is_clamped() {
    assert_eq!(MAX_RUN_CEILING, 1024);
    assert_eq!(walk(&idents(1024), 128, 5000), Ok(()));
    assert!(matches!(walk(&idents(1025), 128, 5000), Err(("run", _))));
    assert!(matches!(
        walk(&idents(1025), 128, usize::MAX),
        Err(("run", _))
    ));
}

/// The thread names are a closed set, so no caller can pass one `std::thread::Builder` panics
/// on (an interior NUL); each runs `f` and returns its value.
#[test]
fn parse_threads_carry_the_callers_names() {
    for (thread, expected) in [
        (ParseThread::SourceGate, "arc-source-gate"),
        (ParseThread::NarrationCheck, "arc-narration-check"),
    ] {
        let name =
            on_parse_thread(thread, || std::thread::current().name().map(str::to_owned)).unwrap();
        assert_eq!(name.as_deref(), Some(expected));
    }
}

#[test]
fn parse_thread_reports_a_panic_as_its_own_fault() {
    let r = on_parse_thread(ParseThread::SourceGate, || -> u8 { panic!("a host bug") });
    assert!(matches!(r, Err(ParseThreadError::Panicked)), "{r:?}");
    assert_eq!(
        r.unwrap_err().to_string(),
        "the parse thread panicked (a host bug)"
    );
}

/// Recursion that keeps a 16 KiB frame per level: `n` levels need at least `n` × 16 KiB of
/// stack.
#[allow(clippy::cast_possible_truncation)]
fn deep(n: usize) -> u64 {
    let frame = [n as u8; 16 << 10];
    std::hint::black_box(&frame);
    if n == 0 {
        0
    } else {
        deep(n - 1) + u64::from(frame[n % frame.len()])
    }
}

/// The thread has the large parse stack: at least 16 MiB of frames, far over a default
/// thread's 2 MiB, fit (the source gate's worst-construct test parses through it too).
#[test]
#[allow(clippy::cast_possible_truncation)]
fn parse_thread_has_the_large_stack() {
    let n = 1024;
    let sum = on_parse_thread(ParseThread::NarrationCheck, || deep(n)).unwrap();
    let expected: u64 = (1..=n).map(|i| u64::from(i as u8)).sum();
    assert_eq!(sum, expected);
}

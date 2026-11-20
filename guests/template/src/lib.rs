//! Host-owned wrapper of one generated cache function (D30). `generated.rs` is the builder's
//! file, checked by the source gate before it is written here.

mod generated;

arc_guest::export_function!(generated::run);

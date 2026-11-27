//! `arc serve` (M5/08g, D67 f): answer a question from a built cache (paper §2.2.2 IS1–IS4),
//! or from the source model S on a fallback.
//!
//! **Work in progress (r1a hand-off).** Parsing (`args.rs`) and the calibration file's trust
//! read (`input::read_trusted_bytes`) exist; the order of G1 (inputs, D53 d's and G5's
//! store-path checks, then the embedder, client, store key, open and serve) is still to be
//! written here. Until then a serve is refused with exit 1 and nothing is read or sent.

use crate::args::ServeArgs;
use crate::build::RunError;

/// `arc serve` in G1's order. Not yet implemented: refused, nothing read or sent.
pub(crate) fn run(
    _args: &ServeArgs,
    _lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(), RunError> {
    Err(RunError::from(
        "not yet implemented (M5/08g r1b): nothing was read or sent",
    ))
}

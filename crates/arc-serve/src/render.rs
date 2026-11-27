//! D5: the template rendered with T's values, capped while it grows, and the fast accept's
//! comparison (D67 c, D68 e). The renderer is `arc-build`'s ([`arc_build::render`]), the one
//! the build's seed match uses (D68 d); this adapter maps its over-cap error to serve's
//! `render-too-large` refusal.

pub(crate) use arc_build::render::{Rendering, same_text};
use serde_json::Value;

use crate::Reason;

/// [`arc_build::render::render`], an over-cap rendering refused as `render-too-large`.
pub(crate) fn render<'a>(
    template: &'a str,
    values: &'a [Value],
    max_bytes: usize,
) -> Result<Rendering<'a>, Reason> {
    arc_build::render::render(template, values, max_bytes).map_err(|_| Reason::RenderTooLarge)
}

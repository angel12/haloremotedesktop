//! Apple's Adaptive picture (encoding 1011): zdesk's decoder ([`decoder`]),
//! and what the pixel thread needs from it.

#[allow(dead_code)] // Nothing uses it until the pixel thread does.
#[rustfmt::skip] // Upstream is formatted for edition 2024; keep it a plain copy.
pub(crate) mod decoder;

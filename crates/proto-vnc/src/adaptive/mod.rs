//! Apple's Adaptive picture (encoding 1011): zdesk's decoder ([`decoder`]),
//! and what the pixel thread needs from it.
//!
//! The decoder keeps its own framebuffer: a rectangle draws on what the ones
//! before it left, by copying tiles already there and by refining the last
//! full update's coefficients. So it lives for the whole connection, on the
//! pixel thread. What it drew is copied into Halo's framebuffer as BGRX.
//! It costs about 5.6 bytes per desktop pixel, plus 6.4 MB of tile cache once
//! the Mac first caches a tile.

#[allow(dead_code)] // Vendored unedited: `ENCODING` waits for the reader, `height` is unused.
#[rustfmt::skip] // Upstream is formatted for edition 2024; keep it a plain copy.
pub(crate) mod decoder;

use halo_framebuffer::Rect;

pub(crate) use decoder::{Decoder, Error};

/// A decoder for a `width` × `height` desktop. It is boxed because its state
/// is large.
pub(crate) fn new_decoder(width: u32, height: u32) -> Box<Decoder> {
    let mut decoder = Box::new(Decoder::new());
    decoder.resize(width as usize, height as usize);
    decoder
}

/// Decodes one rectangle's body (the bytes after its `u32` length). Returns
/// the rectangle's pixels as tightly packed BGRX, or `None` for a body that
/// draws nothing (the quantisation tables).
pub(crate) fn draw(
    decoder: &mut Decoder,
    rect: Rect,
    body: &[u8],
) -> Result<Option<Vec<u8>>, Error> {
    // The reader checked the rectangle against the desktop, whose size is at
    // most 16384, so each part fits in a u16.
    let drew = decoder.decode(
        rect.x as u16,
        rect.y as u16,
        rect.w as u16,
        rect.h as u16,
        body,
    )?;
    if !drew || rect.is_empty() {
        return Ok(None);
    }
    let (x, w, width) = (rect.x as usize, rect.w as usize, decoder.width());
    let mut out = Vec::with_capacity(w * rect.h as usize * 4);
    for row in rect.y as usize..rect.bottom() as usize {
        let start = row * width + x;
        for &p in &decoder.pixels()[start..start + w] {
            // The decoder's pixels are R, G, B, A in memory: 0xAABBGGRR.
            out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8, 0xff]);
        }
    }
    Ok(Some(out))
}

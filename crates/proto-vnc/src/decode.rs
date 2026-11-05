//! Pixel decoders for the BGRX format the client asks for (`PixelFormat::BGRX`):
//! ZRLE (RFC 6143 §7.7.6) with 3-byte CPIXELs, Raw, and the Cursor
//! pseudo-encoding. Decoders produce tightly packed BGRX rows for
//! `PixelsMut::put_bgrx`, so the framebuffer is locked only to copy.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

pub const TILE: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("corrupt pixel data: {0}")]
    Corrupt(&'static str),
    #[error("zlib error")]
    Inflate,
}

/// One ZRLE decoder per session: the zlib stream runs across every rectangle
/// and every update, so the inflater must persist.
pub struct ZrleDecoder {
    inflater: Decompress,
}

impl Default for ZrleDecoder {
    fn default() -> Self {
        Self {
            inflater: Decompress::new(true),
        }
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn u8(&mut self) -> Result<u8, DecodeError> {
        let b = *self
            .data
            .get(self.at)
            .ok_or(DecodeError::Corrupt("truncated"))?;
        self.at += 1;
        Ok(b)
    }

    fn cpixel(&mut self) -> Result<[u8; 4], DecodeError> {
        let p = self
            .data
            .get(self.at..self.at + 3)
            .ok_or(DecodeError::Corrupt("truncated pixel"))?;
        self.at += 3;
        Ok([p[0], p[1], p[2], 255])
    }

    fn run_length(&mut self) -> Result<usize, DecodeError> {
        let mut len = 1usize;
        loop {
            let b = self.u8()?;
            len += usize::from(b);
            if b != 255 {
                return Ok(len);
            }
        }
    }
}

impl ZrleDecoder {
    /// Most inflated bytes a valid `w * h` rectangle can need: per tile one
    /// subencoding byte, a 127-entry palette and 4 bytes per pixel (plain RLE
    /// with run length 1 is the worst case).
    fn max_inflated(w: usize, h: usize) -> usize {
        w.saturating_mul(h).saturating_mul(4).saturating_add(
            w.div_ceil(TILE)
                .saturating_mul(h.div_ceil(TILE))
                .saturating_mul(382),
        )
    }

    /// Compressed input, inflated storage (including the overflow sentinel), and output.
    pub(crate) fn working_bytes(
        w: usize,
        h: usize,
        compressed: usize,
    ) -> Result<usize, DecodeError> {
        let output = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .ok_or(DecodeError::Corrupt("ZRLE dimensions overflow"))?;
        let cost = Self::max_inflated(w, h)
            .checked_add(1)
            .and_then(|n| n.checked_add(output))
            .and_then(|n| n.checked_add(compressed))
            .ok_or(DecodeError::Corrupt("ZRLE dimensions overflow"))?;
        if cost > crate::pixels::QUEUE_BYTES {
            return Err(DecodeError::Corrupt("ZRLE working set too large"));
        }
        Ok(cost)
    }

    fn inflate(&mut self, compressed: &[u8], limit: usize) -> Result<Vec<u8>, DecodeError> {
        let cap = (compressed.len().saturating_mul(4).saturating_add(1024)).min(limit + 1);
        let mut out = Vec::new();
        out.try_reserve_exact(cap)
            .map_err(|_| DecodeError::Corrupt("pixel allocation failed"))?;
        let mut used = 0usize;
        loop {
            if out.len() > limit {
                return Err(DecodeError::Corrupt("ZRLE data too large"));
            }
            if out.len() == out.capacity() {
                out.try_reserve_exact((64 * 1024).min(limit + 1 - out.len()))
                    .map_err(|_| DecodeError::Corrupt("pixel allocation failed"))?;
            }
            let (in_before, out_before) = (self.inflater.total_in(), out.len());
            let status = self
                .inflater
                .decompress_vec(&compressed[used..], &mut out, FlushDecompress::Sync)
                .map_err(|_| DecodeError::Inflate)?;
            used += (self.inflater.total_in() - in_before) as usize;
            if out.len() > limit {
                return Err(DecodeError::Corrupt("ZRLE data too large"));
            }
            let progressed =
                used > 0 && (self.inflater.total_in() > in_before || out.len() > out_before);
            if status == Status::StreamEnd
                || (used == compressed.len() && out.len() < out.capacity())
            {
                return Ok(out);
            }
            if !progressed && out.len() < out.capacity() {
                return Err(DecodeError::Inflate);
            }
        }
    }

    /// Decodes one ZRLE rectangle (`compressed` is the data after its length
    /// field) into `w * h` BGRX pixels.
    pub fn decode(
        &mut self,
        w: usize,
        h: usize,
        compressed: &[u8],
    ) -> Result<Vec<u8>, DecodeError> {
        Self::working_bytes(w, h, compressed.len())?;
        let data = self.inflate(compressed, Self::max_inflated(w, h))?;
        let mut cur = Cursor { data: &data, at: 0 };
        let len = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .ok_or(DecodeError::Corrupt("ZRLE dimensions overflow"))?;
        let mut out = Vec::new();
        out.try_reserve_exact(len)
            .map_err(|_| DecodeError::Corrupt("pixel allocation failed"))?;
        out.resize(len, 0);
        for ty in (0..h).step_by(TILE) {
            for tx in (0..w).step_by(TILE) {
                let (tw, th) = (TILE.min(w - tx), TILE.min(h - ty));
                let mut put = |i: usize, px: [u8; 4]| {
                    let (x, y) = (tx + i % tw, ty + i / tw);
                    out[(y * w + x) * 4..(y * w + x) * 4 + 4].copy_from_slice(&px);
                };
                let n = tw * th;
                let sub = cur.u8()?;
                match sub {
                    0 => {
                        for i in 0..n {
                            put(i, cur.cpixel()?);
                        }
                    }
                    1 => {
                        let px = cur.cpixel()?;
                        for i in 0..n {
                            put(i, px);
                        }
                    }
                    2..=16 => {
                        let palette: Vec<[u8; 4]> =
                            (0..sub).map(|_| cur.cpixel()).collect::<Result<_, _>>()?;
                        let bits = match sub {
                            2 => 1,
                            3..=4 => 2,
                            _ => 4,
                        };
                        for row in 0..th {
                            let (mut byte, mut left) = (0u8, 0u32);
                            for col in 0..tw {
                                if left == 0 {
                                    byte = cur.u8()?;
                                    left = 8;
                                }
                                left -= bits;
                                let idx = usize::from((byte >> left) & ((1u8 << bits) - 1));
                                let px = *palette
                                    .get(idx)
                                    .ok_or(DecodeError::Corrupt("palette index"))?;
                                put(row * tw + col, px);
                            }
                        }
                    }
                    128 => {
                        let mut i = 0;
                        while i < n {
                            let px = cur.cpixel()?;
                            let run = cur.run_length()?;
                            if i + run > n {
                                return Err(DecodeError::Corrupt("run too long"));
                            }
                            for j in i..i + run {
                                put(j, px);
                            }
                            i += run;
                        }
                    }
                    130..=255 => {
                        let size = usize::from(sub - 128);
                        let palette: Vec<[u8; 4]> =
                            (0..size).map(|_| cur.cpixel()).collect::<Result<_, _>>()?;
                        let mut i = 0;
                        while i < n {
                            let b = cur.u8()?;
                            let px = *palette
                                .get(usize::from(b & 0x7f))
                                .ok_or(DecodeError::Corrupt("palette index"))?;
                            let run = if b & 0x80 != 0 { cur.run_length()? } else { 1 };
                            if i + run > n {
                                return Err(DecodeError::Corrupt("run too long"));
                            }
                            for j in i..i + run {
                                put(j, px);
                            }
                            i += run;
                        }
                    }
                    _ => return Err(DecodeError::Corrupt("unknown subencoding")),
                }
            }
        }
        Ok(out)
    }
}

/// ZRLE encoder for the test server and tests: solid tiles where a tile is one
/// colour, raw CPIXELs otherwise, one zlib stream with a sync flush per rect.
pub struct ZrleEncoder {
    deflater: Compress,
}

impl Default for ZrleEncoder {
    fn default() -> Self {
        Self {
            deflater: Compress::new(Compression::fast(), true),
        }
    }
}

impl ZrleEncoder {
    /// Encodes `w * h` BGRX pixels; returns the length-prefixed rect body.
    pub fn encode(&mut self, w: usize, h: usize, bgrx: &[u8]) -> Vec<u8> {
        let mut tiles = Vec::new();
        for ty in (0..h).step_by(TILE) {
            for tx in (0..w).step_by(TILE) {
                let (tw, th) = (TILE.min(w - tx), TILE.min(h - ty));
                let px = |x: usize, y: usize| {
                    let i = ((ty + y) * w + tx + x) * 4;
                    [bgrx[i], bgrx[i + 1], bgrx[i + 2]]
                };
                let first = px(0, 0);
                let solid = (0..th).all(|y| (0..tw).all(|x| px(x, y) == first));
                if solid {
                    tiles.push(1);
                    tiles.extend_from_slice(&first);
                } else {
                    tiles.push(0);
                    for y in 0..th {
                        for x in 0..tw {
                            tiles.extend_from_slice(&px(x, y));
                        }
                    }
                }
            }
        }
        self.compress(&tiles)
    }

    /// Compresses already-built tile data (tests use this for hand-built tiles).
    pub fn compress(&mut self, tiles: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(tiles.len() / 2 + 64);
        let start = self.deflater.total_in();
        loop {
            out.reserve(64 * 1024);
            let used = (self.deflater.total_in() - start) as usize;
            self.deflater
                .compress_vec(&tiles[used..], &mut out, FlushCompress::Sync)
                .expect("deflate");
            if (self.deflater.total_in() - start) as usize == tiles.len()
                && out.len() < out.capacity()
            {
                break;
            }
        }
        let mut body = (out.len() as u32).to_be_bytes().to_vec();
        body.extend_from_slice(&out);
        body
    }
}

/// Raw encoding in our format: BGRX already; only alpha is fixed by `put_bgrx`.
pub fn raw_len(w: usize, h: usize) -> usize {
    w * h * 4
}

/// The Cursor pseudo-encoding (`w*h` BGRX pixels then a 1-bit mask, rows
/// padded to bytes) as straight RGBA for the UI.
pub fn cursor_rgba(w: usize, h: usize, pixels: &[u8], mask: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let row_bytes = w.div_ceil(8);
    if pixels.len() < w * h * 4 || mask.len() < row_bytes * h {
        return Err(DecodeError::Corrupt("cursor"));
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let p = &pixels[(y * w + x) * 4..(y * w + x) * 4 + 4];
            let visible = mask[y * row_bytes + x / 8] & (0x80 >> (x % 8)) != 0;
            out.extend_from_slice(&[p[2], p[1], p[0], if visible { 255 } else { 0 }]);
        }
    }
    Ok(out)
}

/// Cursor bytes the server sends after the rect header.
pub fn cursor_len(w: usize, h: usize) -> usize {
    w * h * 4 + w.div_ceil(8) * h
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: [u8; 3] = [0, 0, 255];
    const G: [u8; 3] = [0, 255, 0];
    const B: [u8; 3] = [255, 0, 0];

    fn bgra(c: [u8; 3]) -> [u8; 4] {
        [c[0], c[1], c[2], 255]
    }

    fn pixel(out: &[u8], w: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * w + x) * 4;
        [out[i], out[i + 1], out[i + 2], out[i + 3]]
    }

    fn decode(tiles: &[u8], w: usize, h: usize) -> Result<Vec<u8>, DecodeError> {
        let body = ZrleEncoder::default().compress(tiles);
        ZrleDecoder::default().decode(w, h, &body[4..])
    }

    #[test]
    fn raw_and_solid_tiles() {
        let mut tiles = vec![0];
        for c in [R, G, B, R] {
            tiles.extend_from_slice(&c);
        }
        let out = decode(&tiles, 2, 2).unwrap();
        assert_eq!(pixel(&out, 2, 1, 0), bgra(G));
        assert_eq!(pixel(&out, 2, 0, 1), bgra(B));
        let mut tiles = vec![1];
        tiles.extend_from_slice(&G);
        let out = decode(&tiles, 70, 3).unwrap_err();
        assert_eq!(
            out,
            DecodeError::Corrupt("truncated"),
            "70 wide is two tiles"
        );
        let mut tiles = vec![1];
        tiles.extend_from_slice(&G);
        tiles.push(1);
        tiles.extend_from_slice(&R);
        let out = decode(&tiles, 70, 3).unwrap();
        assert_eq!(pixel(&out, 70, 63, 2), bgra(G));
        assert_eq!(pixel(&out, 70, 64, 0), bgra(R));
    }

    #[test]
    fn packed_palettes_use_1_2_and_4_bits() {
        // 2 colours, 1 bit: rows padded to a byte. 3×2: 101 / 010.
        let mut t = vec![2];
        t.extend_from_slice(&R);
        t.extend_from_slice(&G);
        t.extend_from_slice(&[0b1010_0000, 0b0100_0000]);
        let out = decode(&t, 3, 2).unwrap();
        assert_eq!(pixel(&out, 3, 0, 0), bgra(G));
        assert_eq!(pixel(&out, 3, 1, 0), bgra(R));
        assert_eq!(pixel(&out, 3, 1, 1), bgra(G));
        // 3 colours, 2 bits: 2 pixels → 0b10_00_0000 = index 2, 0.
        let mut t = vec![3];
        for c in [R, G, B] {
            t.extend_from_slice(&c);
        }
        t.push(0b1000_0000);
        let out = decode(&t, 2, 1).unwrap();
        assert_eq!(pixel(&out, 2, 0, 0), bgra(B));
        assert_eq!(pixel(&out, 2, 1, 0), bgra(R));
        // 5 colours, 4 bits.
        let mut t = vec![5];
        for c in [R, G, B, R, G] {
            t.extend_from_slice(&c);
        }
        t.push(0x42);
        let out = decode(&t, 2, 1).unwrap();
        assert_eq!(pixel(&out, 2, 0, 0), bgra(G));
        assert_eq!(pixel(&out, 2, 1, 0), bgra(B));
    }

    #[test]
    fn plain_and_palette_rle() {
        // Plain RLE over one 20×16 tile (320 pixels): R × 300 (1 + 255 + 44), G × 20.
        let mut t = vec![128];
        t.extend_from_slice(&R);
        t.extend_from_slice(&[255, 44]);
        t.extend_from_slice(&G);
        t.push(19);
        let out = decode(&t, 20, 16).unwrap();
        assert_eq!(pixel(&out, 20, 19, 14), bgra(R), "pixel 299");
        assert_eq!(pixel(&out, 20, 0, 15), bgra(G), "pixel 300");
        assert!(
            decode(&t, 20, 14).is_err(),
            "a 300-pixel run in a 280-pixel tile is corrupt"
        );
        // Palette RLE: 2 colours; G alone, then R × 3.
        let mut t = vec![130];
        t.extend_from_slice(&R);
        t.extend_from_slice(&G);
        t.extend_from_slice(&[1, 0x80, 2]);
        let out = decode(&t, 2, 2).unwrap();
        assert_eq!(pixel(&out, 2, 0, 0), bgra(G));
        assert_eq!(pixel(&out, 2, 1, 1), bgra(R));
    }

    #[test]
    fn the_zlib_stream_runs_across_rectangles() {
        let mut enc = ZrleEncoder::default();
        let mut dec = ZrleDecoder::default();
        let frame: Vec<u8> = (0..100 * 70)
            .flat_map(|i| [(i % 251) as u8, (i % 7) as u8, 9, 0])
            .collect();
        for _ in 0..3 {
            let body = enc.encode(100, 70, &frame);
            let out = dec.decode(100, 70, &body[4..]).unwrap();
            for (a, b) in out.chunks(4).zip(frame.chunks(4)) {
                assert_eq!(&a[..3], &b[..3]);
                assert_eq!(a[3], 255);
            }
        }
        let fresh = ZrleEncoder::default().encode(100, 70, &frame);
        assert!(
            dec.decode(100, 70, &fresh[4..]).is_err(),
            "a new stream's header isn't valid mid-stream"
        );
    }

    #[test]
    fn inflate_output_is_bounded() {
        let zeros = vec![0u8; 100_000_000];
        let body = ZrleEncoder::default().compress(&zeros);
        assert!(body.len() < 1_000_000, "compresses ~1000:1");
        assert_eq!(
            ZrleDecoder::default().decode(1, 1, &body[4..]).unwrap_err(),
            DecodeError::Corrupt("ZRLE data too large")
        );
    }

    #[test]
    fn unknown_subencodings_are_corrupt() {
        assert_eq!(
            decode(&[17], 1, 1).unwrap_err(),
            DecodeError::Corrupt("unknown subencoding")
        );
        assert_eq!(
            decode(&[129], 1, 1).unwrap_err(),
            DecodeError::Corrupt("unknown subencoding")
        );
    }

    #[test]
    fn cursor_mask_becomes_alpha() {
        let pixels: Vec<u8> = [B, G].iter().flat_map(|c| [c[0], c[1], c[2], 0]).collect();
        let rgba = cursor_rgba(2, 1, &pixels, &[0b1000_0000]).unwrap();
        assert_eq!(rgba, vec![0, 0, 255, 255, 0, 255, 0, 0]);
        assert_eq!(cursor_len(9, 2), 9 * 2 * 4 + 2 * 2);
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    #[test]
    fn cost_includes_all_three_live_payloads_and_rejects_overflow() {
        for (w, h) in [(5120, 2880), (6016, 3384), (7680, 2160)] {
            assert!(ZrleDecoder::working_bytes(w, h, w * h * 4 + 65536).is_ok());
        }
        let cost = ZrleDecoder::working_bytes(1024, 1024, 30_411).unwrap();
        assert!(cost >= 30_411 + 3_145_984 + 4_194_304);
        assert!(ZrleDecoder::default().decode(usize::MAX, 2, &[]).is_err());
        assert!(ZrleDecoder::working_bytes(16384, 16384, 1).is_err());
    }
}

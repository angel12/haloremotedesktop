# Spike — Why Mac Screen Sharing is slow, and Apple's own encodings

**Date:** 2026-11-13
**Question:** Halo's Screen Sharing updates slowly next to Apple's Screen Sharing
app and Devolutions Remote Desktop Manager. Where does the time go, and what
can Halo do about it?

Measured against a Mac mini on macOS 26 (1920×1080) over the LAN, with a video
playing full-screen, using `screen_probe`
(`crates/proto-vnc/examples/screen_probe`). Each setup ran once for 10 seconds,
so differences of about one update a second may be noise.

## Verdict

- **The Mac's ZRLE encoder is the bottleneck,** not the network and not Halo.
  ZRLE peaks at 8–10 updates a second. 16-bit colour halves the bytes but
  doesn't raise the rate; Raw moved 20–23 MB/s on the same link while ZRLE used
  about 9; each update takes ~35 ms to read but arrives 100–130 ms after the
  last one. Halo's ZRLE decoder takes 8–11 ms per update.
- **Asking for the next update early helps about 20%** (6.7 → 8.8 a second
  plain, 8.2 → 9.9 on Apple's 003.889). Halo now sends the next request as soon
  as an update's header arrives. More than one outstanding request does nothing:
  the Mac answers one at a time.
- **The Mac ignores Tight and Hextile** (it answers with ZRLE and Raw), and
  Zlib is no better than ZRLE.
- **Apple's encoding 1011 is the fast path:** 15.6 updates a second at about
  0.6 MB/s, with a full screen in ~80 KB (ZRLE: ~1 MB for half the screen). It
  is a proprietary DCT codec. Supporting it means reverse-engineering its
  entropy coding; see below.

| Setup (003.889) | Updates/s | MB/s | KB/update |
|---|---|---|---|
| ZRLE, as Halo did | 8.2 | 8.84 | 1074 |
| ZRLE, early request (Halo now) | 9.9 | 10.34 | 1040 |
| ZRLE, 16-bit | 9.8 | 4.99 | 511 |
| Apple 1002 | 8.6 | 4.73 | 549 |
| Apple 1000 | 9.5 | 0.29 | 31 |
| Apple 1011 | 15.6 | 0.60 | 38 |

## Apple's encodings

Offer one of them first in SetEncodings and the Mac uses it. All three share
the same rectangle body: **a u32 length, then that many bytes.** The Mac also
sends several one-rectangle FramebufferUpdates back to back for one request.

- **1000:** zlib (sync-flushed; one stream for the session). Inflates to **one
  bit per pixel**, rows padded to a byte: a dithered black-and-white picture.
  Cheap, but not usable as the main picture.
- **1001:** offered alone, the Mac sent no pixels.
- **1002:** zlib, as 1000. Inflates to **two bytes per pixel**: 16-bit colour.
  Easy to decode, but no faster than ZRLE.
- **1011:** not zlib. See the next section.

## Encoding 1011, what is known

Worked out from captures of known content (`patterns.html`, beside
`screen_probe`), each paired with a ZRLE recording of the same screen on a
second connection (`screen_probe --capture`).

- **First rectangle, 0×0:** 129 bytes: a count (2), then two 8×8
  quantisation tables, natural order (luma; chroma, symmetric, capped at 75).
  Sent once, before any pixels. Presumably for photographic blocks.
- **Every pixel rectangle:** `00 0f 19 00`, a u16, then a bit stream, MSB
  first, ending with `0000001101101` and zero padding to a byte. Not baseline
  or arithmetic JPEG: cjpeg's output for the same block with these tables
  shares nothing with it.
- **Structure first, values last.** Changing only a cell's colour changes only
  the last ~10–20 bytes of a 3 KB full-screen stream, wherever the cell is,
  and leaves the u16 alone. Changing its shape changes the u16 and bytes all
  through. So the stream codes the layout (block types, masks, maybe
  coefficient positions) first and colour values after. The u16 tracks the
  layout; what it counts is not known yet.
- **The block is 16×16.** A flat 16×16 cell on the 16-pixel grid adds one
  colour value. The same cell 4 pixels off the grid adds two, one per 16×16
  block it touches, though neither block is flat (cell and black). Their layout
  bits did not change with the colour, so a partly covered block looks like
  two colours plus a mask.
- **A flat colour is 20 bits, Y 8, Cb 6, Cr 6,** in JPEG's (BT.601
  full-range) YCbCr: Y is stored as floor(Y) + 1, Cb and Cr as about a
  quarter of their value. Checked against 27 colours (greys 1–255, Cb and Cr
  sweeps, primaries) to within one step of rounding.
- **Two passes.** After a change the Mac sends the rectangle once, then
  again about 1.5 seconds later. In these captures the two were identical;
  over busier content they differ (perhaps a refinement pass).
- **Flat areas cost under a bit per 8×8.** A full screen of one colour plus
  Safari's toolbar is about 3.5 KB, with long runs of all-1 or all-0 bits,
  so the layout part is run-length or similar coded.

## Next steps

1. Keep decoding 1011, with `patterns.html#cells` up on the Mac and
   `screen_probe --capture DIR --apple889 --seconds 105 --encodings 1011,16,1100,1101,1102,1103,1104,1105`:
   - the layout section: block types (skip, flat, two-colour, DCT), the order
     blocks are visited in, how runs are coded, and what the u16 counts;
   - two-colour blocks: the mask's coding, and which colours go where;
   - photographic blocks: how DCT coefficients are coded with the tables;
   - the second pass.
   Compare small changes against each other, as the colour fields were found.
2. Meanwhile, consider a "Reduced colour" setting (16-bit ZRLE). It halves the
   bandwidth over VPN or slow links. It needs a 16-bit path in Halo's ZRLE
   decoder.

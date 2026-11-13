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
- **1011:** not zlib.
  - The first rectangle is 0×0 and holds 129 bytes: a count (2), then two
    8×8 quantisation tables (luma, and a symmetric chroma table capped at 75).
    They look like JPEG tables, but the luma table isn't the standard one.
  - Every pixel rectangle starts with `00 0f 19 00`, then a u16 that grows with
    the area changed (9 for 16×16, 0x0fc9–0x102b for 1920×1056), then the
    coded data. Flat areas repeat short byte patterns (`41 85 41 85 …`).
  - Wrapped as a baseline JPEG (those tables, standard Huffman tables, 4:4:4,
    4:2:2 or 4:2:0, data from byte 4 or 6), only a sliver at the top decodes.
    So the entropy coding or block layout is Apple's own.

## Next steps

1. Decode 1011. Capture it over a still, simple screen (solid colours, a few
   shapes) alongside the ZRLE truth frame, using
   `screen_probe --capture DIR --apple889 --encodings 1011,16,1100,1101,1102,1103,1104,1105`,
   and work out the header u16, the block order and the entropy code. This is
   open-ended research; it may take days.
2. Meanwhile, consider a "Reduced colour" setting (16-bit ZRLE). It halves the
   bandwidth over VPN or slow links. It needs a 16-bit path in Halo's ZRLE
   decoder.

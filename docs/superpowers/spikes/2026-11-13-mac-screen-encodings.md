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
- **Every pixel rectangle:** `00 0f 19 00`, a u16, then two bit streams,
  MSB first. The u16 is the byte offset, from the rectangle's start, of the
  second: part A runs from byte 6 to it, part B from it to the end (in every
  capture so far, length − u16 was the same whenever only the layout moved).
  Part B ends with `0000001101101` and zero padding to a byte. Neither is
  baseline or arithmetic JPEG: cjpeg's output for the same block with these
  tables shares nothing with them.
- **Part A is the layout; part B the values.** Moving a block changes part A
  (a few bytes per block) and leaves part B alone; recolouring one changes only
  part B.
- **Part A is a run-length scan** over cells 16 pixels wide and 8 tall, 120
  to a row at 1920 pixels, left to right and top to bottom, with runs carrying
  on from one row into the next. A 16×16 block is two cells, one above the
  other, so it shows up twice, a row of cells apart. (What looked like a
  repeated section was the two cell rows of the 16-pixel-tall icon a Mac
  shows at the top right while shared.)
- **Part A is a list of runs:** what the run is of, then how many cells.
  - **What:** a 7-bit code, with one bit before it: `1` right after a run of
    2–8, `0` after a run of 1 or 9–72, at the very start, and none after a
    longer run. Codes seen so far:
    - `100 0001`: a new flat colour, the next entry in part B;
    - `010 0001`: the colour of the cell above the run's first cell, for the
      whole run (no entry in part B);
    - `000 1000`: white (no entry in part B);
    - `101 1000`: a detailed block (the shared-screen icon), the next entry
      in part B.
    Busier screens show more codes (`0101 1001`, `1010 1101` and others),
    presumably two-colour and photographic blocks, and two white cells in a
    row came as `000 1001` with no count, so white may carry its own short
    count. Not yet worked out.
  - **How many** (cells): 1, nothing; 2–8, `1` and the count − 2 in 3 bits
    (`111` is the escape); 9–72, `1111 1 0` and the count − 9 in 6 bits;
    more, `1111 1 1`, a 6-bit remainder r and a 9-bit q, for 64 × q + r + 9.
  Checked with blocks at columns 0–17, 31–33, 63, 64, 100 and 118 of the top
  row and rows 2, 3, 4, 8, 16, 32 and 66 (`patterns.html#sweep`), and with
  runs of red, green, blue, yellow and white side by side, stacked and
  repeated (`patterns.html#refs`). For example, the run of black from the
  icon to a block on row 66 is 15,600 cells: r = 39, q = 243.
  Part A ends with `…1000 0000 1011 0110 1000`.
- **Part B is a list of entries in scan order,** one for each run that
  needs data. Mostly:
  - `00` and a 20-bit flat colour: Y 8, Cb 6, Cr 6 (below);
  - `01` or `10`: a colour used recently. A move-to-front list of the
    colours of flat runs (new and "as above", not white) plus detail blocks
    once both their cells are done, with `01` the first entry and `10` the
    second, fits all but one frame;
  - a detail block's data, one entry per cell: the icon's top cell is 148
    bits (with its `00`) and its bottom cell 125, and another run's entry can
    sit between them. How that data is coded isn't known.
  In a frame with red, green, then black across the top, part B held exactly
  red, green, black and the icon. Two frames break this: a new colour after
  the icon with a one-bit `0` before it, and black referred to as `01` where
  the list says `10`. So the entry prefixes are probably not fixed at two
  bits.
- **A flat 16×16 square on the grid adds one colour entry:** its top cell
  is a new colour and its bottom cell copies the cell above. The same square
  4 pixels off the grid added two entries, and those cells (part square, part
  black) kept the same layout bits whatever the colour, so a mixed cell looks
  like colours plus a mask (one of the codes not yet worked out).
- **A flat colour is 20 bits, Y 8, Cb 6, Cr 6,** in JPEG's (BT.601
  full-range) YCbCr: Y is stored as floor(Y) + 1, Cb and Cr as about a
  quarter of their value. Checked against 27 colours (greys 1–255, Cb and Cr
  sweeps, primaries) to within one step of rounding.
- **A prototype decoder** (`tools/decode1011.py`) parses part A with these
  rules and checks every run against the ZRLE screen. Over the `#layout`,
  `#sweep` and `#refs` captures, part A parsed in 82 of 102 frames, and the
  runs matched the screen in 79 of those 82. Of the 20 that didn't parse,
  most have two-colour or photographic cells; the two with a block on the
  bottom rows (row 66) stop just after it, so something about the screen's
  last rows isn't known yet. It read part B's colours correctly to the end
  in 68 frames; most of the rest stop at a version of the icon it hasn't
  learned.
- **Two passes.** After a change the Mac sends the rectangle once, then
  again about 1.5 seconds later. In these captures the two were identical;
  over busier content they differ (perhaps a refinement pass).

## Next steps

1. Keep decoding 1011, with one of `patterns.html`'s modes (`#cells`,
   `#layout`, `#sweep`, `#refs`; hide the browser toolbar for the last three)
   up on the Mac and
   `screen_probe --capture DIR --apple889 --seconds 105 --encodings 1011,16,1100,1101,1102,1103,1104,1105`:
   - part B's entry prefixes and the recent-colours list exactly: a page
     that repeats three or four colours in set orders, and puts new colours
     after a detail block, would settle both;
   - the other run codes (two-colour and photographic blocks) and how their
     part B entries are coded, using `patterns.html#layout`'s shapes inside a
     block; `tools/decode1011.py` shows where each frame stops;
   - two-colour blocks: the mask's coding, and which colours go where;
   - photographic blocks: how DCT coefficients are coded with the tables;
   - the second pass.
   Compare small changes against each other, as the colour fields were found.
2. Meanwhile, consider a "Reduced colour" setting (16-bit ZRLE). It halves the
   bandwidth over VPN or slow links. It needs a 16-bit path in Halo's ZRLE
   decoder.

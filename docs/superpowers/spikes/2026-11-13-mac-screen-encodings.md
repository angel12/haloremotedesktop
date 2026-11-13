# Spike — Why Mac Screen Sharing is slow, and Apple's own encodings

**Date:** 2026-11-13
**Question:** Halo's Screen Sharing updates slowly next to Apple's Screen Sharing
app and Devolutions Remote Desktop Manager. Where does the time go, and what
can Halo do about it?

Measured against a Mac mini on macOS 26 (1920×1080) with a video playing
full-screen, using `screen_probe` (`crates/proto-vnc/examples/screen_probe`),
twice: first **over a VPN** (the viewer off-site; first written up here as the
LAN, which it wasn't), then on the **LAN**. Each setup ran once for 10
seconds over whatever the video showed, so the share of the screen each update
covered varied (30–70%) and differences of a few updates a second may be
noise. Captures from round 5 of the 1011 work on are from the LAN.

## Verdict

- **Apple's encoding 1011 is far faster than anything else,** on either
  link: about 55 updates a second on the LAN (an update every 18 ms) at
  1.5 MB/s, against 16–25 for ZRLE at 15 MB/s; over the VPN, 15.6 against
  8–10. It is a proprietary codec; most of this note is about decoding it.
- **The VPN was holding ZRLE back,** not only the Mac's encoder: on the LAN
  the same ZRLE setups ran 2–3 times as fast (16–25 updates a second, gaps of
  37–64 ms against 120–136 ms). With one request outstanding, every update
  waits a round trip, which a VPN makes long. (The first write-up blamed the
  encoder alone.) On the LAN, the encoder looks like the limit again: ZRLE
  tops out near 15 MB/s while Raw moved 34 MB/s on the same link.
- **Asking for the next update early helps on both links,** about 20–25%
  (LAN: 15.8 → 19.6 plain, 24.6 → 29.5 on Apple's 003.889; VPN: 6.7 → 8.8 and
  8.2 → 9.9). Halo now does this. More than one outstanding request doesn't
  help, and sometimes hurts: the Mac answers one at a time.
- **16-bit colour halves the bytes** on both links and raised the rate on
  the LAN in one of the two runs (15.8 → 29.1 plain; 24.6 → 26.8 on 003.889).
  Worth offering as a setting, mainly for slow links.
- **The Mac ignores Tight and Hextile** (it answers with ZRLE and Raw), and
  Zlib is no better than ZRLE. Apple's 1000 and 1002 run at about 27 updates
  a second on the LAN (an update every 35 ms): 1000 is black and white, 1002
  is 16-bit colour in zlib and only a little faster than ZRLE.

| Setup (003.889) | LAN updates/s | LAN MB/s | LAN KB/update | VPN updates/s | VPN MB/s |
|---|---|---|---|---|---|
| ZRLE, as Halo did | 24.6 | 15.3 | 623 | 8.2 | 8.8 |
| ZRLE, early request (Halo now) | 29.5 | 19.1 | 649 | 9.9 | 10.3 |
| ZRLE, 16-bit | 26.8 | 6.8 | 252 | 9.8 | 5.0 |
| Apple 1002 | 26.4 | 8.5 | 322 | 8.6 | 4.7 |
| Apple 1000 | 27.0 | 0.5 | 19 | 9.5 | 0.3 |
| Apple 1011 | 55.6 | 1.7 | 30 | 15.6 | 0.6 |
| Apple 1011, early request | 55.9 | 1.4 | 25 | – | – |

Halo's own ZRLE decoder took 5–11 ms per update in every run, so Halo's
decoding is not the limit at these rates.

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
  needs data, then `0110 1101` and zeros to a byte. The entries:
  - `00` and a 20-bit flat colour: Y 8, Cb 6, Cr 6 (below);
  - `01`: the colour of the most recent flat run (new or "as above"; white
    and detail blocks don't count). It appears only where white, a detail
    block or a row break separates two runs of one colour; a colour from
    further back is written out again as `00`, even black repeated across a
    row. `10` and `11` never appeared in 355 entries over four captures;
  - a detail block's data, one entry per cell: the icon's top cell is 148
    bits (with its `00`) and its bottom cell 124, and another run's entry can
    sit between them. How that data is coded isn't known.
  (Earlier rounds read the icon's bottom entry one bit long, which made the
  end marker look like `1101101` and invented a `10` reference and a one-bit
  prefix. Round 5's sequences, `patterns.html#prefix`, sorted that out.)
- **Cells of more than one colour** (round 6, `patterns.html#mixed`, one
  16×8 cell at the top left):
  - **Two-colour masks** (1-pixel stripes or checks, single pixels, a
    quarter-width block, white on black): part B carries `00`, six `0` bits,
    then a **128-bit mask**, 16 bits per row, top row first, leftmost pixel
    first, `1` for white. A white pixel at (0,0), (1,0) or (0,1) sets exactly
    the first bit, the second, or the 17th. How the two colours are chosen
    when neither is black or white isn't known yet.
  - **Two flat halves side by side** (left red, right black, and so on) have
    no mask: part A has a code for them (`100 1000` with its leading bit), and
    part B gives the halves' colours as ordinary entries, left then right
    (`00` and a colour, or `01`); a white half needs no entry.
  - **Three colours** (red, green, blue thirds): part B holds what looks like
    a small palette followed by per-pixel indices. Not worked out.
  - **Photographic cells** (a ramp, noise): not looked at yet.
  - **Part A around these cells doesn't fit yet.** The black run after a
    mask cell carries a `1` where the long-run code has always had `0`
    (between the 6-bit remainder and the 9-bit count, so that count may really
    be a flag and 8 bits), and stripes and checks show 4 more bits after the
    cell's code than single pixels do. The mask cells' own code looks like
    `0011` with its leading bit.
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
  rules, checks every run against the ZRLE screen, then reads part B's
  colours in order and checks those. Over the `#layout`, `#sweep`, `#refs`
  and `#prefix` captures, part A parsed in 101 of 128 frames and the runs
  matched the screen in 98 of those. Of the 27 that didn't parse, most have
  two-colour or photographic cells or come from the moment a capture starts;
  the two with a block on the bottom rows (row 66) stop just after it, so
  something about the screen's last rows isn't known yet. Part B read
  correctly to the end in 95 frames; the rest are from a capture's first
  moments or show a version of the icon the decoder hasn't learned.
- **Two passes.** After a change the Mac sends the rectangle once, then
  again about 1.5 seconds later. In these captures the two were identical;
  over busier content they differ (perhaps a refinement pass).

## Next steps

1. Keep decoding 1011, with one of `patterns.html`'s modes (`#cells`,
   `#layout`, `#sweep`, `#refs`; hide the browser toolbar for the last three)
   up on the Mac and
   `screen_probe --capture DIR --apple889 --seconds 105 --encodings 1011,16,1100,1101,1102,1103,1104,1105`:
   - part A around mixed cells (`patterns.html#mixed`): the cells' codes, the
     extra bit in the long-run code after them, and the 4 extra bits after
     stripes and checks; `tools/decode1011.py` shows where each frame stops;
   - two-colour masks in colours other than black and white, three-colour
     cells, and which colour a mask bit of `1` means;
   - photographic blocks: how DCT coefficients are coded with the tables;
   - the second pass.
   Compare small changes against each other, as the colour fields were found.
2. Meanwhile, consider a "Reduced colour" setting (16-bit ZRLE). It halves the
   bandwidth over VPN or slow links. It needs a 16-bit path in Halo's ZRLE
   decoder.

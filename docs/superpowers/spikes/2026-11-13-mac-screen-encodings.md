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

- **Update (2026-11-16): Halo now uses 1011 with pushed updates on Macs,**
  which beats every setup below by a wide margin (154 updates a second on
  the LAN, 76 over the VPN). See "Halo with the Adaptive picture".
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
  - a detail half's block, one entry per half (below): the icon's top cell
    is two of them, 83 and 63 bits, and another run's entry can sit between
    its cells.
  (Earlier rounds read the icon's bottom entry one bit long, which made the
  end marker look like `1101101` and invented a `10` reference and a one-bit
  prefix. Round 5's sequences, `patterns.html#prefix`, sorted that out.)
- **A 16×8 cell is two 8×8 halves,** coded one after the other (rounds 6
  and 7, `patterns.html#mixed` and `#mixed2`, one cell at the top left):
  - **Each half has a 4-bit code** (counting the bit before it). Seen:
    `0000` white, `0100` a new flat colour (from part B), `0010` the colour
    above, `0011` a new two-colour mask (from part B), `0001` the same as the
    half before. So the 8-bit codes found earlier are pairs of halves:
    `0100 0001` is a new colour twice, `0010 0001` the colour above twice.
    (Read this way, the icon's `x101 1000` and white's `0000 1000` aren't
    explained yet.)
  - **A run can start at a cell's right half.** When the left half is mixed
    or a different colour and the right half starts the next run, the run's
    long-run code has a `1` in the bit after the 6-bit remainder, where every
    whole-cell run has `0`; so that count is a half bit and 8 bits of q, not
    9 bits. Seen with white in the left 1, 2, 4 or 8 columns of a cell and
    black after.
  - **A mask is 64 bits,** one per 8×8 half: 8 rows of 8 bits, top row first,
    leftmost pixel first, `1` for white when the colours are white and
    black. Its part B entry is `00`, six `0` bits, then the mask. Examples:
    white in the left 4 columns, `11110000` in every row of the left half
    (the right half flat black); in the left 12 columns, a flat white left
    half and `11110000` in the right; 1-pixel stripes, `01010101` in the left
    half and the same mask again for the right (`0001`). (Round 6 read these
    as 128-bit masks; that was a miscount.)
  - **Two-colour halves in other colours** (red on black, red on green,
    blue on black, white on red): part A gives the half the new-colour code,
    and its part B entry is `10`, the background colour (20 bits), the
    foreground colour (20 bits), **a byte with a bit per row** (`0` if the row
    has foreground pixels, `1` if not), then **8 bits for each such row**
    (`0` for foreground). A red pixel at (3,4) on black is `11110111` then
    `11101111`; red in column 0 is `00000000` then `01111111` eight times.
    Checked over 24 halves (`patterns.html#cmask`: single pixels, pairs,
    rows, columns, stripes, four colour pairs). A mask bit of `1` means the
    first colour listed, `0` the second (confirmed with grey 96 | 160, where
    the colours aren't black and red). Halves that are nearly flat, such as
    grey 128 with one pixel at 129 or 140, are coded this way, exactly, not
    lossily. Black-and-white masks use the raw 64-bit form instead, with `1`
    for white.
  - **`1 000` depends on what came before.** After white or the icon's left
    half it repeats that half (no part B entry); after anything else it is a
    new colour (from part B), except straight after a run of 2–8, where the
    bit before every code is `1` and `1 000` is plain white.
  - **Three or more colours, and smooth or photographic content, are detail
    halves:** part A gives them the code `101` (the same as the
    shared-screen icon, which is just such a half), and part B a lossy entry
    starting with `0` that holds no colour literals: noise in an 8×8 half is
    78 bits, a grey ramp 36, a single cosine 21; two or three coloured pixels
    on black about 90. Round 9 (`patterns.html#photo`) captured thirds,
    quarters, scattered pixels, ramps, a cosine, two-step grey, noise and a
    colour ramp; rounds 10 and 11 (`#dct` and `#dct2`: grey and coloured
    halves built from single DCT patterns of known size, place and average)
    worked out the coding, below.
- **A detail half is a JPEG-style 8×8 DCT block with Apple's own codes.**
  Each detail half has its own part B entry (a "same" run after a detail
  half is that many more detail halves, each with an entry):
  - **Header, 3 bits:** `0`; then `1` when the chroma DCs are unchanged
    (left out), `0` when they follow; then a bit whose meaning isn't known
    (`1` on the ramps, the near-black halves and the icon, `0` on the
    cosines, noise and mid-grey halves; perhaps "holds black").
  - **Chroma is DC only:** a Cb then a Cr DC difference, at twice the
    second table's first step (30); chroma patterns are dropped entirely.
  - **Luma, in JPEG's zigzag order:** the DC difference, then the AC levels.
    Every DC (luma and chroma) is a difference from the previous detail
    block's, across flat halves in between; the first is from 0. Apple's
    luma DC comes out about 1 more than (mean Y − 128) × 8 / 12.
  - **DC code:** q ones and a `0`, then a suffix of min(q, 3) bits, then a
    sign bit (`1` positive). q = 0: suffix `0` is zero (no sign), `1` is ±1;
    q = 1: 2–3; q = 2: 4–7; q ≥ 3: 8(q − 2) to 8(q − 2) + 7.
  - **AC codes:** `1…` a level of 2 or more; `01` a level of 1; `000` one
    zero; `0010` the end of the block; `0011 xx` 3 + xx zeros (xx < 3), and
    `0011 11` 6 zeros plus 3-bit groups, carrying on while a group is 7. A
    level's sign bit comes last, `1` for negative. Levels of 2 or more: q =
    1 + the ones after the leading `1`, then a `0`; at zigzag places 1–5 a
    2-bit suffix for q ≤ 4 (2 + 4(q − 1) + s) and 3 bits after (18 + 8(q − 5)
    + s); from place 6, the DC's suffixes (q = 1: 2–3, q = 2: 4–7, then
    8(q − 2) + s).
  - **Quantisation:** AC levels are the coefficient over twice the first
    table (natural order) up to place 14. Past that the encoder sends only
    ±1 (a pattern sized 6 at place 15 to 40 came out 1) and drops small ones,
    so the step a decoder should use there isn't known; the screen can't
    tell us what Apple's viewer reconstructs.
  - Checked: every grey and coloured entry of rounds 9–11 reads to its last
    bit, and the decoder's DCs match the screen (below).
- **A flat 16×16 square on the grid adds one colour entry:** its top cell
  is a new colour and its bottom cell copies the cell above. The same square
  4 pixels off the grid added two entries, and those cells (part square, part
  black) kept the same layout bits whatever the colour, so a mixed cell looks
  like colours plus a mask (one of the codes not yet worked out).
- **A flat colour is 20 bits, Y 8, Cb 6, Cr 6,** in JPEG's (BT.601
  full-range) YCbCr: Y is stored as floor(Y) + 1, Cb and Cr as about a
  quarter of their value. Checked against 27 colours (greys 1–255, Cb and Cr
  sweeps, primaries) to within one step of rounding.
- **A prototype decoder** (`tools/decode1011.py`) parses part A as 8×8
  halves with these rules, checks every half against the ZRLE screen, then
  reads part B's entries in order (colours, both kinds of mask, detail
  blocks, checking each block's DC against the screen) and checks those.
  With detail blocks read (round 11), part B reads cleanly in 14 of the
  15 `#photo` frames that parse, 103 of 105 `#dct` and 80 of 85 `#dct2`;
  the misses are frames from before the page filled the screen or where
  the ZRLE screen lagged a step. Before that (round 9), over all seven
  toolbar-free captures (224 frames): part A
  parsed in 190, the halves matched the screen in 173, and part B read
  cleanly in 163; every frame of the `#cmask` capture that parsed was
  correct throughout. The misses in the mixed-cell captures are mostly three
  colours in one half and photographic halves. On the four flat captures that's 105 frames
  read cleanly end to end (95 before halves); the misses there are frames from
  a capture's first moments, a version of the icon the decoder hasn't
  learned, and the two frames with a block on the bottom rows (row 66), which
  overrun the screen by two halves, so something about the last rows isn't
  known yet.
- **Two passes.** After a change the Mac sends the rectangle once, then
  again about 1.5 seconds later. In these captures the two were identical;
  over busier content they differ (perhaps a refinement pass).

## Prior art: zdesk, and Apple's pushed updates

After round 11, a search turned up zdesk (github.com/andrewtheguy/zdesk, MIT
licence, Rust and TypeScript, formerly "remotex"), a browser gateway for
Screen Sharing whose `docs/apple-vnc-889.md` documents 003.889 and
encoding 1011 (`0x3f3`, "Adaptive quality"), and whose
`frontend/wasm/apple-adaptive/src/decoder.rs` decodes it. Everything found
here agrees with it, and it fills the gaps:

- **The rectangle header** is a type byte (0 full update, 1 partial, 2
  tables), two precision bytes (3 and 5 for a session's first picture, then
  15 and 25: our `0f 19`) and a 24-bit offset to part B (not 16-bit).
- **The detail header's third bit** picks the precision n: AC levels shift
  left 1 below place n and 3 from it (3 and 4 when n < 15), then multiply by
  the table. That is the "twice the table up to 14" and the coarse step
  past it.
- **Codes `110` and `111`** are cached tiles (by 16-bit index, or the one
  after the last used): why part A stops on real desktops.
- **Partial updates (type 1)** refine tiles: more luma coefficients and
  the chroma AC (14 Cr, 19 Cb) a full update leaves out, coded with JPEG's
  standard luminance AC Huffman table; refined tiles enter that cache.
- **Apple's viewer sends no update requests.** It arms
  `AutoFrameBufferUpdate` (client message 9: `09 00`, version 1, a 32-bit
  interval in microseconds, x, y, w, h; 16 bytes) at interval 0 and the Mac
  pushes changes as fast as it captures them, pacing itself by the link. A
  display layout (1105, which the Mac sends first) clears the arming, so
  it is sent again after each. Armed, the Mac also sends cursor shapes
  (1104: a 32-bit id, a 32-bit length, zlib bytes).

`screen_probe --auto US` arms it. Against `#photo`, armed at 0: 246 full
updates and 193 partial updates in 40 seconds, where every earlier capture
(requests, never armed) had no partial update at all. So the washed-out
colour of a rebuilt frame (`tools/reconstruct1011.py`, full updates only:
each detail half's colour is its average) is what a viewer that asks for
updates gets; refinement needs the arming.

## Halo with the Adaptive picture

Halo now vendors zdesk's decoder (`crates/proto-vnc/src/adaptive/`, with
its MIT notice) and, on Macs that offer 003.889, asks for 1011 by default
("Adaptive" quality; "Full" keeps ZRLE). When the Mac accepts message 9,
Halo arms pushed updates instead of asking, and arms them again after
each display layout (1105) and resize. It also draws Apple's cursor shapes
(1104).

Two sweeps of `screen_probe --sweep --apple889` against the Mac mini, 10 s
per setup, with something moving on the Mac. They measure what the Mac
sends, not Halo's drawing.

- **LAN:** a busy screen, about 30% of it changing per update.
- **VPN (2026-11-16):** a video playing, about 50% per update.

| Setup | LAN updates/s | LAN MB/s | LAN gap p50 / p95 | VPN updates/s | VPN MB/s | VPN gap p50 / p95 | First screen (LAN / VPN) |
|---|---|---|---|---|---|---|---|
| ZRLE, 1 request (Halo before) | 8.9 | 7.22 | 104 / 176 ms | 6.2 | 10.18 | 146 / 256 ms | 683 / 1004 ms |
| ZRLE, early request | – | – | – | 8.6 | 11.87 | 112 / 161 ms | – / 1029 ms |
| ZRLE, 16-bit | 20.3 | 4.01 | – | 10.4 | 3.83 | 97 / 141 ms | – / 796 ms |
| ZRLE, pushed | 33.7 | 17.40 | 5 / 89 ms | 27.2 | 24.84 | 25 / 100 ms | 706 / 910 ms |
| Apple 1011 | 29.7 | 2.30 | 30 / 63 ms | 16.1 | 0.71 | 61 / 81 ms | 63 / 90 ms |
| Apple 1011, early request | 36.0 | 2.11 | – | 16.2 | 0.96 | 61 / 76 ms | – / 100 ms |
| **Apple 1011, pushed (Halo now)** | **154.5** | 5.32 | **3 / 28 ms** | **75.8** | 2.86 | **4 / 46 ms** | 117 / 104 ms |

- **Pushed 1011 wins on both links:** about 5 times the updates of asking
  for 1011 on either, and 12 times what Halo got before over the VPN (6.2
  → 75.8 a second), in a quarter of the bytes. The 95th percentile gap stays
  under 50 ms. Updates averaged 34 KB on the LAN and 38 KB over the VPN.
- **Asking for 1011 is round-trip bound over the VPN** (16 updates a
  second, as in the first sweeps, early request or not); pushed updates
  remove that.
- **The first screen arrives about 10 times sooner** with 1011 (63–117 ms
  against 683–1029 ms for ZRLE).
- **Pushed updates help ZRLE as much** (6.2 → 27.2 updates a second over the
  VPN, 8.9 → 33.7 on the LAN), at more bytes: 25 MB/s over the VPN, more
  than any earlier run carried. Halo arms them for "Full" quality too.
- **On a still screen, asking for ZRLE stalls.** An earlier VPN run with
  little moving (1–2% of the screen per update) got nothing in 10 s after
  the first screen with one ZRLE request out, and 95th percentile gaps over
  a second with the others; 1011 answered within 65 ms, and pushed within 35.
  Small changes like typing are where Halo felt slowest.
- Armed, the Mac sent one 1104 cursor shape, one 1105 layout and one 1102,
  as zdesk describes.
- **A DesktopSize clears the arming too, even at the same size.** Asked for
  Halo's encodings (no 1100–1103), the Mac's first update is its size,
  unchanged; a client that doesn't arm again gets nothing more (a black
  screen, found in Halo's first build). Halo arms again after any size.

## Next steps

1. Check Halo by eye against the Mac: colour detail fills in once the screen
   settles (partial updates), cursor shapes look right (including their size
   on Retina), and the picture recovers after a display change or a switch of
   user.
2. Consider a "Reduced colour" setting (16-bit ZRLE). It halves the
   bandwidth over VPN or slow links. It needs a 16-bit path in Halo's ZRLE
   decoder. Less pressing now that 1011 is the default on Macs.
3. Still open from the decoding work: the bottom rows' overrun.

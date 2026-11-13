#!/usr/bin/env python3
"""Pairs a `screen_probe --capture` of `patterns.html#cells` with its ZRLE
recording, to study Apple's encoding 1011.

Run it inside the capture folder: `python3 -I cells.py [--fields]`.

It rebuilds the screen from `zrle/`, finds the 16x16 cell that changes, and
for every full-width encoding-1011 rectangle prints the cell's pixels at that
moment, the stream length and the u16 after `00 0f 19 00`. It writes all of
that to `cells.json`.

With `--fields`, it also lines up the flat-colour cells whose streams have the
same length, finds the bits that differ between them, and decodes them as the
20-bit flat colour (Y 8 bits, stored as floor(Y) + 1; Cb and Cr 6 bits each,
about a quarter of their value) next to the colour ZRLE showed. It takes the
first differing bit as the field's first, so it needs colours whose Y differs
in its top bit (the cells page's greys run from 1 to 255).
"""
import bisect
import csv
import json
import sys

W, H = 1920, 1080
# Where to look for the cell: the top-left of the screen, below a toolbar.
AREA_X, AREA_Y0, AREA_Y1 = 400, 40, 300


def rows(path):
    return list(csv.DictReader(open(path), delimiter="\t"))


def ycc(r, g, b):
    return (0.299 * r + 0.587 * g + 0.114 * b,
            128 - 0.168736 * r - 0.331264 * g + 0.5 * b,
            128 + 0.5 * r - 0.418688 * g - 0.081312 * b)


def main():
    frame = bytearray(W * H * 4)
    history = []  # (ms, the search area as BGRX)
    for r in rows("zrle/index.tsv"):
        x, y, w, h = (int(r[k]) for k in ("x", "y", "w", "h"))
        data = open("zrle/%07d_%d_%d_%dx%d.bgrx" % (int(r["ms"]), x, y, w, h), "rb").read()
        for row in range(h):
            at = ((y + row) * W + x) * 4
            frame[at:at + w * 4] = data[row * w * 4:(row + 1) * w * 4]
        area = b"".join(frame[(yy * W) * 4:(yy * W + AREA_X) * 4] for yy in range(AREA_Y0, AREA_Y1))
        history.append((int(r["ms"]), area))
    # The cell: whatever changes in the search area after the first third.
    settled = history[len(history) // 3:]
    base = settled[0][1]
    changed = {i // 4 for _, a in settled for i in range(0, len(a), 4) if a[i:i + 3] != base[i:i + 3]}
    if not changed:
        sys.exit("nothing changed in the search area")
    cx = min(i % AREA_X for i in changed)
    cy = AREA_Y0 + min(i // AREA_X for i in changed)
    print("cell at", cx, cy, file=sys.stderr)

    times = [ms for ms, _ in history]
    pieces = []
    for r in rows("index.tsv"):
        if r["w"] != "1920" or int(r["h"]) < 1000:
            continue
        t = int(r["ms"])
        area = history[max(0, bisect.bisect_right(times, t + 30) - 1)][1]
        px = [[[area[((yy - AREA_Y0) * AREA_X + xx) * 4 + k] for k in (2, 1, 0)]
               for xx in range(cx, cx + 16)] for yy in range(cy, cy + 16)]
        name = "%05d_1011_%s_%s_%sx%s.bin" % (int(r["piece"]), r["x"], r["y"], r["w"], r["h"])
        data = open(name, "rb").read()
        pieces.append({"ms": t, "file": name, "px": px, "len": len(data),
                       "u16": int.from_bytes(data[4:6], "big")})
    json.dump({"cell": [cx, cy], "pieces": pieces}, open("cells.json", "w"))
    for p in pieces:
        colours = {tuple(c) for row in p["px"] for c in row}
        desc = ("%02x%02x%02x" % tuple(p["px"][0][0]) if len(colours) == 1 else
                "%d colours, top left %02x%02x%02x, bottom right %02x%02x%02x"
                % ((len(colours),) + tuple(p["px"][0][0]) + tuple(p["px"][15][15])))
        print(p["ms"], p["file"], "len", p["len"], "u16", p["u16"], desc)
    if "--fields" in sys.argv:
        fields(pieces)


def fields(pieces):
    by_len = {}
    for p in pieces:
        colours = {tuple(c) for row in p["px"] for c in row}
        if len(colours) == 1:
            by_len.setdefault(p["len"], {})[tuple(p["px"][0][0])] = p["file"]
    length, flat = max(by_len.items(), key=lambda kv: len(kv[1]))
    bits = {c: "".join(f"{b:08b}" for b in open(f, "rb").read()) for c, f in flat.items()}
    ref = next(iter(bits.values()))
    diff = sorted({i for b in bits.values() for i in range(len(b)) if b[i] != ref[i]})
    if not diff:
        print("the flat cells' streams are all the same")
        return
    start = diff[0]
    print(f"\n{len(flat)} flat colours, {length} bytes; bits {diff[0]}..{diff[-1]} differ")
    for c, b in sorted(bits.items()):
        y8, cb6, cr6 = int(b[start:start + 8], 2), int(b[start + 8:start + 14], 2), int(b[start + 14:start + 20], 2)
        y, cb, cr = ycc(*c)
        print("%02x%02x%02x  Y %5.1f Cb %5.1f Cr %5.1f  |  stored Y %3d Cb %2d Cr %2d  ->  %3d %3d %3d"
              % (c + (y, cb, cr, y8, cb6, cr6, y8 - 1, cb6 * 4, cr6 * 4)))


if __name__ == "__main__":
    main()

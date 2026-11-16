#!/usr/bin/env python3
"""Lines up a `screen_probe --capture` of `patterns.html#layout` or `#sweep`
(toolbar hidden) with its ZRLE recording, to study encoding 1011's layout.

Run it inside the capture folder: `python3 -I layout.py`.

For every distinct full-screen encoding-1011 rectangle it lists the non-black
16x16 blocks on the screen at that moment (column, row, number of colours),
then part A (the layout: from byte 6 to the offset in the u16) as bits in
fours, and the first bytes of part B (the values). Blocks listed in
--ignore C,R (repeatable; default 119,0, the top-right indicator a Mac shows
while shared) are left out of the list.
"""
import bisect
import csv
import sys

W, H = 1920, 1080


def rows(path):
    return list(csv.DictReader(open(path), delimiter="\t"))


def main():
    ignore = set()
    args = sys.argv[1:]
    while args:
        if args[0] == "--ignore" and len(args) > 1:
            c, r = args[1].split(",")
            ignore.add((int(c), int(r)))
            args = args[2:]
        else:
            sys.exit(f"unknown argument {args[0]}")
    if not ignore:
        ignore = {(119, 0)}

    frame = bytearray(W * H * 4)
    history = []  # (ms, [(column, row, colours)])
    for r in rows("zrle/index.tsv"):
        x, y, w, h = (int(r[k]) for k in ("x", "y", "w", "h"))
        data = open("zrle/%07d_%d_%d_%dx%d.bgrx" % (int(r["ms"]), x, y, w, h), "rb").read()
        for row in range(h):
            at = ((y + row) * W + x) * 4
            frame[at:at + w * 4] = data[row * w * 4:(row + 1) * w * 4]
        blocks = []
        for by in range(0, H, 16):
            for bx in range(0, W, 16):
                colours = set()
                for yy in range(by, min(by + 16, H)):
                    seg = frame[(yy * W + bx) * 4:(yy * W + bx + 16) * 4]
                    colours.update(bytes(seg[i:i + 3]) for i in range(0, 64, 4))
                if colours != {b"\0\0\0"} and (bx // 16, by // 16) not in ignore:
                    blocks.append((bx // 16, by // 16, len(colours)))
        history.append((int(r["ms"]), blocks))
    times = [t for t, _ in history]

    previous = None
    for r in rows("index.tsv"):
        if r["encoding"] != "1011" or r["w"] != "1920" or r["h"] != "1080":
            continue
        name = "%05d_1011_0_0_1920x1080.bin" % int(r["piece"])
        data = open(name, "rb").read()
        if data == previous:
            continue  # the second pass
        previous = data
        blocks = history[max(0, bisect.bisect_right(times, int(r["ms"]) + 30) - 1)][1]
        offset = int.from_bytes(data[4:6], "big")
        bits = "".join(f"{b:08b}" for b in data[6:offset])
        desc = " ".join(f"c{c} r{row} ({n} colours)" for c, row, n in blocks) or "none"
        print(f"{r['ms']:>6} {name}: {desc}")
        print(f"       part B {data[offset:offset + 6].hex()}...  part A",
              " ".join(bits[k:k + 4] for k in range(0, len(bits), 4)))


if __name__ == "__main__":
    main()

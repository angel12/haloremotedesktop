#!/usr/bin/env python3
"""Rebuilds full-screen encoding-1011 frames from what is known of the codec
(see decode1011.py and the spike note) and compares them, half by half, with
the ZRLE recording of the same screen.

Run it inside a `screen_probe --capture` folder:
`python3 -I reconstruct1011.py [--ppm DIR]`.

For each frame whose part A and part B both read, it prints the mean
absolute error per channel over the detail halves (the lossy ones) and the
number of other halves that differ at all. It draws full updates only: the
partial updates that refine them (type 1, which come once pushed updates
are armed) aren't decoded, so colour inside detail halves is each half's
average. --ppm DIR writes each frame's top-left 256x64 pixels, rebuilt above the
recording, scaled up 4 times, as DIR/<ms>.ppm.
"""
import bisect
import csv
import math
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import decode1011 as d  # noqa: E402

PRECISION = (15, 25)  # bytes 1 and 2 of a full update's body after the first
COS = [[math.cos((2 * x + 1) * u * math.pi / 16) * (math.sqrt(0.5) if u == 0 else 1) for x in range(8)]
       for u in range(8)]


def idct(coef):
    """8x8 inverse DCT of natural-order coefficients."""
    tmp = [[sum(coef[v * 8 + u] * COS[u][x] for u in range(8)) / 2 for x in range(8)] for v in range(8)]
    return [[sum(tmp[v][x] * COS[v][y] for v in range(8)) / 2 for x in range(8)] for y in range(8)]


def rgb(y, cb, cr):
    c = lambda v: max(0, min(255, round(v)))
    cb, cr = cb - 128, cr - 128
    return (c(y + 1.402 * cr), c(y - 0.344136 * cb - 0.714136 * cr), c(y + 1.772 * cb))


def flat(colour):
    y, cb, cr = colour
    p = rgb(y - 1, cb * 4, cr * 4)
    return tuple(tuple(p for _ in range(8)) for _ in range(8))


def rebuild(data, runs):
    """Each half's pixels, from part B and the runs, or raises."""
    b = d.Bits(data)
    out, at, recent, kind = [], 0, [], None
    py = pcb = pcr = 0
    for code, count in runs:
        if code != d.H_SAME:
            kind = code
        for h in range(at, at + count):
            if kind == d.H_DETAIL:
                flag, dcb, dcr, blk = d.detail_entry(b)
                py, pcb, pcr = py + blk[0], pcb + dcb, pcr + dcr
                coef = [0.0] * 64
                for k in range(1, 64):
                    y, x = d.ZIGZAG[k]
                    i = y * 8 + x
                    # The header's third bit picks the precision n (byte 1 or
                    # 2 of the body: 15 or 25); levels shift left 1 below n
                    # and 3 from n (zdesk's notes; 3 and 4 when n < 15).
                    n = PRECISION[flag]
                    shift = (1 if k < n else 3) if n >= 15 else (3 if k < n else 4)
                    coef[i] = blk[k] * (d.QY[i] << shift)
                coef[0] = py * 12
                ys = idct(coef)
                mcb, mcr = pcb * 30 / 8, pcr * 30 / 8
                ys = [[v + 128 - 1 for v in row] for row in ys]
                half = tuple(tuple(rgb(ys[y][x], 128 + mcb, 128 + mcr) for x in range(8)) for y in range(8))
            elif code == d.H_SAME or (h > at):
                half = out[h - 1]
            elif code == d.H_WHITE:
                half = flat((256, 32, 32))
            elif code == d.H_ABOVE:
                half = out[h - d.HCOLS]
            elif code == d.H_MASK:
                b.take(8)
                bits = f"{b.take(64):064b}"
                w, k = (255, 255, 255), (0, 0, 0)
                half = tuple(tuple(w if bits[y * 8 + x] == "1" else k for x in range(8)) for y in range(8))
            elif code == d.H_NEW and b.peek(2) == "10":
                b.take(2)
                c1 = rgb(b.take(8) - 1, b.take(6) * 4, b.take(6) * 4)
                c2 = rgb(b.take(8) - 1, b.take(6) * 4, b.take(6) * 4)
                rows = f"{b.take(8):08b}"
                bits = "".join(f"{b.take(8):08b}" if r == "0" else "11111111" for r in rows)
                half = tuple(tuple(c1 if bits[y * 8 + x] == "1" else c2 for x in range(8)) for y in range(8))
            elif code == d.H_NEW:
                prefix = b.take(2)
                if prefix == 0:
                    colour = (b.take(8), b.take(6), b.take(6))
                elif prefix == 1 and recent:
                    colour = recent[0]
                else:
                    raise d.Unknown(f"part B prefix {prefix:02b}")
                if colour in recent:
                    recent.remove(colour)
                recent.insert(0, colour)
                half = flat(colour)
            else:
                raise d.Unknown(f"code {code}")
            out.append(half)
        at += count
    if b.s[b.i:].rstrip("0") != d.END:
        raise d.Unknown("part B doesn't end where expected")
    return out[:d.HALVES]


def write_ppm(path, mine, theirs):
    w, h, s = 256, 64, 4
    rows = []
    for src in (mine, theirs):
        for y in range(h):
            row = []
            for x in range(w):
                p = src[(y // 8) * d.HCOLS + x // 8][y % 8][x % 8]
                row += [p] * s
            rows += [row] * s
    with open(path, "wb") as f:
        f.write(f"P6 {w * s} {2 * h * s} 255\n".encode())
        f.write(bytes(c for row in rows for p in row for c in p))


def main():
    args = sys.argv[1:]
    ppm = args[args.index("--ppm") + 1] if "--ppm" in args else None
    frame = bytearray(d.W * d.H * 4)
    history = []
    for r in csv.DictReader(open("zrle/index.tsv"), delimiter="\t"):
        x, y, w, h = (int(r[k]) for k in ("x", "y", "w", "h"))
        data = open("zrle/%07d_%d_%d_%dx%d.bgrx" % (int(r["ms"]), x, y, w, h), "rb").read()
        for row in range(h):
            at = ((y + row) * d.W + x) * 4
            frame[at:at + w * 4] = data[row * w * 4:(row + 1) * w * 4]
        history.append((int(r["ms"]), bytes(frame)))
    times = [t for t, _ in history]
    total = [0, 0, 0, 0]
    for r, name, data in d.full_screen_pieces():
        offset = int.from_bytes(data[4:6], "big")
        try:
            runs, _, _ = d.parse_a(data[6:offset])
            mine = rebuild(data[offset:], runs)
        except (d.Unknown, EOFError, IndexError) as e:
            print(f"{r['ms']:>7}: skipped ({e})")
            continue
        theirs = d.screen_halves(history[max(0, bisect.bisect_right(times, int(r["ms"]) + 300) - 1)][1])
        kinds, at = [], 0
        for code, count in runs:
            kinds += [code] * count
        err, n, other = [0, 0, 0], 0, 0
        kind = None
        for h in range(d.HALVES):
            kind = kinds[h] if kinds[h] != d.H_SAME else kind
            if kind == d.H_DETAIL:
                for y in range(8):
                    for x in range(8):
                        for c in range(3):
                            err[c] += abs(mine[h][y][x][c] - theirs[h][y][x][c])
                n += 64
            elif mine[h] != theirs[h]:
                other += 1
        if n:
            mae = [e / n for e in err]
            total = [total[0] + err[0], total[1] + err[1], total[2] + err[2], total[3] + n]
            print(f"{r['ms']:>7}: {n // 64} detail halves, mean error R {mae[0]:.1f} G {mae[1]:.1f}"
                  f" B {mae[2]:.1f}; {other} other halves differ")
        else:
            print(f"{r['ms']:>7}: no detail halves; {other} other halves differ")
        if ppm:
            os.makedirs(ppm, exist_ok=True)
            write_ppm(os.path.join(ppm, f"{r['ms']}.ppm"), mine, theirs)
    if total[3]:
        print("overall detail error R %.2f G %.2f B %.2f over %d halves"
              % (total[0] / total[3], total[1] / total[3], total[2] / total[3], total[3] // 64))


if __name__ == "__main__":
    main()

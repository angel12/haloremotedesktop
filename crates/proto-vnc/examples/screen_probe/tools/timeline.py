#!/usr/bin/env python3
"""Lists a `screen_probe --capture` in time order: each ZRLE update (Z) with
its most common colours, and each piece in Apple's encodings (A) with its
length and first bytes, so the two connections' views can be lined up.

Run it inside the capture folder: `python3 -I timeline.py`.
"""
import collections
import csv


def rows(path):
    return list(csv.DictReader(open(path), delimiter="\t"))


def main():
    events = []
    for r in rows("zrle/index.tsv"):
        w, h = int(r["w"]), int(r["h"])
        data = open("zrle/%07d_%s_%s_%dx%d.bgrx" % (int(r["ms"]), r["x"], r["y"], w, h), "rb").read()
        step = 4 * max(1, (w * h) // 20000)
        top = collections.Counter(data[i:i + 3] for i in range(0, len(data), step)).most_common(3)
        colours = " ".join(f"{c[2]:02x}{c[1]:02x}{c[0]:02x}" for c, _ in top)
        events.append((int(r["ms"]), "Z", f"{r['x']},{r['y']} {w}x{h}  colours {colours}"))
    for r in rows("index.tsv"):
        events.append((int(r["ms"]), "A",
                       f"{r['encoding']} {r['x']},{r['y']} {r['w']}x{r['h']} len {r['compressed']}  {r['start'][:28]}"))
    for t, kind, text in sorted(events):
        print(f"{t:>6} {kind} {text}")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Prototype decoder for what is known of Apple's encoding 1011 (see the
spike note, docs/superpowers/spikes/2026-11-13-mac-screen-encodings.md),
checked against the ZRLE recording of the same screen.

Run it inside a `screen_probe --capture` folder: `python3 -I decode1011.py`.

For every distinct full-screen 1011 rectangle it parses part A (the layout)
into runs of 16x8 cells, then checks each run against the cells ZRLE showed:
a white run must be white, a run "as above" must repeat the row above, a
flat run must be one colour, and so on. It then reads flat colours from part
B in order and compares them. It learns the shared-screen icon's part B
entries first, from frames with nothing else on the screen. It stops a frame
at the first code it doesn't know and says where.

Pass -v to print each frame's runs.
"""
import bisect
import csv
import sys

W, H = 1920, 1080
CW, CH = 16, 8
COLS, ROWS = W // CW, (H + CH - 1) // CH
CELLS = COLS * ROWS

NEW, ABOVE, WHITE, DETAIL = 0b1000001, 0b0100001, 0b0001000, 0b1011000
NAMES = {NEW: "new", ABOVE: "above", WHITE: "white", DETAIL: "detail"}
# Bits in the shared-screen icon's top cell's part B entry (with its 00),
# from the captures of macOS 26 (see the spike note); the bottom cell's
# entry is the rest, 124 bits.
ICON_SPLIT = 148
# What ends part B: 0110 1101, then zeros to a byte.
END = "01101101"


class Bits:
    def __init__(self, data):
        self.s = "".join(f"{b:08b}" for b in data)
        self.i = 0

    def take(self, n):
        if self.i + n > len(self.s):
            raise EOFError(f"ran out at bit {self.i}")
        v = int(self.s[self.i:self.i + n], 2) if n else 0
        self.i += n
        return v

    def peek(self, n=1):
        return self.s[self.i:self.i + n]


class Unknown(Exception):
    pass


def parse_a(data):
    """Part A as [(code, cells)], using the run code from the spike note."""
    b = Bits(data)
    runs, total, flag_next = [], 0, True
    while total < CELLS:
        if flag_next:
            b.take(1)  # the bit before each code; its meaning isn't settled
        at = b.i
        code = b.take(7)
        if code not in NAMES:
            raise Unknown(f"code {code:07b} at bit {at}, after {total} cells")
        if b.peek() == "1":
            b.take(1)
            k = b.take(3)
            if k != 7:
                count, flag_next = k + 2, True
            else:
                if b.take(1) != 1:
                    raise Unknown(f"run escape 1111 0 at bit {b.i - 1}")
                if b.take(1) == 0:
                    count, flag_next = b.take(6) + 9, True
                else:
                    r = b.take(6)
                    count, flag_next = 64 * b.take(9) + r + 9, False
        else:
            count, flag_next = 1, True  # the 0 is the next code's bit
        runs.append((code, count))
        total += count
    return runs, total, b.i


def screen_cells(frame):
    """Each 16x8 cell's distinct colours, as a frozenset of (r, g, b)."""
    out = []
    for cy in range(ROWS):
        for cx in range(COLS):
            colours = set()
            for y in range(cy * CH, min(cy * CH + CH, H)):
                row = frame[(y * W + cx * CW) * 4:(y * W + cx * CW + CW) * 4]
                colours.update((row[i + 2], row[i + 1], row[i]) for i in range(0, CW * 4, 4))
            out.append(frozenset(colours))
    return out


def check(runs, cells):
    """Problems with the runs against the screen's cells. A run "as above"
    takes the colour of the cell above its first cell, for all its cells."""
    problems, at = [], 0
    for code, count in runs:
        if code == ABOVE and (at < COLS or len(cells[at - COLS]) != 1):
            problems.append(f"cell {at}: as above, but the cell above isn't flat")
        want = cells[at - COLS] if code == ABOVE and at >= COLS else cells[at]
        for c in range(at, min(at + count, CELLS)):
            col = cells[c]
            if code == WHITE and col != {(255, 255, 255)}:
                problems.append(f"cell {c} white but {sorted(col)[:3]}")
            elif code in (NEW, ABOVE) and col != want:
                problems.append(f"cell {c} should be {sorted(want)[:1]} but is {sorted(col)[:3]}")
        at += count
    return problems


def ycc(r, g, b):
    return (0.299 * r + 0.587 * g + 0.114 * b,
            128 - 0.168736 * r - 0.331264 * g + 0.5 * b,
            128 + 0.5 * r - 0.418688 * g - 0.081312 * b)


def colours_in_b(data, runs, cells, blobs):
    """Reads part B's entries for NEW and DETAIL runs, in order, and compares
    each colour with the run's cell. A NEW entry is 00 and a 20-bit colour,
    or 01 for the colour of the most recent flat run (NEW or ABOVE; white and
    detail blocks don't count). Only 01 has been seen; the decoder keeps a
    move-to-front list so 10 and 11 would read as the second and third, if
    they turn up. A DETAIL entry is skipped when it
    matches one already seen (the shared-screen icon's two cells); otherwise
    reading stops."""
    b = Bits(data)
    lines, at = [], 0
    grid = [None] * CELLS  # decoded (y, cb, cr) per cell, "white" or "detail"
    recent = []  # move-to-front: flat colours of NEW and ABOVE runs
    for code, count in runs:
        colour = None
        if code == DETAIL:
            blob = next((x for x in blobs if b.s.startswith(x, b.i)), None)
            if blob is None:
                lines.append(f"  cell {at}: detail block, not one seen before; part B reading stops")
                return lines, False
            b.i += len(blob)
            colour = "detail"
        elif code == WHITE:
            colour = "white"
        elif code == ABOVE:
            colour = grid[at - COLS] if at >= COLS else None
        elif code == NEW:
            prefix = b.take(2)
            if prefix == 0b00:
                colour = (b.take(8), b.take(6), b.take(6))
            elif prefix - 1 < len(recent):
                colour = recent[prefix - 1]
            else:
                lines.append(f"  cell {at}: {prefix:02b} but only {len(recent)} recent")
                return lines, False
            if not isinstance(colour, tuple):
                lines.append(f"  cell {at}: {prefix:02b} gives {colour}, not a colour")
                return lines, False
            y, cb, cr = colour
            want = ycc(*next(iter(cells[at])))
            ok = abs(y - 1 - want[0]) <= 2 and abs(cb * 4 - want[1]) <= 6 and abs(cr * 4 - want[2]) <= 6
            lines.append(f"  cell {at}: {prefix:02b} Y {y - 1} Cb {cb * 4} Cr {cr * 4}"
                         f" vs {want[0]:.0f} {want[1]:.0f} {want[2]:.0f} {'ok' if ok else 'MISMATCH'}")
            if not ok:
                return lines, False
        if isinstance(colour, tuple):
            if colour in recent:
                recent.remove(colour)
            recent.insert(0, colour)
        for c in range(at, min(at + count, CELLS)):
            grid[c] = colour
        at += count
    rest = b.s[b.i:]
    end = rest.rstrip("0")
    if end != END:
        lines.append(f"  part B: {len(rest)} bits left after the entries: {rest[:48]}")
        return lines, False
    return lines, True


def icon_blob(data, runs):
    """From a frame whose only part B entries are one colour and the icon,
    the icon's bits (with its 00): everything between the colour and the
    terminator."""
    if [c for c, _ in runs if c in (NEW, DETAIL)][:2] != [NEW, DETAIL]:
        return None
    if sum(1 for c, _ in runs if c == NEW) != 1 or [c for c, _ in runs].count(DETAIL) < 1:
        return None
    s = "".join(f"{x:08b}" for x in data)
    end = s.rstrip("0")
    if not end.endswith(END):
        return None
    return s[22:len(end) - len(END)]


def full_screen_pieces():
    """(row, name, data) for each distinct full-screen 1011 rectangle."""
    previous = None
    for r in csv.DictReader(open("index.tsv"), delimiter="\t"):
        if r["encoding"] != "1011" or r["w"] != "1920" or r["h"] != "1080":
            continue
        name = "%05d_1011_0_0_1920x1080.bin" % int(r["piece"])
        data = open(name, "rb").read()
        if data != previous:
            yield r, name, data
        previous = data


def learn_icons():
    """The icon's two part B entries, from every frame whose only entries are
    one colour and the icon. Each cell has its own entry; the split was found
    where another frame put an entry between them (ICON_SPLIT)."""
    blobs = []
    for _, name, data in full_screen_pieces():
        offset = int.from_bytes(data[4:6], "big")
        try:
            runs, _, _ = parse_a(data[6:offset])
        except (Unknown, EOFError):
            continue
        blob = icon_blob(data[offset:], runs)
        if blob and blob[:ICON_SPLIT] not in blobs:
            blobs.extend([blob[:ICON_SPLIT], blob[ICON_SPLIT:]])
            print(f"learned an icon ({len(blob)} bits) from {name}")
    return blobs


def main():
    verbose = "-v" in sys.argv
    frame = bytearray(W * H * 4)
    history = []
    for r in csv.DictReader(open("zrle/index.tsv"), delimiter="\t"):
        x, y, w, h = (int(r[k]) for k in ("x", "y", "w", "h"))
        data = open("zrle/%07d_%d_%d_%dx%d.bgrx" % (int(r["ms"]), x, y, w, h), "rb").read()
        for row in range(h):
            at = ((y + row) * W + x) * 4
            frame[at:at + w * 4] = data[row * w * 4:(row + 1) * w * 4]
        history.append((int(r["ms"]), bytes(frame)))
    times = [t for t, _ in history]

    previous, tally = None, {"parsed": 0, "layout ok": 0, "values ok": 0, "unknown": 0}
    blobs = learn_icons()
    for r in csv.DictReader(open("index.tsv"), delimiter="\t"):
        if r["encoding"] != "1011" or r["w"] != "1920" or r["h"] != "1080":
            continue
        name = "%05d_1011_0_0_1920x1080.bin" % int(r["piece"])
        data = open(name, "rb").read()
        if data == previous:
            continue
        previous = data
        offset = int.from_bytes(data[4:6], "big")
        # ZRLE trails 1011 slightly: take its latest update within 300 ms
        # after, which may be the next screen if it changes that fast.
        i = max(0, bisect.bisect_right(times, int(r["ms"]) + 300) - 1)
        cells = screen_cells(history[i][1])
        try:
            runs, total, used = parse_a(data[6:offset])
        except (Unknown, EOFError) as e:
            tally["unknown"] += 1
            print(f"{r['ms']:>6} {name}: stopped: {e}")
            continue
        tally["parsed"] += 1
        problems = check(runs, cells)
        left = (offset - 6) * 8 - used
        status = "layout ok" if not problems else f"{len(problems)} problems, first: {problems[0]}"
        if not problems:
            tally["layout ok"] += 1
        print(f"{r['ms']:>6} {name}: {len(runs)} runs, {total} cells, {left} bits left in part A; {status}")
        if verbose:
            at = 0
            for code, count in runs:
                print(f"     {at:>5}+{count:<5} {NAMES[code]}")
                at += count
        lines, ok = colours_in_b(data[offset:], runs, cells, blobs)
        if ok:
            tally["values ok"] += 1
        if verbose or not ok:
            for line in lines:
                print(line)
    print(tally)


if __name__ == "__main__":
    main()

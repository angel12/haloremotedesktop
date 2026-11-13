#!/usr/bin/env python3
"""Prototype decoder for what is known of Apple's encoding 1011 (see the
spike note, docs/superpowers/spikes/2026-11-13-mac-screen-encodings.md),
checked against the ZRLE recording of the same screen.

Run it inside a `screen_probe --capture` folder: `python3 -I decode1011.py`.

For every distinct full-screen 1011 rectangle it parses part A (the layout)
into runs of 8x8 halves (two to each 16x8 cell), then checks each against the
halves ZRLE showed: a white half must be white, an "above" half must repeat
the half above, a mask must have two colours, a "same" run must repeat the
half before it, and so on. It then reads flat colours from part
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

HCOLS = W // 8          # 8x8 halves to a row
HALVES = HCOLS * ROWS   # in scan order: row of halves by row of halves

# Half codes: the 3 bits after the bit before each code.
H_WHITE, H_SAME, H_ABOVE, H_MASK, H_NEW, H_DETAIL = 0b000, 0b001, 0b010, 0b011, 0b100, 0b101
NAMES = {H_WHITE: "white", H_SAME: "same", H_ABOVE: "above", H_MASK: "mask",
         H_NEW: "new", H_DETAIL: "detail"}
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
    """Part A as [(half code, halves)]. Each 16x8 cell is two 8x8 halves in
    scan order; each half has a code (a bit, then 3 bits; see the spike
    note). "same" repeats the half before it, for a count of halves coded with
    the run code: nothing for 1; 1kkk for m = k + 2; 1111 10 and 6 bits for
    m - 9; 1111 11, a 6-bit r, a half bit x and an 8-bit q for
    m = 64q + r + 9. A count of m covers 2m - 1 halves (+ x)."""
    b = Bits(data)
    runs, total, flag_next, prev, forced = [], 0, True, None, False
    while total < HALVES:
        flag = b.take(1) if flag_next else None
        if forced:
            flag, forced = None, False  # always 1 after a run of 2-8
        at = b.i
        code = b.take(3)
        if code == H_WHITE and flag == 1:
            # 1 000: after white or the icon's left half, the same again
            # (once); after anything else, a new colour from part B.
            if prev in (H_WHITE, H_DETAIL):
                runs.append((H_SAME, 1))
                total, flag_next = total + 1, True
                continue
            code = H_NEW
        if code == H_SAME:
            if b.peek() == "1":
                b.take(1)
                k = b.take(3)
                if k != 7:
                    halves, flag_next, forced = 2 * (k + 2) - 1, True, True
                else:
                    if b.take(1) != 1:
                        raise Unknown(f"run escape 1111 0 at bit {b.i - 1}")
                    if b.take(1) == 0:
                        halves, flag_next = 2 * (b.take(6) + 9) - 1, True
                    else:
                        r = b.take(6)
                        x = b.take(1)
                        halves, flag_next = 2 * (64 * b.take(8) + r + 9) - 1 + x, False
            else:
                halves, flag_next = 1, True
            if flag == 1:
                halves += 2  # white twice came as 1 001 (a guess)
            runs.append((H_SAME, halves))
            total += halves
            continue
        if code not in NAMES:
            raise Unknown(f"half code {code:03b} at bit {at}, after {total} halves")
        runs.append((code, 1))
        total, flag_next, prev = total + 1, True, code
        prev = code
    return runs, total, b.i


def screen_halves(frame):
    """Each 8x8 half's pixels, as a tuple of (r, g, b) rows."""
    out = []
    for hy in range(ROWS):
        for hx in range(HCOLS):
            px = []
            for y in range(hy * 8, min(hy * 8 + 8, H)):
                row = frame[(y * W + hx * 8) * 4:(y * W + hx * 8 + 8) * 4]
                px.append(tuple((row[i + 2], row[i + 1], row[i]) for i in range(0, 32, 4)))
            out.append(tuple(px))
    return out


def colours(half):
    return {c for row in half for c in row}


def check(runs, halves):
    """Problems with the runs against the screen's halves."""
    problems, at = [], 0
    for code, count in runs:
        for h in range(at, min(at + count, HALVES)):
            cols = colours(halves[h])
            if code == H_WHITE and cols != {(255, 255, 255)}:
                problems.append(f"half {h}: white but {sorted(cols)[:2]}")
            elif code == H_NEW and len(cols) > 2:
                problems.append(f"half {h}: flat or two colours but {len(cols)} colours")
            elif code == H_ABOVE and (h < HCOLS or halves[h] != halves[h - HCOLS]):
                problems.append(f"half {h}: as above but differs")
            elif code == H_MASK and len(cols) != 2:
                problems.append(f"half {h}: mask but {len(cols)} colours")
            elif code == H_SAME and at > 0 and colours(halves[h]) != colours(halves[at - 1]):
                problems.append(f"half {h}: same as half {at - 1} but differs")
        at += count
    return problems


def ycc(r, g, b):
    return (0.299 * r + 0.587 * g + 0.114 * b,
            128 - 0.168736 * r - 0.331264 * g + 0.5 * b,
            128 + 0.5 * r - 0.418688 * g - 0.081312 * b)


def colours_in_b(data, runs, halves, blobs):
    """Reads part B's entries in scan order and checks them: a new colour is
    00 and a 20-bit colour, or 01 for the most recent flat colour, or 10 and a
    two-colour half (two colours and a row-compressed mask); a black-and-white
    mask is 00, six 0 bits and 64 bits (1 for white); a detail block's entry
    (one per cell) is skipped when it matches one already seen."""
    b = Bits(data)
    lines, at, recent, last_flat = [], 0, [], None
    for code, count in runs:
        if code == H_DETAIL:
            if at % 2 == 0:
                blob = next((x for x in blobs if b.s.startswith(x, b.i)), None)
                if blob is None:
                    lines.append(f"  half {at}: detail block, not one seen before; part B reading stops")
                    return lines, False
                b.i += len(blob)
        elif code == H_NEW and b.peek(2) == "10":
            # A two-colour half: background, foreground, a byte with a 0 for
            # each row holding foreground, then 8 bits for each such row
            # (0 for foreground).
            b.take(2)
            bg, fg = (b.take(8), b.take(6), b.take(6)), (b.take(8), b.take(6), b.take(6))
            rows = f"{b.take(8):08b}"
            got = "".join(f"{b.take(8):08b}" if r == "0" else "11111111" for r in rows)
            px = [c for row in halves[at] for c in row]
            fg_px = {c for c, bit in zip(px, got) if bit == "0"}
            bg_px = {c for c, bit in zip(px, got) if bit == "1"}
            near = lambda c, v: (abs(v[0] - 1 - ycc(*c)[0]) <= 2 and abs(v[1] * 4 - ycc(*c)[1]) <= 6
                                 and abs(v[2] * 4 - ycc(*c)[2]) <= 6)
            ok = (len(fg_px) == 1 and len(bg_px) == 1 and near(next(iter(fg_px)), fg)
                  and near(next(iter(bg_px)), bg))
            lines.append(f"  half {at}: two colours, rows {rows} {'ok' if ok else 'MISMATCH'}")
            if not ok:
                return lines, False
            last_flat = None
        elif code == H_NEW:
            prefix = b.take(2)
            if prefix == 0b00:
                colour = (b.take(8), b.take(6), b.take(6))
            elif prefix == 0b01 and recent:
                colour = recent[0]
            else:
                lines.append(f"  half {at}: part B prefix {prefix:02b} for a new colour, not known; stops")
                return lines, False
            y, cb, cr = colour
            want = ycc(*next(iter(colours(halves[at]))))
            ok = abs(y - 1 - want[0]) <= 2 and abs(cb * 4 - want[1]) <= 6 and abs(cr * 4 - want[2]) <= 6
            lines.append(f"  half {at}: {prefix:02b} Y {y - 1} Cb {cb * 4} Cr {cr * 4}"
                         f" vs {want[0]:.0f} {want[1]:.0f} {want[2]:.0f} {'ok' if ok else 'MISMATCH'}")
            if not ok:
                return lines, False
            last_flat = colour
        elif code == H_MASK:
            prefix, header = b.take(2), b.take(6)
            if prefix != 0 or header != 0:
                lines.append(f"  half {at}: mask entry {prefix:02b} {header:06b}, not known; stops")
                return lines, False
            bits = f"{b.take(64):064b}"
            want = "".join("1" if c == (255, 255, 255) else "0" for row in halves[at] for c in row)
            ok = bits == want
            lines.append(f"  half {at}: mask {bits[:16]}... {'ok' if ok else 'MISMATCH vs ' + want[:16]}")
            if not ok:
                return lines, False
            last_flat = None
        elif code == H_ABOVE:
            cols = colours(halves[at - HCOLS]) if at >= HCOLS else set()
            last_flat = None
        if code == H_NEW and last_flat is not None:
            if last_flat in recent:
                recent.remove(last_flat)
            recent.insert(0, last_flat)
        at += count
    rest = b.s[b.i:]
    if rest.rstrip("0") != END:
        lines.append(f"  part B: {len(rest)} bits left after the entries: {rest[:48]}")
        return lines, False
    return lines, True


def icon_blob(data, runs):
    """From a frame whose only part B entries are one colour and the icon,
    the icon's bits (with its 00): everything between the colour and the
    terminator."""
    kinds = [c for c, _ in runs if c in (H_NEW, H_MASK, H_DETAIL)]
    if kinds[:2] != [H_NEW, H_DETAIL] or kinds.count(H_NEW) != 1 or H_MASK in kinds:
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
        halves = screen_halves(history[i][1])
        try:
            runs, total, used = parse_a(data[6:offset])
        except (Unknown, EOFError) as e:
            tally["unknown"] += 1
            print(f"{r['ms']:>6} {name}: stopped: {e}")
            continue
        tally["parsed"] += 1
        problems = check(runs, halves)
        left = (offset - 6) * 8 - used
        status = "layout ok" if not problems else f"{len(problems)} problems, first: {problems[0]}"
        if not problems:
            tally["layout ok"] += 1
        print(f"{r['ms']:>6} {name}: {len(runs)} runs, {total} halves, {left} bits left in part A; {status}")
        if verbose:
            at = 0
            for code, count in runs:
                print(f"     half {at:>5}+{count:<5} {NAMES[code]}")
                at += count
        lines, ok = colours_in_b(data[offset:], runs, halves, blobs)
        if ok:
            tally["values ok"] += 1
        if verbose or not ok:
            for line in lines:
                print(line)
    print(tally)


if __name__ == "__main__":
    main()

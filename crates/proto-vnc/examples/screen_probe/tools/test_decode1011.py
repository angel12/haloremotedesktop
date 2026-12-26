"""Regression tests for the encoding-1011 capture tools."""
import io
import os
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path

import decode1011 as d
import reconstruct1011 as reconstruction


class CaptureTests(unittest.TestCase):
    def test_full_updates(self):
        with tempfile.TemporaryDirectory() as folder:
            cwd = os.getcwd()
            os.chdir(folder)
            try:
                layout = bytes(65536)
                full = b"\x00\x07\x11\x01\x00\x06" + layout + b"values"
                bodies = [b"\x01" + full[1:], b"\x02" + full[1:], b"\x00",
                          bytes(6), bytes(5) + b"\x07", full, full]
                with open("index.tsv", "w") as index:
                    print("piece\tencoding\tx\ty\tw\th", file=index)
                    for i, body in enumerate(bodies):
                        print(f"{i}\t1011\t0\t0\t1920\t1080", file=index)
                        Path(f"{i:05d}_1011_0_0_1920x1080.bin").write_bytes(body)
                with redirect_stderr(io.StringIO()) as errors:
                    pieces = list(d.full_screen_pieces())
                self.assertEqual(len(pieces), 1)
                self.assertEqual(pieces[0][2:], (layout, b"values", bytes([7, 17])))
                self.assertIn("short full update header", errors.getvalue())
                self.assertEqual(errors.getvalue().count("invalid part B offset"), 2)
            finally:
                os.chdir(cwd)

    def test_repeated_mask_checks_pixel_positions(self):
        black, white = (0, 0, 0), (255, 255, 255)
        mask = ((black, white) * 4,) * 8
        swapped = ((white, black) * 4,) * 8
        runs = [(d.H_MASK, 1), (d.H_SAME, 2)]
        self.assertEqual(d.check(runs, [mask, mask, swapped]),
                         ["half 2: same as half 0 but differs"])

    def test_repeated_detail_uses_each_blocks_precision(self):
        # Unchanged chroma, zero DC delta, +1 at AC position 1, end of block.
        entry = "00" + "010" + "0010"
        bits = "010" + entry + "011" + entry + d.END
        data = int(bits, 2).to_bytes(4, "big")
        runs = [(d.H_DETAIL, 1), (d.H_SAME, 1)]
        halves = reconstruction.rebuild(data, runs, (1, 17))
        self.assertNotEqual(halves[0], halves[1])
        self.assertEqual(reconstruction.rebuild(data, runs, (17, 1)), halves[::-1])
        self.assertEqual(d.check(runs, halves), [])
        self.assertTrue(d.colours_in_b(data, runs, halves)[1])

    def test_detail_repeats_stop_at_next_kind(self):
        gray = (((128, 128, 128),) * 8,) * 8
        white = (((255, 255, 255),) * 8,) * 8
        runs = [(d.H_DETAIL, 1), (d.H_SAME, 1), (d.H_SAME, 1),
                (d.H_WHITE, 1), (d.H_SAME, 1)]
        self.assertEqual(d.check(runs, [gray, white, gray, white, gray]),
                         ["half 4: same as half 3 but differs"])


if __name__ == "__main__":
    unittest.main()

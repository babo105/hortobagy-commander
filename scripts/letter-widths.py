#!/usr/bin/env python3
"""Writes plugins/kit/src/widths.bin: how wide the letters of the usual fonts are, in 1/200 of their size.

The plugins need it to break lines, as they cannot see the fonts of the computer. The widths are those of the
Liberation fonts, which are the same as those of Arial and Times New Roman. Needs fonttools and fontconfig.
"""
import pathlib
import subprocess
from fontTools.ttLib import TTFont

# The same ranges are in plugins/kit/src/font.rs.
RANGES = [(0x20, 0x530), (0x2010, 0x2060), (0x20A0, 0x20C0), (0x2100, 0x2130), (0x2190, 0x2200)]
out = bytearray()
for family, style in [("Sans", "Regular"), ("Sans", "Bold"), ("Serif", "Regular"), ("Serif", "Bold")]:
    match = f"Liberation {family}:style={style}"
    file = subprocess.check_output(["fc-match", "-f", "%{file}", match], text=True)
    assert f"Liberation{family}-{style}" in file, file
    font = TTFont(file)
    names, widths, size = font.getBestCmap(), font["hmtx"], font["head"].unitsPerEm
    for a, b in RANGES:
        for c in range(a, b):
            w = widths[names[c]][0] / size if c in names else 0.6
            out.append(min(255, round(w * 200)))
target = pathlib.Path(__file__).parent.parent / "plugins/kit/src/widths.bin"
target.write_bytes(out)
print(target, len(out))

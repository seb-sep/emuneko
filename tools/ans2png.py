#!/usr/bin/env python3
"""Render a --dump ANSI file to PNG the way a terminal would show it:
each cell is CW x CH pixels, top half = fg color, bottom half = bg color.
Usage: ans2png.py in.ans out.png [cell_w cell_h]"""
import re, struct, sys, zlib

src = open(sys.argv[1], encoding="utf-8").read()
out = sys.argv[2]
CW, CH = (int(sys.argv[3]), int(sys.argv[4])) if len(sys.argv) > 4 else (8, 16)
tok = re.compile(r"\x1b\[([0-9;]*)m|(\n)|(.)", re.S)
rows, row = [], []
fg = bg = (0, 0, 0)
for m in tok.finditer(src):
    if m.group(1) is not None:
        p = [int(x) for x in m.group(1).split(";") if x] or [0]
        i = 0
        while i < len(p):
            if p[i] == 0: fg = bg = (0, 0, 0); i += 1
            elif p[i] in (38, 48) and p[i+1] == 2:
                c = tuple(p[i+2:i+5]); i += 5
                if p[i-5] == 38: fg = c
                else: bg = c
            else: i += 1
    elif m.group(2):
        rows.append(row); row = []
    else:
        ch = m.group(3)
        row.append((fg, bg) if ch == "▀" else (bg, bg))
if row: rows.append(row)
W = max(len(r) for r in rows) * CW
H = len(rows) * CH
raw = bytearray()
for r in rows:
    for half in (0, 1):
        line = bytearray()
        for top, bot in r:
            line += bytes(top if half == 0 else bot) * CW
        line += b"\0\0\0" * (W // 3 * 3 // 3 - len(line) // 3) if len(line) < W * 3 else b""
        for _ in range(CH // 2):
            raw += b"\0" + line
def chunk(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")
open(out, "wb").write(png)
print(f"{out}: {W}x{H}")

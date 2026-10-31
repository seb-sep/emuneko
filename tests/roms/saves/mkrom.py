#!/usr/bin/env python3
"""Turn a raw test-ROM binary into a GBA ROM: fill in the cartridge header
(title, game code, fixed byte, checksum).

The Nintendo logo area (0x04-0x9F) is left as zeros: emulators with an HLE
BIOS (mGBA's default) don't check it, and leaving it out keeps these ROMs
free of Nintendo's logo bitmap. Real hardware (or a real BIOS) refuses them.

usage: mkrom.py IN.bin OUT.gba TITLE GAMECODE
"""
import sys

code = bytearray(open(sys.argv[1], "rb").read())
assert len(sys.argv[4]) == 4
code[0x04:0xA0] = bytes(0x9C)  # logo: intentionally blank
code[0xA0:0xAC] = sys.argv[3].encode().ljust(12, b"\0")[:12]  # title
code[0xAC:0xB0] = sys.argv[4].encode()  # game code (not in mGBA's table)
code[0xB0:0xB2] = b"01"  # maker
code[0xB2] = 0x96  # fixed value
code[0xB3:0xBD] = bytes(10)
code[0xBD] = (-(sum(code[0xA0:0xBD]) + 0x19)) & 0xFF  # header checksum
while len(code) % 4:
    code.append(0)
open(sys.argv[2], "wb").write(code)

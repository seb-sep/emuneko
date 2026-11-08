# sramcount

A tiny SNES homebrew written for emuneko's tests: a boot counter kept in
battery-backed SRAM. On every boot it reads the counter at `$70:0000`
(initializing it, with a `$A5` marker at `$70:0001`, if the marker is
missing), adds one, and shows the result with HDMA as the backdrop color:

- top half: always blue;
- bottom half: by `count & 3` — 1 green, 2 yellow, 3 magenta, 0 (4, 8, ...)
  red.

So a fresh save shows green, and each reload moves one step along. The
`.sav` is 2 KiB: byte 0 the count, byte 1 `0xA5`.

`sramcount.sfc` is a 32 KiB LoROM (header at `$00:FFC0`: map mode `$20`,
cart type `$02` ROM+RAM+battery, SRAM size 2 KiB, valid checksum). It's
generated, without an assembler, by `mkrom.py` (the 65816 code is
hand-encoded in it, one commented instruction per line):

    python3 mkrom.py sramcount.sfc

License: `mkrom.py` and `sramcount.sfc` were written for emuneko and are
dedicated to the public domain (CC0 1.0); they contain no third-party code
or data.

# flashcount

A tiny GBA homebrew written for emuneko's tests: a boot counter kept in
Flash save memory. On every boot it reads the counter, erases the sector,
writes counter + 1, verifies it, and draws one bar per previous boot:

- green bars (top half): bank 0 counter, i.e. a fresh `.sav` shows no bars,
  the second boot one bar, the third two;
- yellow bars (bottom half, `flashcount_128k.gba` only): the same counter in
  bank 1, which exercises Flash 128K bank switching;
- a red screen means a write didn't verify.

| ROM | Save type | ID string in ROM |
|---|---|---|
| `flashcount_64k.gba` | Flash 64K | `FLASH512_V131` |
| `flashcount_128k.gba` | Flash 128K | `FLASH1M_V103` |

The game codes (`ZFCE`, `ZFCF`) aren't in mGBA's override table, so the
save type comes from the ROM string sniff (or from the `.sav` size later).

Rebuild with `./build.sh` (clang with the ARM target, plus rust-lld and
rust-objcopy from `rustup component add llvm-tools`). The header's Nintendo
logo is left blank on purpose (see `mkrom.py`), so the ROMs only boot in
emulators with an HLE BIOS, like emuneko's default.

License: the source (`flashcount.s`, `link.ld`, `mkrom.py`, `build.sh`) and
the ROMs were written for emuneko and are dedicated to the public domain
(CC0 1.0); they contain no third-party code or data.

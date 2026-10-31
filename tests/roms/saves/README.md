# Save test ROMs

Homebrew GBA ROMs written for emuneko's save tests
(`src/cores/gba/tests_roms.rs`). Each one, on every boot:

1. reads a boot counter from save memory (none on a blank save),
2. verifies every byte the previous boot wrote (or that a blank save reads
   0xFF),
3. writes counter + 1 and a pattern derived from it over the whole chip,
4. verifies that, and shows green with one white bar per boot (red on
   failure, blue while running).

The result is also machine-readable: `struct report` (see `common.h`) at
0x02000000 (EWRAM) holds a magic (`EMUT`), the state (running / pass /
fail), the counter before and after, the failing step, offset and values,
the flash chip ID, and how many busy reads the polling loops saw. The tests
read it over the bus.

| ROM | Save | ID string | Exercises |
|---|---|---|---|
| `sram.gba` | SRAM 32K | `SRAM_V113` | byte reads/writes over 32K; with a forced RTC, the 16-byte trailer |
| `flash64.gba` | Flash 64K | `FLASH512_V131` | chip ID (Panasonic), chip erase, byte program with busy polling, sector erase |
| `flash128.gba` | Flash 128K | `FLASH1M_V103` | the above in both banks, bank switching (0xB0), Sanyo ID |
| `flash128_nostr.gba` | Flash 128K | none | autodetected as 64K, grown to 128K by the first bank switch |
| `eeprom512.gba` | EEPROM 512B | `EEPROM_V124` | DMA3 protocol, 6-bit addresses, write busy polling |
| `eeprom8k.gba` | EEPROM 8K | `EEPROM_V124` | 14-bit addresses: starts as 512B (the string doesn't say which), grows to 8K |
| `eeprom8k_nostr.gba` | EEPROM 8K | none | autodetected on the first DMA, then grown to 8K |

The data at save offset `i` after boot `n` is
`(i*31 + n*17 + (i>>8)*7) & 0xFF`, after a header holding `n`
(little-endian) and `EMUS` / `EMUF` / `EMUE`; flash keeps the header (plus
the bank number) in sector 0 of each bank and uses `n + bank*0x55` for the
pattern. The game codes (`ZS?E`) aren't in mGBA's override table, so the
type comes from the ID string, the `.sav` size, or autodetection.

## Building

`cargo test` uses the committed `.gba` files; rebuilding needs clang with
the ARM target plus rust-lld and rust-objcopy (`rustup component add
llvm-tools`):

```sh
./build.sh
```

Sources: `common.h` (report, pattern, screen), `sram.c`, `flash.c`
(`-DBANKS=1|2`), `eeprom.c` (`-DADDR_BITS=6|14`), `crt0.s` (entry, stacks,
.bss), `link.ld`, and `mkrom.py` (cartridge header). The header's Nintendo
logo is left blank on purpose, so the ROMs only boot in emulators with an
HLE BIOS, like emuneko's default.

To write a new test ROM, see
[docs/gba-test-roms.md](../../../docs/gba-test-roms.md).

## License

The source and the ROMs were written for emuneko and are dedicated to the
public domain (CC0 1.0); they contain no third-party code or data.

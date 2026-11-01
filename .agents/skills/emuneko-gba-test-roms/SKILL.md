---
name: emuneko-gba-test-roms
description: "Write, build and wire up homebrew GBA test ROMs (freestanding C, clang plus rust-lld) for emuneko's mGBA core, with a RAM report block cargo tests read. Use for making a GBA test ROM, adding a save or hardware test ROM, or extending tests/roms. Not for running commercial ROMs."
metadata:
  version: '1.0'
---

# emuneko GBA test ROMs

Paths are relative to the repo root. The full guide is `docs/gba-test-roms.md`: read it before writing a new ROM, and treat
`tests/roms/saves/` (C, report block) as the template. `tests/roms/flashcount/` is the older
assembly-only style with no report block; don't copy it for new tests.

## Workflow

1. Write `tests/roms/<suite>/<name>.c` against `common.h`. Add a `KIND_*` and any new
   `STEP_*` values. Call `begin`, `step` before each phase, `CHECK(addr, got, want)`, then `pass`.
2. Add a `rom NAME SRC TITLE CODE [defines]` line to that suite's `build.sh`. Use an unused
   game code like `Z??E` (the save ROMs use `ZS?E`, flashcount uses `ZFC?`) and run `./build.sh`.
3. Mirror any `struct report` change field for field in `Report` in
   `crates/emuneko-core/src/cores/gba/tests_roms.rs`. Add the ROM to `Rom`, `ALL` and `file()`, then write its
   expected save image (`header`, `pattern`, `flash_image`).
4. Test with `run(&mut core)` (it panics on failure or timeout), then `frames(&mut core, SETTLE)`,
   then `assert_file` against the expected image. Give each test its own `tmpdir`.
5. Run `cargo test --workspace`. Run `./build.sh` again and check `git status`: there should
   be no `.gba` changes, which proves the build is reproducible. Commit the `.gba` files with
   their sources (`cargo test` must never need the ARM toolchain).

## Toolchain

There's no devkitARM. The build uses `clang --target=armv4t-none-eabi -mcpu=arm7tdmi -marm -O2
-ffreestanding -nostdlib -fno-builtin`, plus `rust-lld -flavor gnu` and `rust-objcopy` (from
`rustup component add llvm-tools`, in `$(rustc --print sysroot)/lib/rustlib/<host>/bin`), and
then `mkrom.py` to write the header and checksum.

## Gotchas that have bitten us

- The report block is at 0x02000000 with magic `EMUT`. Write `magic` last in `begin` and
  `state` last in `pass`/`fail_at`, and add new fields only at the end.
- `.data` must stay empty (`link.ld` asserts it): use `const` or zero-initialized statics.
  `common.h` has to define `memset`/`memcpy`.
- SRAM and flash at 0x0E000000 take 8-bit access only (`vu8`). EEPROM uses DMA3 with 16-bit
  transfers to 0x0D000000, and 6 or 14 address bits.
- mGBA emulates busy times: flash program takes 650 cycles, erase 30,000 and EEPROM settle
  115,000. Always poll until the chip is ready and count the polls in `busy_polls`.
- With autodetection, the first save access sets the type. A write to 0x0E005555 means
  Flash, any other SRAM-region access (even a read) means SRAM, and a DMA or 16-bit store to
  0x0D... means EEPROM. Growing 64K→128K needs a bank switch (0xB0), and EEPROM 512B→8K needs
  an access past 512 bytes, so do the triggering access first.
- emuneko picks the save type from the `.sav` size first, then mGBA's game-code table, then the
  ROM's ID string (`-DSAVEID="FLASH1M_V103"`, `.saveid` section, 4-byte aligned). Leave the ID
  out to test autodetection.
- mGBA syncs the save about 15 frames after the last write, so wait `SETTLE` (30) frames before
  checking the file.
- The Nintendo logo is blank, so the ROMs boot only with the HLE BIOS (the default) and not
  with `--bios`. Hardware a ROM can't request, such as RTC, is forced from the test with
  `GbaCore::force_rtc()`.
- Everything is CC0. Never add third-party code, BIOS images or commercial ROMs.

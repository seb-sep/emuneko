# Writing GBA test ROMs

emuneko tests its GBA core (mGBA, through `crates/emuneko-core/src/cores/gba/`) with tiny homebrew
ROMs that we write ourselves. A ROM runs a scripted check, writes a result
block into RAM, and the Rust test reads that block over the bus. No pixels are
compared and no human has to look at anything, though each ROM also paints a
pass/fail screen for when you run it by hand.

The existing suite lives in [`tests/roms/saves/`](../tests/roms/saves/README.md)
(SRAM, Flash 64K/128K, EEPROM 512B/8K) and is driven by
`crates/emuneko-core/src/cores/gba/tests_roms.rs`. Copy it when adding a new ROM. The older
[`tests/roms/flashcount/`](../tests/roms/flashcount/README.md) is pure ARM
assembly (one `.s`, variants via `-Wa,--defsym,BANKS=n`) and has no report
block: `tests/gba.rs` checks it through PNG dumps and the `.sav` contents.
Prefer the report-block style for new ROMs.

## Toolchain

Everything comes from the Rust toolchain plus Apple's (or any) clang; no
devkitARM is needed.

```sh
rustup component add llvm-tools   # rust-lld and rust-objcopy
clang --version                   # needs the ARM backend (Apple clang has it)
```

`build.sh` finds `rust-lld`/`rust-objcopy` in
`$(rustc --print sysroot)/lib/rustlib/<host>/bin`. The pipeline per ROM is:

```
clang --target=armv4t-none-eabi -mcpu=arm7tdmi -marm -O2 \
      -ffreestanding -nostdlib -fno-builtin -Wall -Wextra -Werror -c foo.c
clang --target=armv4t-none-eabi -mcpu=arm7tdmi -c crt0.s
rust-lld -flavor gnu -T link.ld crt0.o foo.o -o foo.elf
rust-objcopy -O binary foo.elf foo.bin
python3 mkrom.py foo.bin foo.gba TITLE ZXXE
```

`cargo test` never runs this: the built `.gba` files are committed next to
their sources. Rebuilds must be reproducible: after `./build.sh`, `git
status` should show no changes to the `.gba` files unless you changed a
source.

## Anatomy of a test ROM

| File | Role |
|---|---|
| `crt0.s` | Entry at 0x08000000: branch over the cartridge header (0x04-0xBF), set IRQ/system stacks in IWRAM, zero `.bss`, call `main`. |
| `link.ld` | `.text`/`.rodata` in ROM at 0x08000000, `.bss` in IWRAM. Asserts there's no initialized `.data` (nothing copies it). |
| `common.h` | The report block, the data pattern, the screen helpers (`begin`, `step`, `CHECK`, `pass`, `fail_at`), and `memset`/`memcpy`. |
| `<test>.c` | One translation unit per ROM; build variants with `-D` flags (`-DBANKS=2`, `-DADDR_BITS=14`, `-DSAVEID="..."`). |
| `mkrom.py` | Fills the cartridge header: title, 4-char game code, fixed byte 0x96, header checksum. Leaves the Nintendo logo blank. |
| `build.sh` | One `rom NAME SRC TITLE CODE [defines]` line per ROM. |

### The report block

`struct report` sits at 0x02000000 (start of EWRAM) and is the contract
between the ROM and the Rust test. Keep `common.h` and the `Report` struct in
`tests_roms.rs` field-for-field identical.

```c
struct report {
	uint32_t magic;        /* "EMUT" (0x54554D45) once main() starts */
	uint32_t kind;         /* which ROM */
	uint32_t state;        /* 0 running, 1 pass, 2 fail */
	uint32_t boots_before, boots_after;
	uint32_t fail_step, fail_addr;
	uint32_t id, busy_polls, step, got, want;
};
```

Rules that keep it reliable:

- `begin()` writes `magic` last, and `pass()`/`fail_at()` write `state` last,
  so the test never sees a half-filled report.
- Call `step(STEP_X)` before each phase; on failure `fail_at` records the step,
  the address, and the got/want values, so a failing cargo test prints exactly
  what broke.
- Add fields at the end and bump both sides together.

### Main loop shape

```c
int main(void) {
	begin(KIND_FOO);              /* blue screen, report reset */
	step(STEP_VERIFY_OLD);
	uint32_t n = read_counter();  /* 0 on a blank (0xFF) save */
	verify_previous(n);           /* CHECK(addr, got, want) */
	step(STEP_PROGRAM);
	write_everything(n + 1);
	step(STEP_VERIFY_NEW);
	verify_current(n + 1);
	pass(n + 1);                  /* green + one bar per boot; never returns */
}
```

A boot counter plus a pattern derived from it (`pattern(boot, offset)`) means
every boot both checks the previous boot's data and rewrites the whole chip,
so a single ROM covers fresh saves, reloads and full-size writes.

## Driving it from Rust

The pattern in `tests_roms.rs`:

```rust
let mut core = rom.boot(&sav);   // GbaCore::load(bytes, &sav, None)
let r = run(&mut core);          // step until magic == EMUT && state != 0;
                                 // panics with the whole report on fail/timeout
assert_eq!((r.boots_before, r.boots_after), (n - 1, n));
frames(&mut core, SETTLE);       // mGBA syncs ~15 frames after the last write
assert_file(&sav, &rom.image(n)); // exact bytes, and no .tmp left behind
```

- `report(&core)` reads the block with `GbaCore::bus_read32`; `one_boot`
  wraps the whole sequence above, and `ALL` lists every ROM for the
  loop-over-everything tests.
- `SETTLE = 30` frames covers mGBA's 15-frame write settle; `MAX_FRAMES =
  3000` is generous (programming 128K of flash byte by byte takes about 500).
- Compute the expected save image in Rust (`header`, `pattern`,
  `flash_image`) and compare whole files, not just the counter.
- Use a fresh temp dir per test; tests run in parallel.

## Hardware and mGBA gotchas

These all bit us at least once:

- **Save memory is 8-bit only.** Access SRAM and flash at 0x0E000000 through
  `volatile uint8_t *`. Wider loads and stores don't work on the real bus.
- **Wait for busy chips.** mGBA emulates flash program (650 cycles) and erase
  (30,000 cycles) times and EEPROM write settling (115,000 cycles). Poll until the byte reads
  back (flash) or bit 0 reads 1 (EEPROM), and count the busy reads in
  `busy_polls`. A ROM that reads back immediately fails, which is exactly why
  jsmolka's flash test fails on mGBA.
- **The first save access picks the type** when nothing else does: a write to
  0x0E005555 means Flash, any other SRAM-region access (including a read)
  means SRAM, a DMA or 16-bit store to 0x0D000000 means EEPROM
  (`memory.c`/`dma.c` in mGBA). Tests of autodetection
  (`*_nostr` ROMs) must make the first access the one you want detected.
- **Growth needs a trigger.** Flash 64K only becomes 128K when the game
  switches to bank 1 (command 0xB0), and EEPROM 512B only becomes 8K when
  addressed past 512 bytes. Do that access first if you're testing growth.
- **Pick the type source on purpose.** emuneko chooses the type from, in
  order: an existing `.sav`'s size, mGBA's game-code table, then the save
  library ID string in the ROM (`FLASH1M_V103`, `SRAM_V113`, ...). Use game
  codes like `Z??E` that aren't in `src/gba/overrides.c`, add the ID string
  with `-DSAVEID="..."` (placed in the `.saveid` section, 4-byte aligned), or
  leave it out to test autodetection.
- **EEPROM goes through DMA3.** 16-bit transfers to 0x0D000000: 2 command
  bits, then 6 (512B) or 14 (8K) address bits, then 64 data bits and a stop
  bit for writes. Reads return 4 junk bits then 64 data bits.
- **No initialized globals.** `crt0.s` doesn't copy `.data`, and the linker
  script asserts it's empty. Use `const` (lands in ROM) or zero-initialized
  statics (`.bss`).
- **Provide `memset`/`memcpy`.** clang emits calls to them for struct copies
  and loops even with `-fno-builtin`; `common.h` defines them.
- **The logo is blank on purpose.** The ROMs carry no Nintendo bitmap, so
  they only boot with an HLE BIOS (mGBA's default, emuneko's default). They
  won't boot with `--bios` pointing at a real BIOS, or on hardware.
- **Forcing hardware** like RTC isn't possible from the ROM: do it in the
  test with `GbaCore::force_rtc()` (a `GBACartridgeOverride` with `HW_RTC`),
  as `rtc_trailer_is_written_and_read_back` does.

## Adding a ROM: checklist

1. Write `tests/roms/<suite>/<name>.c` using `common.h`; add a `KIND_*` and any
   new `STEP_*` values.
2. Add a `rom ...` line to `build.sh` with a unique title and an unused
   `Z??E` game code (the save ROMs use `ZS?E`, flashcount `ZFC?`); run `./build.sh` and commit the `.gba` with its source.
3. Mirror any report changes in `tests_roms.rs`, add the ROM to the `Rom`
   enum, and write its expected-image function.
4. Add or extend a cargo test; `cargo test --workspace` passes.
5. Run `./build.sh` again and confirm `git status` shows no `.gba` changes
   (reproducible build).
6. Optional: run it by hand to see the screen,
   `cargo run --release -- tests/roms/<suite>/<name>.gba --save /tmp/x.sav`.

## License

Test ROMs and their sources are written for emuneko and dedicated to the
public domain (CC0 1.0). Don't add third-party code, BIOS images, or
commercial ROMs to the repo.

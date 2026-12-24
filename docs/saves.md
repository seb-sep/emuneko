# Battery Saves

Battery saves are the cartridge memory a game writes to keep progress (GBA SRAM,
Flash and EEPROM; NES battery-backed PRG-RAM; SNES and Genesis cartridge SRAM;
PS1 memory card 1; NDS save memory), as opposed to emulator snapshots. They work
the same way for every core, through `crates/emuneko-core/src/saves/`:

- **Where:** with `play`, in the game's library folder next to its ROM
  (`save.sav`); detached, nowhere (the `Detached` store). The file is the raw
  save memory, the format other emulators and flash carts use, so existing saves
  can be dropped in.
- **Who does what:** the frontend opens a `Battery` on a `FileStore` (or
  `Detached`) and hands it to the core at load; the core reads the stored save
  from it and gives it the save memory whenever that's consistent (the core
  knows when), and once more when it's dropped (on every path out: `q`/Esc,
  Ctrl-C, an error). Cores never see paths or files.
- **Atomic:** a write is `save.sav.tmp` with the exact bytes, fsync, rename over
  `save.sav`, fsync the directory. A crash or power loss leaves the previous
  save or the new one, never a half-written file. The flip side: if emuneko is
  killed within about a quarter second after an in-game save, that save is lost
  (the previous one stays intact).
- **Only when needed:** a file is only written when its contents changed, and no
  `.sav` is created until the game actually saves (a game without save memory
  leaves nothing behind).
- **Failures:** if a write fails (read-only directory, disk full), the old file
  is kept, the status line shows `WRITE FAILED`, and the error is printed on
  exit; emuneko retries on the next save and on exit.
- **New cores** implement `Core::save()` to describe the save and persist to
  their `Battery`; a core without battery saves keeps the default (`None`).

## NES

Only carts with a battery (iNES flag 6, bit 1) have a save; it's the PRG-RAM
tetanes exposes as `sram()`, usually 8 KiB. tetanes doesn't say when a game has
finished saving, so `Settle` waits until the RAM has been unchanged for 15
frames after a change before writing (some games also use that RAM as scratch
space, which then costs at most one small write per quiet spell).

## GBA

emuneko gives mGBA its own save `VFile`
(`crates/emuneko-core/src/cores/gba/vfile.rs`): an in-memory buffer, filled from
the stored save, that mGBA maps and the game writes through. mGBA calls its
`sync` about 15 frames after the game's last write; that, the RTC block mGBA
appends after it, and closing the core hand the bytes to the `Battery`. An
all-0xFF (erased) chip doesn't create a file.

The save type is decided in this order, and only forced on mGBA if it's still
unknown after mGBA's own detection:

1. **An existing `.sav`'s size**: 512 B → EEPROM 4 Kbit, 8 KiB → EEPROM 64 Kbit,
   32 KiB → SRAM, 64 KiB → Flash 512 Kbit, 128 KiB → Flash 1 Mbit (a trailing
   RTC block is ignored).
2. **mGBA's override table** (by game code), which mGBA applies itself.
3. **The library ID string in the ROM**: `FLASH1M_V`, `FLASH512_V`, `FLASH_V`,
   `SRAM_V`/`SRAM_F_V`, `EEPROM_V`, as Nintendo's SDK embeds them.
4. Otherwise mGBA autodetects from the game's first save access.

EEPROM games start as 4 Kbit and grow to 64 Kbit when the game uses the larger
addressing, and an autodetected Flash 512 Kbit grows to 1 Mbit on the first bank
switch; the file grows with them. `R` (reset) keeps the save and re-applies the
chosen type.

`tests/roms/saves/` has homebrew test ROMs for each save type (see its README,
and [gba-test-roms.md](gba-test-roms.md) for writing new ones; coding agents get
the same as the repo skill `.agents/skills/emuneko-gba-test-roms`, symlinked
into `.claude/skills/`); `cargo test` runs them headless through the core,
covering new saves, reloads, growth, a crash right after a save, write failures,
save states and the RTC block. The NES battery tests in
`crates/emuneko-core/src/cores/nes/` build a tiny counter ROM in the test
itself.

## SNES

The default SNES backend (`jgenesis` `snes-core`) persists cartridge SRAM through
emuneko's `Battery` store, writing the same raw `.sav`/`.srm` bytes as other
emulators. When built with the opt-in `snes9x` feature, Snes9x exposes
`RETRO_MEMORY_SAVE_RAM` (2–128 KiB) settled over 15 frames via `Settle`.

`tests/roms/sramcount/` is a tiny generated SNES ROM (an SRAM boot counter, see
its README); `cargo test` runs it through `SnesCore` and through the binary
(`tests/snes.rs`). To also boot a real game in the core tests, set
`EMUNEKO_SNES_ROM=path/to/game.sfc`.

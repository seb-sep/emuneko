# Plan: PS1 support with Beetle PSX (part 3)

Status: steps 1 to 7 are done (see "Progress" at the end); the rest is plan only. Depends on
[`libretro-scaffolding.md`](libretro-scaffolding.md) (parts 1 and 2) being
done: `libretro-build`, `libretro-sys` and the generic
`LibretroFrontend<K>`.

## Scope

- Target: Final Fantasy VII and similar d-pad games, playable from a
  keyboard. Digital pad only, no analog sticks, no DualShock, no rumble.
- Core: Beetle PSX
  ([libretro/beetle-psx-libretro](https://github.com/libretro/beetle-psx-libretro)),
  software renderer, interpreter CPU. GPLv2. Native only, behind a `ps1`
  cargo feature (not in the web app).
- In-game saves are memory card 1 (`RETRO_MEMORY_SAVE_RAM`, 128 KiB), kept
  in the game's `save.sav` like every other console. `.ens` snapshots work
  through `retro_serialize`.

## Pieces

### 3a. `crates/beetle-psx-sys`

- `beetle-psx` as a git submodule, pinned to a commit
  (the plan was checked against `fef6bef`, 2026-11-18).
- `build.rs`: one `libretro_build::Core::new("beetle")` call. Source list
  and defines follow `Makefile.common` with:

  | Make variable | Value | Why |
  |---|---|---|
  | `HAVE_HW` / `HAVE_OPENGL` / `HAVE_VULKAN` | 0 | software renderer only; option prefix is then `beetle_psx_`, not `beetle_psx_hw_` |
  | `HAVE_LIGHTREC` | 0 | interpreter only; no JIT, no `deps/lightning` |
  | `HAVE_CHD` | 1 | `.chd` through libretro-common's built-in reader (`rchd`, with deflate/LZMA/FLAC/zstd) |
  | `HAVE_PBP` | 1 (always on) | PSN `.pbp` images |
  | `NEED_CD` | 1 | |
  | `NEED_THREADING` | 0 (decide in step 1) | see "Threads" below |
  | `-O2` | | like `snes9x-sys` |

  Building it in `/tmp` with its own Makefile
  (`HAVE_HW=0 HAVE_LIGHTREC=0 HAVE_CHD=1`) took about 17 seconds on this Mac.
- `extra_renames`: `log_cb`, `option_defs_us`, `option_defs_tr`,
  `retro_save_directory` (the globals that collide with Snes9x).
- Carry the open-source BIOS Beetle bundles
  (`deps/openbios/openbios.bin.h`) as it is; we don't select it by
  default (see BIOS).
- License: `license = "GPL-2.0-or-later"` in `Cargo.toml`, and README notes
  as for `snes9x-sys`.

### 3b. `Ps1Core` in `emuneko-core`

`crates/emuneko-core/src/cores/ps1/`: `mod.rs` (the `Ps1Button` enum, always
compiled, like `SnesButton`) and `beetle.rs` (the `LibretroCore` impl, behind
`ps1`).

- `NAME = "Beetle PSX"`, `PIXEL_FORMATS = [XRGB8888]`.
- Frame size varies with the video mode, 256 to 640 wide and 240 or 480
  tall (Beetle may pad the width; check the real `video_refresh` sizes in
  step 2). `visible()` crops Beetle's padding if it has any.
  `graphics::stretch` in `src/graphics/mod.rs` already handles changing
  sizes.
- Game passed by path (`need_fullpath = true` in Beetle's
  `retro_get_system_info`).
- `OPTIONS`, answered through `GET_VARIABLE`:

  | Key | Value | Why |
  |---|---|---|
  | `beetle_psx_renderer` | `software` | no GPU context in a terminal |
  | `beetle_psx_use_mednafen_memcard0_method` | `libretro` | card 1 through `RETRO_MEMORY_SAVE_RAM`, so `Battery` owns it |
  | `beetle_psx_enable_memcard1` | `disabled` | otherwise Beetle writes card 2 to the save directory itself |
  | `beetle_psx_cd_access_method` | `sync` | no read-ahead thread; `precache` is an option for slow disks |
  | `beetle_psx_skip_bios` | `disabled` | BIOS boot animation shown; revisit if annoying |
  | `beetle_psx_override_bios` | `disabled` | use the region's real BIOS |

  Values checked against `libretro_core_options.h` at `fef6bef`: the
  renderer default is `hardware`, so `software` must be answered
  explicitly. `beetle_psx_region` (default `auto`) is only a fallback for
  raw PS-X EXEs; discs use their own region, so leave it unset. Unknown
  values silently fall back to the core default, so a test should read
  back what Beetle actually chose (it logs the renderer).
- `save_label`: "memory card". Like SNES SRAM, it is persisted once it has
  settled and on drop. FF7 writes the card when you save at a save point
  or the PHS, so settling works the same way.
- `Command::NextDisc` (a new `[commands]` entry, `next_disc`, e.g. `f6`;
  free today) calls the frontend's
  `set_disc`; the status line shows "disc 2/3" when a game has more than one
  disc. A `--disc N` flag picks the starting disc.
- Snapshots: the disc index is part of Beetle's state, so a snapshot taken
  on disc 2 restores to disc 2. Check this in tests.

### 3c. Input

`Ps1Button` (14 buttons): `up`, `down`, `left`, `right`, `cross`, `circle`,
`square`, `triangle`, `l1`, `r1`, `l2`, `r2`, `select`, `start`. No analog
buttons or L3/R3. Mapped to `RETRO_DEVICE_ID_JOYPAD_*` the way RetroArch
does (cross = B, circle = A, square = Y, triangle = X).

Default keys follow `[bind.snes]` in `config.example.toml` by position,
so the same finger hits the same face button on every console:

| Button | Keys | SNES button in the same spot |
|---|---|---|
| up/down/left/right | arrows, w/s/a/d | same |
| cross (bottom) | z, j | b |
| circle (right) | x, k | a |
| square (left) | u | y |
| triangle (top) | i | x |
| l1 | y, c | l |
| r1 | o, v | r |
| l2 | 7, f | |
| r2 | 9, g | |
| select | backspace, space, shift | same |
| start | enter, kpenter | same |

FF7 (NTSC-U and PAL) confirms with circle and cancels with cross, so
confirm lands on x/k, like A on the SNES. Add a `[bind.ps1]` section to
`config.example.toml`.

### 3d. Disc images and the library

Today everything assumes one ROM file read into memory:

- `rom::load` in `crates/emuneko-core/src/rom.rs` reads the whole file into
  `Rom.data: Vec<u8>`.
- `Library::import_as` and `locate` in `src/library.rs` assume one
  `rom.<ext>` per game (`ROM_STEM = "rom"`).
- `SnapshotCtx` in `src/main.rs` checks snapshots against
  `crc32(&rom.data)` and `rom.data.len()`.

Changes:

- `Rom` gets a payload enum: `Bytes(Vec<u8>)` for cartridges, `Files(PathBuf)`
  for disc images, where the path is the `.m3u`, `.cue`, `.chd` or `.pbp`
  to hand the core. Cartridge consoles are unchanged.
- `Console::Ps1` (`dir_name` "ps1", label "PS1"). `from_file_name` matches
  `.cue`, `.m3u`, `.chd`, `.pbp`, but not `.bin` (a `.bin` is a track, and
  for other consoles it means something else).
- Library layout for a PS1 game:

  ```
  ~/.emuneko/roms/ps1/<game>/
    rom.m3u              # one line per disc, in order
    <original>.cue       # names kept: each .cue's FILE "..." lines name its .bin files
    <original> (Track 1).bin
    ...
    save.sav             # memory card 1, 128 KiB
  ```

  A single-disc `.chd` or `.pbp` still gets a `rom.m3u` with one line, so
  `locate` always looks for `rom.m3u`.
- `emuneko load` for PS1: several `.cue`/`.chd`/`.pbp` files (or a `.m3u`)
  in one call make one multi-disc game. Today several ROMs in one `load`
  are separate games (`Sub::Load` in `src/main.rs`), so for PS1 files group
  them by name with the disc tag removed: `Final Fantasy VII (USA) (Disc 1).cue`
  to `(Disc 3).cue` are one game, with discs ordered by that tag; files
  without a disc tag are one game together. Reads each `.cue` to find the
  `.bin` files it names, copies all of them in, and writes `rom.m3u`.
  Refuses a `.cue` whose `.bin` files are missing. `--name` names the game,
  and is allowed with several files when they form one game.
- Discovery stays read-only: a hand-made folder without `rom.m3u` is listed
  as needing `emuneko tidy`, which writes the `rom.m3u` (never discovery).
- Snapshot fingerprint for disc games: hash of the `rom.m3u` text, each
  `.cue` text, every file's size, and a sample of sectors (the first
  16 sectors of each track), not a full CRC of 700 MB per disc. Stored in
  the same `rom_crc32`/`rom_size` fields so the `.ens` format doesn't
  change.

### 3e. BIOS

#### What Beetle does on its own

`firmware_is_present` and `search_firmware` in Beetle's `libretro.c`
(`fef6bef`), run against the system directory:

1. Try a fixed list of names for the disc's region, in a few spellings
   (`scph5501.bin`, `SCPH5501.BIN`, `SCPH-5501.bin`, ...):
   Japan `scph5500`; North America `scph5501`, `scph5503`, `scph7003`;
   Europe `scph5502`, `scph5552`.
2. If none exists, scan the directory for any 512 KiB or 1 MiB file whose
   SHA-1 equals the one dump Beetle expects for that region (5500, 5501 or
   5502, the v3.0 BIOSes).
3. If a file is found by name but its SHA-1 differs, log a warning and use
   it anyway.

So Beetle finds a `scph5501.bin` under any name, but nothing else unless
it is named like one of the list. A North American disc also needs a North
American BIOS: the BIOS checks the region in the disc's license data, so a
Japanese BIOS won't boot a US disc.

#### What emuneko does

- Identify by content, never by name. A candidate is exactly 512 KiB
  (524288 bytes). Its SHA-1 is looked up in a table of known retail dumps
  (model, version, region), taken from the same sources Beetle cites (MAME's
  `psx.cpp`) and cross-checked against Redump. That covers the retail
  models from SCPH-1000 to SCPH-102, plus the PS3 and PSP ones Beetle knows
  (`ps1_rom.bin`, `PSXONPSP660.bin`).
- An unknown 512 KiB file: look inside the image for the kernel's version
  string (`System ROM Version x.y mm/dd/yy R`, where R is J, A or E) and
  the Sony copyright text. Found: accept it with a warning ("unknown BIOS
  dump, North America, v4.1"). Not found: refuse. Check the string's
  presence and position on real dumps before relying on it.
- `emuneko load` takes BIOS files mixed in with games: any argument that is
  512 KiB and identifies as a BIOS is installed as one; everything else goes
  through the normal ROM path. A zip or a folder of BIOSes installs every
  recognized one and reports the files it skipped. `.bin` doesn't decide
  anything: disc tracks are `.bin` too, but they are named by a `.cue` and
  are hundreds of megabytes.
- Stored under its real model name, lower case:
  `~/.emuneko/roms/ps1/bios/scph1001.bin`, `scph5501.bin`, `scph101.bin`.
  An identical dump already there is skipped; a different file under the
  same name is never overwritten.
- At load, emuneko doesn't point Beetle at `bios/` directly. It makes a
  per-session system directory with at most one link per region, named
  as Beetle expects (`scph5500.bin`, `scph5501.bin`, `scph5502.bin`), each
  pointing at the best dump of that region in `bios/`. Best is the v3.0
  dump Beetle expects (no warning, and what Mednafen is tested with), then
  the newest version. Beetle then picks the disc's region itself, so
  emuneko never needs to read a disc's region. With a different model
  behind the name, Beetle logs its SHA-1 warning and runs it; the log
  callback drops that warning.
- No BIOS for the disc's region: Beetle logs `Firmware is missing:
  scph5501.bin` and fails to load. The log callback maps that name back to
  the region, and the error says "this disc needs a North American PS1
  BIOS (e.g. SCPH-1001, 5501, 7001, 101): `emuneko load <file>`" and lists
  the regions already installed. No silent OpenBIOS fallback; an explicit
  opt-in (`--bios openbios`, through `beetle_psx_override_bios`) is
  possible later.
- `Library::games()` skips `bios`; `import_as` rejects `--name bios`.
  `emuneko list ps1` shows the installed BIOSes by region. Discovery
  stays read-only: a hand-copied, oddly named file in `bios/` is
  identified at load time, and renamed only by `emuneko tidy`.
- `--bios FILE` (today's `Options.bios` in
  `crates/emuneko-core/src/cores/open.rs`, GBA-only): for PS1 it puts
  FILE, after the same identification, into the session directory instead
  of the library's choice for its region.
- Sync: `bios/` syncs like everything else under `ps1/`.

### 3f. Sync

- `sync::syncs` in `crates/emuneko-core/src/sync/mod.rs` already syncs any
  path with at least three components, so `ps1/<game>/...` and
  `ps1/bios/...` sync as they are.
- `MAX_OBJECT = 256 << 20` in `src/sync/s3.rs` is too small for a 700 MB
  `.bin`. R2 takes single PUTs up to 4.995 GiB
  ([Cloudflare docs](https://developers.cloudflare.com/r2/objects/upload-objects/)),
  so raise it to about 4 GiB and keep single-part uploads.
- `sync::scan` reads whole files to compute MD5. Add a streaming
  `Files::stat_md5` and cache it by (size, mtime) so a scan doesn't reread
  gigabytes every time.

### Threads

Beetle's `Makefile.common` adds `-DWANT_THREADING -DHAVE_THREADS` when
`NEED_THREADING=1`, and creates threads in `mednafen/cdrom/cdromif.c` (CD
read-ahead, likely only for the `async` access method; to confirm) and
`mc_async.c` (asynchronous memory card writes, likely only for Beetle's own
card files). Preferred: build without threading so every callback
runs on the caller's thread, as `snes9x-sys/src/lib.rs` requires. Step 1
checks that Beetle builds and runs with `NEED_THREADING=0`; if it doesn't,
keep threads on and confirm no libretro callback is ever called from them.

## Order of work

On `master`, no worktree. Each step ends with tests passing.

1. `beetle-psx-sys` builds and links next to `snes9x-sys`. The
   `library_name` test passes for both and `tools/check-core-symbols.sh`
   is clean. Threading decision made.
2. `Ps1Core` boots a `.cue` given by path in a unit test
   (`EMUNEKO_PS1_GAME=...`, skipped without it, like `real_rom_if_given`),
   draws, produces audio at Beetle's rate, and round-trips a snapshot.
   Also a test that a missing BIOS gives the "load scph5501.bin" error.
3. `Console::Ps1`, the `Rom` payload enum, `--name`/`load` for disc games,
   `rom.m3u`, the library layout and `tidy`. Library unit tests with fake
   `.cue`/`.bin` files (no real disc needed).
4. BIOS loading and validation, `bios/` skipped by the library.
5. Memory card through `Battery`; disc switching and `--disc`.
6. Input bindings, `config.example.toml`, README.
7. Sync limits and streaming MD5.
8. Manual pass with FF7: boot, new game, save at the first save point,
   quit, reload, load the save, switch to disc 2 from a snapshot.

## Testing without a commercial disc

- The test suite can't ship a PS1 BIOS or game. Real-game tests are opt-in
  through env vars (`EMUNEKO_PS1_GAME`, `EMUNEKO_PS1_BIOS`), like
  `EMUNEKO_SNES_ROM`.
- For CI: a tiny homebrew PS1 test executable built into a `.cue`/`.bin`
  (like `tests/roms/sramcount` for SNES), booted with OpenBIOS, which
  Beetle bundles. Is it worth the toolchain work? Probably later, not as
  part of the first pass.

## Open questions

- Grouping when `emuneko load` gets PS1 files for more than one game (see
  3d): is grouping by the `(Disc N)` tag right, or should every PS1 file
  in one `load` always be one game?
- L2/R2 keys: `7`/`f` and `9`/`g` are free today; adjust if they feel wrong.

## Decided

- Several `.cue` files in one `emuneko load` make one multi-disc game.
- L2 and R2 get keys by default.
- The BIOS boot animation is shown (`beetle_psx_skip_bios = disabled`);
  revisit if it gets annoying.
- BIOS files are detected automatically by `emuneko load` (3e).

## Progress

Steps 1 and 2 of the order of work are implemented: `crates/beetle-psx-sys`
(submodule pinned to `fef6bef`) and `cores/ps1/` (`Ps1Button`, `Ps1Core`,
the `ps1` feature). What testing against a real BIOS and a blank disc
changed in this plan:

- Threads: `NEED_THREADING=0` works for everything but `mc_async.c`, which
  the core always starts at load (a writer thread for file-based memory
  cards, and never a libretro callback). Its four libretro-common files
  (`rthreads`, `retro_eventcount`, `retro_spsc`, `retro_waitable_spsc`) are
  built, and `-DHAVE_THREADS` stays off, so the CD reader and everything
  else runs on the caller's thread. With the card in libretro save RAM and
  card 2 disabled, the writer has nothing to write.
- Missing BIOS: Beetle does not fail. It logs "Firmware is missing" and
  boots its bundled open BIOS. So the "no silent fallback" rule in 3e has
  to be enforced by emuneko, before loading: refuse a PS1 game when no
  BIOS for its region is installed (as designed), and only pass Beetle a
  system directory that has one.
- `beetle_psx_crop_overscan` must be answered `static`: its default
  (not answered) is no crop, and every frame is the GPU's whole scanline,
  280 to 700 wide with black margins. With `static` frames are the
  picture: 256 to 640 wide, 240 or 480 tall.
- The frame surface is 700 by 576 (`MAX_SIZE`), not 640 by 480.
- Audio is 44100 Hz stereo; the memory card is 128 KiB, and an unchanged
  card is not stored (like unchanged SNES SRAM).
- Disc control works: an `.m3u` of three discs reports 3, `set_disc`
  swaps, and a snapshot restores the disc in the drive.
- Tests that need a BIOS read `EMUNEKO_PS1_BIOS` (a 512 KiB dump, offered
  to Beetle as `scph5501.bin`) and skip without it; they boot a blank
  disc made in a temp dir. `EMUNEKO_PS1_GAME` runs a real disc.
- Beetle's `retro_base_directory` global is renamed too (`extra_renames`).

### Step 3 as built

- `Console::Ps1` (`ps1`, `PS1`; `.cue`, `.m3u`, `.chd`, `.pbp`, not `.bin`)
  with `Console::is_disc()`. A disc `Rom` has `file: Some(path)` and empty
  `data`, so the web app's `Rom` use is unchanged; the web app refuses discs
  and has no PS1 pad.
- `emuneko_core::disc`: `.m3u`/`.cue` parsing (entries that leave the folder
  are refused), `(Disc N)` grouping, and the snapshot fingerprint (each
  `.cue` text, every file's size, the first 16 sectors of each file; not the
  names or the `.m3u`), stored in the existing `rom_crc32` and `rom_size`.
- Library: `rom.m3u` per game; `Library::import_discs` copies every disc and
  track, refuses a missing track or two different files with one name, and
  cleans up its own folder on failure. Hand-made folders are read-only until
  `emuneko tidy` writes their `rom.m3u` (a lone disc plays as it is before
  that). `Library::games()` skips `ps1/bios`.
- `emuneko load` groups disc files by tag; untagged files are one game.
  `--name` works when the files form one game.
- Until step 4, the system dir is `<library>/ps1/bios`, used as is.

### Step 4 as built

Differences from 3e:

- No SHA-1 table. A BIOS is recognized by its content: exactly 512 KiB,
  Sony's copyright text, and the `System ROM Version x.y mm/dd/yy R` string
  (present on every dump in the sample bundle but SCPH-1000 and the
  development ROM, which are refused with that reason). A damaged dump with
  a valid string isn't caught. It is stored as
  `ps1/bios/psx-v<version>-<na|eu|jp>-<yyyymmdd>.bin`, not under a model
  name, since the string doesn't give the model. Never overwritten.
- Missing BIOS: the libretro shim now keeps what the core logs
  (`take_log`), and Beetle's `after_load` turns "Firmware is missing:
  scph5501.bin" into a `MissingBios(region)` error. emuneko doesn't read the
  disc's region. The message names the region and lists what is installed.
- `emuneko play` makes a temp system directory with the best BIOS per region
  (v3.0, then newest) under Beetle's names, and removes it afterwards.
  `--bios FILE` replaces its region's choice.
- `emuneko load` installs any argument that is exactly 512 KiB and has no
  ROM extension (a refusal says why), or each BIOS in a folder. Zips of
  BIOSes aren't read. `--name bios` is refused; `emuneko list` shows the
  installed BIOS per region.

### Step 5 as built

- `Core` gains `discs()` (`Some` only for a game with more than one disc) and
  `set_disc(i)`. Libretro implements them over the disk-control callbacks.
- A swap is staged: the tray opens at once, and 30 frames later the new
  disc goes in and the tray closes, so the game sees a real disc change. The
  status line shows the target disc straight away (`disc 2/3`). Restoring a
  snapshot cancels a swap in progress; the snapshot carries its own disc.
- `Command::NextDisc` (`next_disc`, default `f6`) steps to the next disc,
  wrapping, and shows a notice. A one-disc game says so.
- `--disc N` (from 1) starts on that disc; out of range is an error, and it
  is ignored when a snapshot is restored.
- The memory card was already done in step 2 (`Battery`).
- Tests use generated blank discs of different lengths in an m3u. A real
  multi-disc game is still step 8.

### Step 6 as built

- README: a PlayStation section (pad keys, BIOS install and region choice,
  discs and `.m3u` playlists, `F6` and `--disc`, memory card), the `ps1`
  build requirements, `--bios` and `--disc` in the options, the layout
  tree, and Beetle PSX's GPL-2.0 license note. `next_disc` is in the
  hotkey line; `config.example.toml` got it in step 5 and `[bind.ps1]` in
  step 3.

### Step 7 as built

- `MAX_OBJECT` in `src/sync/s3.rs` is 4 GiB; uploads stay single-part. A
  transfer still holds the whole object in memory, so a 700 MB disc image
  takes that much RAM while it moves (streaming bodies would need a change
  to `Remote`; not done).
- `Files::stat` (default: read and hash) and `Files::scanned`; `scan` uses
  them. `Dir::stat` hashes in 64 KiB pieces, so a scan no longer holds files
  in memory. `Dir::with_cache` remembers MD5s by size and modified time in
  `~/.emuneko/sync-md5.json`; files modified in the last 5 seconds are not
  remembered, and a damaged cache file is just empty.

# emuneko

An NES, Game Boy Advance, Super Nintendo and PlayStation emulator frontend that renders directly in the
terminal with Unicode half-block characters, or with real pixels via the
[kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/)
when the terminal supports it, with audio via `cpal`.

Emulation is done by [`tetanes-core`](https://crates.io/crates/tetanes-core)
(NES), [mGBA](https://github.com/mgba-emu/mgba) 0.10.5 (GBA, built from
source in `crates/mgba-sys`) and [Snes9x](https://github.com/snes9xgit/snes9x)
1.63 (SNES, built from source in `crates/snes9x-sys`) and [Beetle PSX](https://github.com/libretro/beetle-psx-libretro)
(PlayStation, built from source in `crates/beetle-psx-sys`); this crate is only the terminal frontend (video +
input + audio output + frame pacing + saves).

![gameplay at 1:1](docs/gameplay-1x.png)

<sub>Nova the Squirrel (GPL-3.0 homebrew) at 1:1 — 256×112 cells, rendered from a `--dump` of the actual ANSI output.</sub>

## Building

```sh
git clone --recursive git@github.com:seb-sep/emuneko.git
# or, in an existing clone:
git submodule update --init
cargo build --release
```

Each console is a cargo feature, `nes`, `gba`, `snes` and `ps1`, all on by
default; build with any of them. GBA builds mGBA from source, so it needs **cmake**
(3.5+), **a C compiler** (clang or gcc) and **libclang** (for bindgen; on
macOS the Xcode command line tools provide it, on Debian/Ubuntu install
`libclang-dev`), plus the `crates/mgba-sys/mgba` submodule. Without them,
build the NES-only binary, which needs only Rust. SNES builds Snes9x's C++
core and its libretro frontend with the `cc` crate (no cmake), so it needs
**a C++17 compiler** and **libclang**, plus the `crates/snes9x-sys/snes9x`
submodule; it's native only (the browser app doesn't have it). PS1 builds Beetle PSX's C with the
`cc` crate, so it needs **a C compiler** and **libclang**, plus the
`crates/beetle-psx-sys/beetle-psx` submodule; it's native only too, and needs
a PS1 BIOS to play ([PlayStation](#playstation)). Snes9x is
licensed for **non-commercial use only** (see [Licenses](#licenses)):

```sh
cargo build --release -p emuneko --no-default-features --features nes
```

(`-p emuneko`, because cargo unifies features across a workspace build: with
the browser app in the same build, GBA would come back. Likewise
`--features snes` for a SNES-only build.) The ROM of a
console left out is refused with a message saying which feature it needs.

The repo is one cargo workspace: the terminal app at the root, plus
`crates/emuneko-core`, `crates/mgba-sys`, `crates/snes9x-sys`, the libretro
support crates (`libretro-sys`, `libretro-build`, `libretro-fake`) and `web/`,
sharing one `Cargo.lock` and `target/`. The first GBA build compiles mGBA
(~15 s), the first SNES build Snes9x (~1 min; it's built optimized even in
debug builds).

### Release builds

`.github/workflows/release.yml` builds the terminal app with all three
consoles for macOS on Apple silicon (macOS 11+) and x86_64 Linux (glibc
2.34+, plus ALSA's `libasound.so.2` at run time). It runs only by hand:
Actions > Release builds > Run workflow. Each target's
`emuneko-<version>-<commit>-<target>.tar.gz` (the binary, README and
`config.example.toml`) and its `.sha256` are uploaded as run artifacts.

## Layout

Two crates and two frontends. `crates/emuneko-core` is the emulation side
with no I/O of its own: the `Core` trait, the NES, GBA and SNES cores behind it,
each console's button enum, battery saves through a `SaveStore`, and ROM
detection. The terminal app (`src/`) and the browser app (`web/`) are
frontends on top of it; neither knows which emulator is running.

In the terminal app each layer has its own folder. `graphics/` and `audio/`
see only the core's data types (`Frame`, `Samples`) and never each other.
`input/` knows no consoles: it turns key events into the core's `PadState`,
and each core brings its own button enum. The consoles are
`emuneko_core::rom::Console`; `cores/mod.rs` turns it into `consoles()`, the
config's view of them. Saves know no consoles or emulators either:
cores get a `Battery` and hand it their save memory. `config/` sits on top
of `input/` and `graphics/`: it deserializes straight into their types
(`Command`, each `PadButton` enum, `RendererMode`, `TransmitMode`), and
neither of them knows about it. It knows no consoles either; callers hand it
`cores::consoles()`.

Both frontends open games the same way: `emuneko_core::cores::open` reads a
ROM's console, opens the right core and hands it to the frontend's
`WithCore` visitor, which is generic over `Core`. So nothing outside the core
crate names a core, and adding a console touches the core crate (its core,
its button enum, a `Console` variant) and nothing else, bar the terminal's
default keys and the web app's touch pad, which is designed per console.

```
crates/emuneko-core/src/   (no terminal, audio device or browser code)
├── lib.rs
├── cores/
│   ├── mod.rs         Core trait, VideoSpec (and crop), FrameOutput, status_line
│   ├── open.rs        open(): the core for a ROM, handed to a WithCore visitor
│   ├── frame.rs       Frame (strided RGBA8 view), Rect
│   ├── libretro/      the generic libretro frontend, LibretroFrontend<K>: callbacks, one-game lock, pixel/audio/input, save memory, snapshots, discs; `libretro` feature
│   │   ├── mod.rs        LibretroCore trait (what a core's module provides), Slot, LibretroFrontend
│   │   ├── env.rs        the callbacks, generic over the core
│   │   ├── video.rs      RGB565 / XRGB8888 / 0RGB1555 to RGBA8
│   │   └── tests.rs      against crates/libretro-fake
│   ├── samples.rs     Samples (f32 PCM), AudioFormat, Channels
│   ├── nes/
│   │   ├── mod.rs        NesButton
│   │   └── tetanes.rs    TetanesCore, `nes` feature
│   ├── gba/
│   │   ├── mod.rs        GbaButton
│   │   ├── gba_core.rs   GbaCore (mGBA behind the Core trait), `gba` feature
│   │   ├── save_type.rs  save-type selection (.sav size, table, ROM ID string)
│   │   ├── vfile.rs      SaveFile: our VFile for mGBA, persisting to the Battery
│   │   └── tests_roms.rs save tests driven by tests/roms/saves
│   ├── snes/
│   │   ├── mod.rs        SnesButton
│   │   └── snes9x.rs     Snes9x: its LibretroCore impl, and SnesCore = LibretroFrontend<Snes9x>, `snes` feature
│   └── ps1/
│       ├── mod.rs        Ps1Button, Ps1Core = LibretroFrontend<Beetle>, `ps1` feature
│       ├── beetle.rs     Beetle: its LibretroCore impl (options, memory card, BIOS errors)
│       └── bios.rs       BIOS identification, best per region, the temporary system directory
├── pad.rs             PadButton trait, PadState
├── saves/
│   ├── mod.rs         Battery (save memory ↔ store, change check, errors), SaveStore, Settle
│   └── file.rs        FileStore: the .sav file, atomic writes
├── sync/
│   ├── mod.rs         Files/Remote traits, MD5/ETag, scan, apply (with checks)
│   ├── plan.rs        the three-way plan: upload, download, record, conflict; --prefer
│   ├── state.rs       sync.json: the base, nested by console and game, stamped with the remote
│   └── memory.rs      in-memory Files and Remote, and two-machine tests
├── rom.rs             Console, console detection (extension / header), .zip reader, .sav path
├── disc.rs            disc images: .cue/.m3u parsing, fingerprints, grouping discs into one game
├── snapshot.rs        .ens snapshot files: header (console, emulator, ROM) + the core's state
└── named.rs           Named trait + named_enum!: config/CLI enums documented by their /// comments
crates/mgba-sys/       mGBA built with cmake (static) + bindgen, for the host or wasm (plus its browser glue); `mgba/` is the submodule
crates/snes9x-sys/     Snes9x's core + libretro frontend built with cc (static), its libretro symbols prefixed `snes9x_`, native only; `snes9x/` is the submodule
crates/beetle-psx-sys/ Beetle PSX built with cc (static), its libretro symbols prefixed `beetle_`, native only; `beetle-psx/` is the submodule
crates/libretro-sys/   libretro.h's types and constants (bindgen, vendored header) and RetroApi, one core's entry points; native only
crates/libretro-build/ build.rs helper for a libretro core's -sys crate: compiles it with its symbols prefixed and generates the matching Rust declarations
crates/libretro-fake/  a tiny libretro core built three times (different prefixes), to test the generic frontend and that several cores link side by side
tools/check-core-symbols.sh  fails if two libretro core archives define the same global symbol (run in CI)
src/                   the terminal app
├── main.rs            CLI, run loop and --dump, generic over any Core
├── cli.rs             `emuneko config validate|show|guide|init|edit`
├── named.rs           clap parser for Named enums
├── library.rs         ~/.emuneko/roms: load (import), lookup by name, list, snapshots
├── term.rs            raw mode, alternate screen, window size, startup probe
├── config/
│   ├── mod.rs         ~/.emuneko/config.toml: loading, [graphics], sections, Console descriptors
│   ├── bindings.rs    [commands] + [bind.<console>] → Keymap, generic over PadButton
│   └── doc.rs         `config guide`, `config show` and the default file, generated from the docs
├── sync/
│   ├── mod.rs         `emuneko sync`: the first-sync check, report, conflicts, sync.json
│   ├── keys.rs        where the access key comes from: env, file, command, wrangler
│   ├── s3.rs          the bucket over S3 (rusty-s3 signing, ureq), refreshing short-lived keys
│   ├── listing.rs     lenient ListObjectsV2 reader
│   └── dir.rs         the library folder as Files
├── cores/mod.rs       consoles() for the config, and each console's default keys
├── graphics/
│   ├── mod.rs         Renderer trait, Rendered, Stats, RendererMode, TransmitMode
│   ├── halfblock.rs   ▀ truecolor renderer
│   └── kitty.rs       kitty graphics protocol renderer
├── audio/
│   ├── mod.rs
│   ├── output.rs      cpal output stream and sample ring
│   ├── pacer.rs       audio-clock / timer frame pacing
│   ├── resample.rs    core rate → device rate converter (any rate, mono/stereo)
│   └── wav.rs         --dump-wav writer
└── input/
    ├── mod.rs         Command, Keymap, per-frame sampling into PadState
    ├── keys.rs        PhysKey, Mods, KeyEvent, KeyboardProtocol trait
    └── kitty.rs       kitty keyboard protocol decoder
web/                   the browser app (see web/README.md)
tests/gba.rs           headless GBA tests (PNG dumps, .sav round trip, WAV, errors)
tests/snes.rs          headless SNES tests (PNG dumps, SRAM .sav round trip, copier header, WAV)
tests/roms/flashcount/ tiny public-domain GBA test ROMs and their source
tests/roms/sramcount/  a tiny public-domain SNES test ROM (SRAM boot counter) and its generator
tests/roms/saves/      public-domain save test ROMs (SRAM, flash, EEPROM) in C
```

## Cores

Both frontends talk to the emulator only through the `Core` trait in
`crates/emuneko-core/src/cores/mod.rs`. `cores/nes.rs` there (`TetanesCore`)
is the only code that knows about tetanes, and `cores/gba/` (`GbaCore`) the
only code outside `crates/mgba-sys` that knows about mGBA. The terminal
app's `main.rs` picks the core from the ROM (`emuneko_core::rom`) and runs
the same generic `run`/`dump` for either; the browser app does the same with
its own loop. Each frame, `Core::step` takes a `PadState` of the core's button enum
and returns a `FrameOutput`:

- `Frame`: a borrowed, strided RGBA8 image (`data: &[u8]`, `width`, `height`,
  `pitch` in bytes between rows), the same layout as libretro, SDL or FFmpeg
  frames. `Frame::crop` is a zero-copy view; renderers only ever see frames.
- `Samples`: f32 PCM with an `AudioFormat` (rate, mono/stereo), interleaved and
  nominally in [-1, 1]; outputs clamp.

`Core::video()` gives the frame rate (for pacing) and the visible area (the NES
overscan crop, ignored with `--no-crop`; the whole 240×160 frame on GBA). A
core with another native pixel format converts to RGBA8 in its adapter; mGBA's
XBGR8 is already R, G, B, X in memory on little-endian hosts, so `GbaCore`
hands out its 240×160 buffer (pitch 960) without copying. `Core::save()`
describes the game's battery save, if any (see [Battery saves](#battery-saves)),
and `Core::status()` can add other core-specific status text. Renderers (`Renderer` in
`src/graphics/mod.rs`) take a `Frame` and a terminal area and return the bytes to
write, so any core works with half-block and kitty graphics output.

## How it works

- Each cell prints `▀` (upper half block). Foreground color = top pixel,
  background color = bottom pixel, both as 24-bit truecolor SGR. So one cell is
  1×2 pixels, and a 256×224 (overscan-cropped) frame needs 256×112 cells at 1:1.
- The frame is box-filtered down (or nearest-neighbor up) to fit the terminal,
  preserving aspect ratio.
- Only cells whose (top, bottom) colors changed since the last frame are
  emitted, with cursor jumps over unchanged runs and redundant SGR sequences
  skipped. Solid cells use a space + background color only.
- Each frame is wrapped in synchronized output (`CSI ? 2026 h/l`) so supporting
  terminals present it atomically.
- If the terminal can't keep up, frames are still emulated but not drawn.

## Input

emuneko requires the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/)
for real press/release events, and exits with an explanation if the terminal
doesn't answer its support query (`CSI ? u`). Supported by kitty, Ghostty,
foot, Alacritty (0.13+), WezTerm (with `enable_kitty_keyboard = true`) and
others.

There is no TUI library: `src/term.rs` handles raw mode, the alternate screen,
window size and a single startup probe (graphics queries, `CSI ? u`, then a
DA1 sentinel), and `src/input/kitty.rs` decodes kitty key events into emuneko's own
types.

- **Flags** 1 | 2 | 4 | 8 (`CSI > 15 u`): disambiguate, report
  press/repeat/release, report alternate keys, report every key (including
  Enter/Tab/Backspace and bare modifiers) as an escape code. Popped on exit
  (before leaving the alternate screen, since kitty keeps one flag stack per screen).
- **Physical keys**: bindings use the *base layout key* (the key's position on
  a US layout) when the terminal sends one, so WASD and Z/X keep their shape on
  AZERTY, Dvorak, etc. Without it, the key code is used.
- **Edges only**: the decoder emits key down/up; key repeat is dropped.
- **Per-frame sampling** (`src/input/mod.rs`): a button counts as pressed for a
  frame if its key is held, or was pressed since the previous frame, so a tap
  shorter than one frame still reaches the game.

Physical keys are tracked rather than buttons, so holding Right + D and
releasing one keeps the D-pad held. Focus-change reporting is enabled, and
losing focus clears all held keys (release events for keys let go in another
window never arrive). Hotkeys (`q`/Esc/Ctrl-C quit, `p` pause, `r` reset, Tab
status line, `t` snapshot, `f6` next disc) never reach the pad. The status line shows the held buttons.

| Button | NES and GBA | SNES |
|---|---|---|
| D-pad | Arrows / WASD | Arrows / WASD |
| A | X / K | X / K |
| B | Z / J | Z / J |
| X | | I |
| Y | | U |
| L | U / C (GBA) | Y / C |
| R | I / V (GBA) | O / V |
| Start | Enter | Enter |
| Select | Space / Backspace / Shift | Space / Backspace / Shift |

The PlayStation's digital pad is in [its own section](#playstation).

The GBA shares the NES keys for the buttons both have. L and R sit next to
them: `U`/`I` above `J`/`K` (B/A) on the right hand, and `C`/`V` continuing the
`Z`/`X` row on the left. The SNES keeps the same A/B, puts Y and X on `U`/`I`
above B and A (the face buttons' shape on the controller), and moves L and R
out to `Y`/`O` on either side of them (`C`/`V` too, as on the GBA).

`P` pause · `R` reset · `fast_forward` (no default key) hold for 4x speed · `Tab` toggle stats line · `T` take a snapshot ([Snapshots](#snapshots)) · `F6` next disc ([PlayStation](#playstation)) · `Q` / `Esc` / `Ctrl-C` quit

Bindings can be changed in the config file; see [Configuration](#configuration).

To debug a lost or stuck button, `EMUNEKO_INPUT_LOG=/tmp/input.log emuneko
...` logs every read from the terminal (the raw bytes and the key events
decoded from them) and every change in the pad the game sees, with times
and frame numbers.

## Configuration

Settings are read from `~/.emuneko/config.toml` (or `--config PATH`). With no
file, everything has its built-in default. The file is TOML and every entry is
optional:

```toml
[commands]
pause = ["p", "f2"]  # one key or a list

[graphics]
renderer = "halfblock"   # auto (default) | halfblock | kitty
kitty_transmit = "auto"  # auto (default) | shm | direct

[bind.nes]           # one section per console
a = ["x", "k"]
start = "enter"
select = []          # unbind

[bind.gba]
l = ["q", "u"]       # `q` is taken from the quit defaults
r = "e"
```

[`config.example.toml`](config.example.toml) is the full default file, with
comments; `emuneko config init` writes exactly that to
`~/.emuneko/config.toml` (a unit test keeps the two identical). The `config`
subcommands:

```sh
emuneko config init [--force]     # write the default config; never overwrites without --force
emuneko config validate           # check it; prints "OK: PATH" or every error with its line, exits 1 on error
emuneko config show               # the file merged over the defaults, as TOML marking each value's source
emuneko config guide              # every section, key, value and default, key names and the rules
emuneko config edit               # open it in $VISUAL / $EDITOR / vi (creating the defaults first), then validate it
```

Each takes `--config PATH` to use another file. `validate` checks everything a
run would, for every console at once: TOML syntax, unknown sections, keys,
commands, buttons and key names, duplicate keys, and graphics values. With no
file it says the defaults are in use, which is valid. `edit` runs the editor
through `sh`, as git does, so `EDITOR="code --wait"` works; once the editor
exits it validates the file and exits 1 if it's broken. `show` prints valid TOML
that can be copied into a config: values from the file are marked
`# from file, line N`, the rest `# default`; a default that lost keys to
another binding says which and where. (The commands' defaults differ per
console when a pad takes one of their keys, as `l = ["q", "u"]` above does
for GBA only; `show` then prints the commands without that key, so the
copied file stays valid for every console.) A ROM file literally named
`config` runs with `emuneko ./config`.

`[graphics]`: `renderer` picks the video backend (`auto` probes for kitty
graphics and falls back to half-block) and `kitty_transmit` how kitty frames
are sent (see [Kitty graphics](#kitty-graphics)). The command line overrides
the file, which overrides the defaults: `--renderer kitty` wins over
`renderer = "halfblock"`. `--dump` doesn't read the config.

A binding is a single physical key, named by its unshifted US-layout
character (`x`, `1`, `/`, `space`) or by name (`enter`, `up`, `f5`, `kp0`,
`leftshift`, or `shift` for either side); web `KeyboardEvent.code` names like
`KeyX` and `ArrowUp` work too. There are no modifier combos. Setting a
command or button replaces its defaults, and keys you assign are removed from
the defaults you didn't touch. Otherwise a key bound twice is an error naming
both lines. Ctrl-C always quits.

How it's built: each console has a fixed button enum implementing `PadButton`
(`NesButton` in `crates/emuneko-core/src/cores/nes/mod.rs`, whose `CONSOLE` is `"nes"`, and
`GbaButton` in `crates/emuneko-core/src/cores/gba/mod.rs`, `"gba"`, with `l` and `r` besides the NES
buttons), and its `[bind.<console>]` section deserializes straight into it, as
`[commands]` does into `Command` and `[graphics]` into `RendererMode` and
`TransmitMode`. An unknown button, command, key or value is a serde error with
its line number. `src/config/bindings.rs` is generic: `Config::bindings::<B>()`
parses only `B`'s section and resolves it into a key → action table, recording
where each key came from for `config show`. `Config::check(cores::consoles())`
runs that for every console, not just the running one, and rejects unknown
section names (with their line). Adding a console means adding its enum and
a `Console` variant in the core crate (`Console::with_buttons` maps it to the
enum, and `consoles()` follows) plus its default keys; nothing under
`src/input/` or `src/config/` changes, and the guide, `show` and the default
file pick it up.

All of these enums are declared with `named_enum!` (`crates/emuneko-core/src/named.rs`), which
derives the serde names from `Variant = "name"` pairs and implements `Named`:
`ALL`, `name()`, and `DOC`/`doc()`, the enum's and each variant's `///` doc
comments. `config guide`, the default config's comments and the
`--renderer`/`--kitty-transmit` help text are generated from those comments,
the section docs (`config::SECTIONS`), the key-name help (`KEY_NAME_HELP` in
`input/keys.rs`) and the rules (`config::RULES`), so there's no second copy to
drift. Unit tests check that every command, button, section, graphics key and
value has doc text and appears in the guide, and that the serde field lists of
the file's sections match the documented ones.

## Usage

```sh
emuneko                                               # the launcher: pick a game or snapshot
emuneko load "path/to/Some Game (USA).zip" game.nes   # add to the library
emuneko load -n "Super Mario Bros. 3" smb3.nes       # ...with a name of your own
emuneko list                                          # or `ls`
emuneko list gba                                      # one console's games
emuneko list "mario world"                            # matching games, with snapshots
emuneko tidy -n                                       # what tidy would rename
emuneko play "some game"                              # play it, with its save
emuneko play "some game" -s                           # ...from its latest snapshot
emuneko play "some game" -s 2026-11-07T15             # ...from a given one
emuneko path/to/game.gba                              # play a file detached
emuneko load ~/bios/                                  # install PS1 BIOS files
emuneko load disc1.cue disc2.cue disc3.cue -n "FF7"   # add a multi-disc game
emuneko play ff7 --disc 2                             # ...starting on disc 2
```

(From a checkout, `cargo run --release -- <args>`.)

### Launcher

`emuneko` on its own opens the launcher (`src/launcher.rs`): the library as
a tree, games nested under their console and each game's snapshots under it
(newest first), with its save and snapshot count.

| Key | Does |
| --- | --- |
| ↑/↓, k/j (Ctrl+P/N) | move; held, they repeat |
| PgUp/PgDn, Ctrl+U/D | a screen at a time |
| g/G, Home/End | top/bottom |
| Enter | on a console: open/close it; on a game: play it; on a snapshot: play from it |
| →/l | open (a console's games, a game's snapshots) |
| ←/h | close, or go up to the parent |
| q, Escape, Ctrl+C | quit |

Quitting a game brings you back to the launcher, on the same game, with
the library read again (so a snapshot just taken is there). If a game
can't start, why is on the launcher's bottom line. These keys are fixed;
the config's bindings are for playing. The flags after `emuneko` apply to
whatever it starts (`emuneko --mute`, `emuneko --console snes` for only
the SNES games).

### Library

`emuneko load ROM...` sets games up in `~/.emuneko/roms`: one folder per
game, per console. The folder's name is the game's name; the files in it
have fixed names: the ROM (extracted, if it came in a zip), its battery
save, and `game.toml`:

```
~/.emuneko/roms/
├── gba/Mega Man Zero (USA, Europe)/
│   ├── rom.gba
│   ├── save.sav
│   ├── game.toml          CRC32 and size, where it came from
│   └── snapshots/
│       └── 2026-11-07T15-04-05Z.ens
└── nes/Mega Man 2 (USA)/
    ├── rom.nes
    └── game.toml
```

Nothing but the folder carries the name, so renaming a game is renaming
its folder.

- **Names** come from the ROM's file name without the extension (the
  entry's, for a zip), since iNES headers carry no title and No-Intro style
  names are the best around. `/`, `\` and `:` become `-`. A different ROM
  with a name that's taken gets `Name (2)`. `emuneko load -n NAME ROM`
  (`--name`) picks the name instead (one ROM at a time; an error if another
  game already has it).
- **Loading the same ROM again** (same console, CRC32, size and bytes, from
  anywhere, under any name) says it's already there and changes nothing.
- **An existing save** next to the source (`Game.zip` → `Game.sav`) is copied
  into the new folder as `save.sav`; the original is left alone.
- **`emuneko play NAME`** finds the game ignoring case and punctuation: an
  exact name first, then names containing the whole query (`megaman 2` →
  `Mega Man 2 (USA)`, not `Mega Man Zero 2`), then names containing every
  word. If that's still several games, it lists them; `--console` narrows
  the search. All the play options below work with it.
- **`emuneko list`** (`ls`) prints console, name, save (size and age) and
  how many snapshots. `emuneko list CONSOLE` (`nes`, `gba`, `snes`, `ps1`) lists
  one console's games; `emuneko list NAME` lists the games NAME matches (by
  the same rules as `play`, so all of them when it's several), each with its
  snapshots. It only reads: folders not on the fixed names are marked
  `(untidy)`.
- The library is just folders: one added by hand (a ROM named after its
  folder, or the only ROM in it) is found without `game.toml`, and played
  with the `.sav` beside its ROM. Reading the library never changes it.
- **`emuneko tidy`** moves such folders, and ones from before the fixed
  names (`<game>.gba`, `<game>.sav`, a `name` and `rom` in `game.toml`),
  onto the fixed names: the ROM becomes `rom.<ext>`, the `.sav` beside it
  `save.sav`, and `game.toml` loses the old fields. Nothing is overwritten
  (a folder that already has a `save.sav` keeps it). `emuneko tidy -n`
  (`--dry-run`) shows what it would do.

### Snapshots

A snapshot is the whole console at one moment (memory, CPU, video, sound,
and the cartridge's save memory), as its emulator serializes it. The
`snapshot` key (`t` by default; `[commands] snapshot` in the config) takes
one while playing a library game, into the game's `snapshots/` folder,
named after the UTC time (`2026-11-07T15-04-05Z.ens`; `-2`, `-3`... for
more in the same second). The status line says so for a few seconds. Detached
games have nowhere to keep one, so the key just says that.

`emuneko play NAME -s` (`--snapshot`) starts from the latest instead of
booting; `-s TIME` from the one with that time, or the only one whose time
starts that way (`-s 2026-11-07T15`; `:` works for `-`). `emuneko play -s NAME`
works too. `emuneko list NAME` shows a game's snapshots.

By default nothing is snapshotted automatically. With `on_quit = true` in
the config's `[snapshots]` section, quitting takes one, named
`<UTC time>-auto.ens`; only the newest `keep` (3) of those are kept, and
snapshots from the key are never deleted.

Restoring brings the cartridge's save memory back to what it was too, and
the battery save follows it (on the GBA right away, on the NES and SNES once
it settles, as when the game saves). So loading an old snapshot and playing on overwrites `save.sav` with
that older save. Take a snapshot first if you might want the current one back.

`.ens` files are emuneko's: a small header (console, emulator and version,
the ROM's CRC32 and size, when it was taken), then the emulator's own state,
unchanged and uncompressed (tetanes deflates its own; mGBA's and Snes9x's
are raw). A file that isn't a snapshot, or is for another console, ROM or
emulator, is refused before the emulator sees it; each emulator then
checks its own version and contents, and a state it can't load is an error
that leaves nothing changed. Snapshots from an older version of an emulator
usually load; from a newer one, they may not. `emuneko sync` syncs them
with the rest of the game's folder.

### Link cable

Two GBA games in the library can be joined by a link cable, for whatever a
game does over one (two-player modes, exchanging data between games):

```sh
emuneko play "game one" --link "game two"
```

Both run in this one emuneko, side by side, each with its own save; the first
is player 1 (the one that leads the cable). The keyboard and controller drive
one game at a time, the other one dimmed, and the `swap_player` key (`` ` ``
by default) moves them (and the sound) to the other game. The status line
shows who's who and whether the cable is in use. It's mGBA's lockstep, the same
link its own multiplayer windows use, with both cores run on one thread a few
hundred cycles at a time (`crates/emuneko-core/src/cores/gba/link.rs`).
Snapshots don't work while linked (mGBA's states leave the cable out), and a
game can't be linked to itself, as both would write the same save.
`tests/roms/link` is a test ROM that swaps words between two linked GBAs.

### Detached play

`emuneko ROM` plays a file **detached**: nothing is added to the library,
and no save is read or written; what the game saves lasts until you quit
(the status line says `not kept`). `--save PATH` opts into a save file.

The console comes from the extension: `.nes` → NES, `.gba` (or `.agb`) →
GBA, `.sfc` or `.smc` → SNES (a 512-byte copier header, when the size says
there is one, is dropped). For a `.zip`, the first `.nes`, `.gba`, `.sfc` or
`.smc` entry is used, read in memory
(the zip isn't extracted or modified). Anything else is an error that suggests
`--console`. Stored and deflated zip entries are supported (no ZIP64 or
encryption).

Shrink your terminal font (or go fullscreen) to get closer to 256×113 cells
(NES) or 240×81 cells (GBA) for 1:1.

Options:

- `--console nes|gba` — which console the ROM is for, instead of the
  extension (also picks the first entry of that console in a zip).
- `--save PATH` — battery save file to use: with a ROM file, instead of
  none; with `play`, instead of the game's own (see
  [Battery saves](#battery-saves)).
- `--bios PATH` — GBA: boot a real GBA BIOS image (with the boot logo)
  instead of mGBA's built-in HLE BIOS (the default; no BIOS file needed).
  PS1: use this BIOS file for its region instead of the installed one.
- `--disc N` — PS1 multi-disc game: start on disc N (from 1).

- `--renderer auto|halfblock|kitty` — video backend (default: `[graphics] renderer` from the config, else `auto`: kitty graphics if the terminal answers the query, else half-block).
- `--kitty-transmit auto|shm|direct` — how kitty frames are transmitted (default: `[graphics] kitty_transmit` from the config, else `auto`: shared memory if the terminal can read it, else direct).
- `--config PATH` — config file to read instead of `~/.emuneko/config.toml` (see [Configuration](#configuration)).
- `--kitty-upscale N` — pre-upscale kitty frames by N before sending (default: auto, up to 4× with shm, 1× with direct).
- `--integer-scale` — only upscale by whole factors.
- `--no-crop` — NES: show all 240 lines instead of cropping 8 lines of overscan top/bottom.
- `--ntsc` — NES: use tetanes' NTSC composite filter (CRT look, but pixels change every frame so diffing stops helping).
- `--no-diff` — redraw every cell every frame (for bandwidth comparison).
- `--mute` — no audio; frames are paced by a timer at the console's frame
  rate instead (60.0988 fps NES, 59.7275 fps GBA).
- `--volume V` — output volume 0.0–1.0 (default 1). `--volume 0` keeps the
  stream and audio-driven pacing but plays silence (handy for automated runs).
- `--audio-buffer-ms MS` — audio pacing target, 20–250 (default 33, ~2 frames).
  Lower is less latency, higher tolerates terminal stalls better.

The status line shows `audio 48k q=45ms` (device rate and audio queued after
the latest frame, i.e. target plus up to one frame), plus ` xrun=N` if the
device ever ran dry. Otherwise it says `muted`, `no audio` (no device / stream
failed to open; the reason is printed before the game starts), or `audio lost`
(the stream stopped mid-game; pacing falls back to the timer). For games with a
battery save it also shows what the save is, e.g. `save battery RAM 8K` (NES)
or `save SRAM 32K (from mGBA's game table)` (GBA, with how the type was
chosen).

## PlayStation

Beetle PSX (software renderer, interpreter CPU) plays discs with the digital
pad only: no analog sticks, no L3/R3. It is built for games like Final
Fantasy VII that need nothing more.

The pad, on the same hand-picked keys as the other consoles (`[bind.ps1]`):

| Button | Keys |
|---|---|
| D-pad | Arrows / WASD |
| Cross | Z / J |
| Circle | X / K |
| Square | U |
| Triangle | I |
| L1 | Y / C |
| R1 | O / V |
| L2 | 7 / F |
| R2 | 9 / G |
| Start | Enter |
| Select | Space / Backspace / Shift |

**BIOS.** Not included, and not optional: the console won't boot without
one. `emuneko load FILE_OR_FOLDER` installs any argument that is exactly
512 KiB without a ROM extension (or each such file in a folder) into
`~/.emuneko/roms/ps1/bios/`, named by the version in its header
(`psx-v3.0-na-19961118.bin`); nothing is overwritten, and a refused file
says why. `emuneko list` shows the BIOS installed per region. Each game
boots with the best BIOS of the region the core asks for (v3.0 first, then
the newest); a missing one is an error naming the region and what you have.
`--bios PATH` uses that file for its region instead. The boot animation
plays; emuneko doesn't skip it.

**Discs.** `.cue` (with its `.bin` files), `.chd`, `.pbp` and `.m3u`
playlists. `emuneko load` takes several `.cue`s as one multi-disc game (or a
playlist), keeps them in the game's folder and writes a `rom.m3u` in disc
order; library discovery stays read-only, and `emuneko tidy` is the only
cleanup. A game passed by path (`emuneko game.cue`) is played detached, like
a ROM.

**Changing discs.** `F6` (`next_disc` under `[commands]`) opens the tray, and
half a second later closes it on the next disc, wrapping around; the status
line shows `disc 2/3`. `--disc N` starts on disc N (from 1) and is ignored
when restoring a snapshot, since the snapshot holds its own disc.

**Saves.** Memory card 1 is the game's save (`save.sav`, as for the other
consoles, `memory card` in the status line); card 2 is off. Snapshots
carry the disc in the drive, the card and everything else.

The libretro layer, option table and test notes are in
[docs/plans/ps1-beetle-psx.md](docs/plans/ps1-beetle-psx.md). Set
`EMUNEKO_PS1_BIOS=path/to/bios.bin` to run the BIOS-dependent core tests.

## Battery saves

Battery saves are the cartridge memory a game writes to keep progress (GBA
SRAM, Flash and EEPROM; NES battery-backed PRG-RAM; SNES cartridge SRAM), as opposed to emulator
snapshots. They work the same way for every core, through `crates/emuneko-core/src/saves/`:

- **Where:** with `play`, in the game's library folder next to its ROM
  (`save.sav`); detached, nowhere (the `Detached` store), unless
  `--save PATH`. The file is the raw save memory, the format other
  emulators and flash carts use, so existing saves can be dropped in.
- **Who does what:** the frontend opens a `Battery` on a `FileStore` (or
  `Detached`) and hands it to the core at load; the core reads the stored
  save from it and
  gives it the save memory whenever that's consistent (the core knows when),
  and once more when it's dropped (on every path out: `q`/Esc, Ctrl-C, an
  error). Cores never see paths or files.
- **Atomic:** a write is `save.sav.tmp` with the exact bytes, fsync, rename
  over `save.sav`, fsync the directory. A crash or power loss leaves the
  previous save or the new one, never a half-written file. The flip side: if
  emuneko is killed within about a quarter second after an in-game save, that
  save is lost (the previous one stays intact).
- **Only when needed:** a file is only written when its contents changed, and
  no `.sav` is created until the game actually saves (a game without save
  memory leaves nothing behind).
- **Failures:** if a write fails (read-only directory, disk full), the old
  file is kept, the status line shows `WRITE FAILED`, and the error is
  printed on exit; emuneko retries on the next save and on exit.
- **New cores** implement `Core::save()` to describe the save and persist to
  their `Battery`; a core without battery saves keeps the default (`None`).

### NES

Only carts with a battery (iNES flag 6, bit 1) have a save; it's the
PRG-RAM tetanes exposes as `sram()`, usually 8 KiB. tetanes doesn't say when a
game has finished saving, so `Settle` waits until the RAM has been unchanged
for 15 frames after a change before writing (some games also use that RAM as
scratch space, which then costs at most one small write per quiet spell).

### GBA

emuneko gives mGBA its own save `VFile` (`crates/emuneko-core/src/cores/gba/vfile.rs`): an
in-memory buffer, filled from the stored save, that mGBA maps and the game
writes through. mGBA calls its `sync` about 15 frames after the game's last
write; that, the RTC block mGBA appends after it, and closing the core hand
the bytes to the `Battery`. An all-0xFF (erased) chip doesn't create a file.

The save type is decided in this order, and only forced on mGBA if it's still
unknown after mGBA's own detection:

1. **An existing `.sav`'s size**: 512 B → EEPROM 4 Kbit, 8 KiB → EEPROM
   64 Kbit, 32 KiB → SRAM, 64 KiB → Flash 512 Kbit, 128 KiB → Flash 1 Mbit
   (a trailing RTC block is ignored).
2. **mGBA's override table** (by game code), which mGBA applies itself.
3. **The library ID string in the ROM**: `FLASH1M_V`, `FLASH512_V`,
   `FLASH_V`, `SRAM_V`/`SRAM_F_V`, `EEPROM_V`, as Nintendo's SDK embeds them.
4. Otherwise mGBA autodetects from the game's first save access.

EEPROM games start as 4 Kbit and grow to 64 Kbit when the game uses the larger
addressing, and an autodetected Flash 512 Kbit grows to 1 Mbit on the first
bank switch; the file grows with them. `R` (reset) keeps the save and
re-applies the chosen type.

`tests/roms/saves/` has homebrew test ROMs for each save type (see its
README, and [docs/gba-test-roms.md](docs/gba-test-roms.md) for writing new
ones; coding agents get the same as the repo skill
`.agents/skills/emuneko-gba-test-roms`, symlinked into `.claude/skills/`);
`cargo test` runs them headless through the core, covering new saves,
reloads, growth, a crash right after a save, write failures, save states and
the RTC block. The NES battery tests in `crates/emuneko-core/src/cores/nes.rs` build a tiny
counter ROM in the test itself.

### SNES

The save is the cartridge SRAM Snes9x exposes as `RETRO_MEMORY_SAVE_RAM`
(its size comes from the ROM header, 2–128 KiB; the same raw bytes as other
emulators' `.srm`, so those can be renamed to `.sav` and dropped in).
Like the NES, Snes9x doesn't say when a game has finished saving, so
`Settle` writes once the SRAM has been unchanged for 15 frames, and the
core writes again when it closes. A cart without SRAM has no save.

Snes9x keeps the console in C++ globals and libretro's callbacks carry no
context, so there's one SNES per process (the terminal only ever runs one;
the libretro frontend in `cores/libretro` enforces it per core). Its libretro
symbols are prefixed `snes9x_` when it's built, so other libretro cores can
be linked in beside it; `tools/check-core-symbols.sh` checks that nothing
else collides. `EMUNEKO_RETRO_LOG=1` prints the cores' warnings and errors
and the environment requests we decline, to stderr (`EMUNEKO_SNES9X_LOG`
still works for Snes9x's own).
Video comes out of its libretro frontend at 256×224 with overscan cropped,
or 512 wide in the hi-res modes and 448 tall interlaced, and can change size
between frames; both renderers show those at the normal picture's aspect
(half-block averages pixel pairs, kitty doubles the other axis). Audio is
stereo at Snes9x's 32040 Hz, resampled to the device's rate.

`tests/roms/sramcount/` is a tiny generated SNES ROM (an SRAM boot counter,
see its README); `cargo test` runs it through `SnesCore` and through the
binary (`tests/snes.rs`). To also boot a real game in the core tests, set
`EMUNEKO_SNES_ROM=path/to/game.sfc`.

## Sync

`emuneko sync` keeps the library in an S3-compatible bucket (Cloudflare R2,
AWS S3, or anything else that speaks the S3 API), so the same games and
saves are on every machine. It runs only when asked; nothing syncs in the
background.

```toml
# ~/.emuneko/config.toml
[sync]
endpoint = "https://<account-id>.r2.cloudflarestorage.com"
bucket = "emuneko"
prefix = ""       # objects are <prefix>/roms/<console>/<game>/<file>
region = "auto"   # R2; other stores want their own, such as "us-east-1"
```

The access key never goes in the config. `credentials` in `[sync]` says
where it comes from, and `EMUNEKO_SYNC_ACCESS_KEY_ID` /
`EMUNEKO_SYNC_SECRET_ACCESS_KEY` in the environment win over all of it:

- **`credentials = "file"`** (the default) reads `~/.emuneko/credentials.toml`
  (keep it `chmod 600`):

  ```toml
  [sync]
  access_key_id = "..."
  secret_access_key = "..."
  ```
- **`credentials = "command"`** runs `credentials_command` and reads the key
  from what it prints. The format is the AWS CLI's `credential_process` JSON:
  `{"Version": 1, "AccessKeyId", "SecretAccessKey"}`, with an optional
  `"SessionToken"` and `"Expiration"`. So the key can live in the Keychain,
  1Password, an AWS CLI profile
  (`aws configure export-credentials --profile r2 --format process`) or
  anything else with a CLI. Keys with an `Expiration` are fetched again two
  minutes before they run out, mid-sync if need be.
- **`credentials = "wrangler"`** is for R2, with no key stored anywhere:

  ```toml
  [sync]
  endpoint = "https://<account-id>.r2.cloudflarestorage.com"
  bucket = "emuneko"
  credentials = "wrangler"
  r2_token_id = "<access-key-id>"   # of an R2 token for the bucket; its secret isn't needed
  # wrangler = "npx wrangler"       # if it isn't on PATH
  ```

  After a one-time `wrangler login`, each sync runs
  `wrangler auth token --json` for your Cloudflare login and sends it to
  Cloudflare's [temporary credentials API](https://developers.cloudflare.com/api/resources/r2/subresources/temporary_credentials/methods/create/).
  Cloudflare answers with an hour's key, cut from that R2 token, limited to
  read and write under `<prefix>/roms/` in the bucket. The account comes from
  the endpoint. Tested against R2 with a plain `wrangler login` (OAuth):
  Cloudflare takes it, though its docs only show an API token. The R2
  token is made once in the dashboard (R2 > Manage API Tokens > Create User
  API token, Object Read & Write, specific buckets); a `wrangler login`
  can't create one. If Cloudflare ever refuses the login, the error says
  so, and setting `CLOUDFLARE_API_TOKEN` to the R2 token's value makes
  wrangler hand that over instead (but then that value is a secret to keep
  somewhere).

  R2 refuses a session token in a listing's query string, so the listing
  is signed in an `Authorization` header and everything else with presigned
  URLs.

```sh
emuneko sync --dry-run          # show what would be copied, copy nothing
emuneko sync                    # copy both ways
emuneko sync --prefer local     # ...settling conflicts with the copies here (or remote)
```

Everything under the per-game folders is synced: ROMs, `.sav` files and
`game.toml`. Hidden files and `.tmp` files are not. Each file is compared by
MD5, which is also a single-PUT object's ETag on R2 and S3, so the bucket is
never downloaded just to compare. `~/.emuneko/sync.json` is the base: what
each file was at the last sync, nested by console and game. Against it:

- If only one side changed a file since the last sync, that side's copy is
  copied over.
- If both changed it to the same content, it's recorded as synced.
- If both changed it differently, it's a conflict. Nothing at all is copied,
  the conflicts are listed and the command exits 1. Rerun it with
  `--prefer local` or `--prefer remote`.
- A file on only one side gets copied to the other. Deletions aren't synced
  yet, so a file deleted on one side comes back from the other.

Uploads are conditional (`If-None-Match: *` for new files, `If-Match` on the
last known ETag otherwise), so another machine's write between the listing
and the upload fails the upload instead of being overwritten. They carry
`Content-MD5`, so a corrupted upload is refused. Downloads are checked
against the ETag and written atomically, and a download is refused if the
local file changed after the plan was made (a game still running, say). An
upload sends the file as it is at that moment and records exactly that. `sync.json` is
stamped with the bucket's URL. Pointed at a different bucket or prefix, it
starts over and treats matching files as synced, rather than reading every
file missing from the new bucket as deleted there.

Not every "S3-compatible" store supports all of this, so the first sync
with a bucket checks first. That's when `sync.json` is missing, or is
stamped with another endpoint, bucket or prefix than the config's. It runs
the conditional writes, the MD5 ETag and the `Content-MD5` check against a
scratch object under `roms/.emuneko-check/`, which sync never lists, then
deletes the object, so the access key needs delete permission too. If the
conditional writes don't hold, it refuses to sync, because machines could
overwrite each other's saves. The other two only warn. Later syncs with the
same bucket skip the check, and a dry run doesn't check, since it writes
nothing.

Requests are SigV4-signed and path-style
(`<endpoint>/<bucket>/<key>`), which R2, S3, MinIO, Garage, Ceph and the like
all accept. Listings are read leniently: some stores leave out ETags, and
those objects get a HEAD instead. The engine (`emuneko_core::sync`) is pure:
it plans against `Files` and `Remote` traits and has no I/O of its own, so
the browser app can sync through the same code later.

## Audio

`src/audio/`. We open the default output device with its default config
(rate, channel count, sample format). tetanes mixes mono f32 samples per
emulated frame at whatever rate it's told, so the NES core is simply set to
the device rate. mGBA produces stereo at the GBA's own rate (32768 Hz by
default; games can switch to 65536 Hz or other rates mid-run), so it hands out
its native rate and `Resampler` (`src/audio/resample.rs`) converts: cubic
(Catmull-Rom) interpolation per channel with the phase carried across frames
and across rate changes. Input already at the device rate passes through
untouched, so NES audio is bit-identical to before. `--dump-wav` uses the same
resampler to 48 kHz.

Each frame's samples go into a lock-free SPSC ring buffer (`rtrb`, 500 ms
capacity) as stereo frames (mono is duplicated). The cpal callback pops one
frame per output frame, plays L/R on a stereo device (the average on a mono
device and on any extra channels), converts to the device's sample format,
and plays silence on underrun. GBA audio is stereo end to end; NES audio is
mono on both speakers. `P` makes the callback play silence without consuming the
queue; `R` discards what was queued before the reset. After start-up and after
a reset the callback waits until a full device buffer is queued before playing,
so it never plays a fragment and immediately underruns.

Pacing is audio-driven: the main loop emulates a frame only once the queue
holds less than the target (33 ms), then sleeps 0.5–2 ms at a time until it does
again. Drawing is skipped (emulation isn't) when the queue is still below
target right after pushing a frame, meaning we're more than a frame behind —
the same rule as the timer path. If the queue stops draining for 250 ms, or
the stream reports an error, it gives up on audio and falls back to the timer.

Why not keep the timer and just queue audio? An NTSC NES runs at
1.789773 MHz / 29780.5 cycles = 60.0988 fps, so tetanes produces
48000 / 60.0988 ≈ 798.7 samples per frame — exactly 48000 per emulated second,
as measured by the CPU's clock. The DAC consumes 48000 per second as measured
by the sound card's crystal. The two clocks differ by tens of ppm and
`sleep` adds jitter, so with timer pacing the queue slowly fills (latency
creeps up until it overflows) or drains (periodic crackles). Letting the
consumer of the queue drive emulation removes the second clock: the queue
can't drift by construction. Video has no such constraint here — the terminal
has no vsync, so frames just go out when emulated (e.g. 60.0988 vs a 60 Hz
display is irrelevant).

## Kitty graphics

![kitty graphics renderer, shm, 4x pre-upscale](docs/kitty-shm.png)

<sub>Nova the Squirrel in a real kitty 0.42 window (`--renderer kitty`, shm, 4× pre-upscale).</sub>

`src/graphics/kitty.rs`. With `--renderer auto`, startup sends the graphics query
action (`a=q`, once with `t=d` and once with `t=s` pointing at a 1×1 shm
object) plus `CSI 16 t` (only if `TIOCGWINSZ` has no pixel size), followed by a
DA1 `CSI c` sentinel, in the same probe as the kitty keyboard query. Replies
are read straight from the tty, byte by byte, up to the DA1 answer, so key
presses that follow stay queued for the key decoder. No graphics answer before
DA1 → half-block.

- **Frames**: 24-bit RGB (`f=24`), re-transmitted every frame with `a=T` and a
  fixed image id + placement id. Re-transmitting an id atomically replaces the
  old image and its placement; the frame is wrapped in synchronized output
  (`CSI ?2026`), so there is no flicker. All commands use `q=2`, so kitty never
  writes responses into the input stream. Identical frames (memcmp against the
  last sent frame) are not sent at all.
- **Placement**: cell-based (`c=`/`r=`, `C=1`), so kitty scales on the GPU. The
  fit uses the real cell pixel size (`TIOCGWINSZ` `ws_xpixel/ws_ypixel`, else
  `CSI 16 t`, else 1:2), preserves aspect, and is centered; with
  `--integer-scale` the factor is floored. On resize the old placement is
  deleted (`a=d,d=I`) before the new one appears; on exit (and from the panic
  hook) the image is deleted.
- **Sharpness**: kitty samples images with linear filtering and the protocol has
  no nearest-neighbor option, so frames are pre-upscaled on the CPU by an
  integer factor k (nearest-neighbor). The GPU then only bridges the remaining
  < 2×, so edges stay sharp to within a screen pixel. The cost is k² more pixel
  data: trivial over shm, expensive over direct, hence the different defaults.
- **shm** (`t=s`): each frame goes into a fresh POSIX shm object
  (`/nesk<pid>.<seq>`, within macOS's 31-char limit); only its name travels over
  the tty. kitty unlinks objects after reading them. **Stale-object policy**: the
  last 64 names are remembered; when one falls out of that window it is
  `shm_unlink`ed by us (ENOENT = the terminal consumed it; success = it never
  did, counted as `stale` in the status line), and everything pending is
  unlinked on exit. A SIGKILL can still leak up to 64 objects.
- **direct** (`t=d`): zlib (`o=z`, fast level) → base64 → chunks of ≤ 4096
  bytes (`m=1` … `m=0`; continuation chunks carry only `m`/`q`). Works over SSH.

Measured in kitty 0.42.1 on Apple Silicon (SMB3 title-screen animation, 1100×800
pt window, 2× Retina):

| | tty bytes/frame | pixel data/frame | MB/s on the tty @ 60 fps | render (encode + send) |
|---|---|---|---|---|
| shm, 4× (1024×896) | ~120 B | 2.69 MB via shm | ~0.01 | ~0.65 ms |
| shm, 2× (512×448) | ~118 B | 672 KB via shm | ~0.01 | ~0.7 ms |
| direct, 1× (256×224) | ~14.9 KB | 10 KB zlib | ~0.9 | ~0.6 ms |
| direct, 2× (`--kitty-upscale 2`) | ~33 KB* | | ~1.6* | |
| static screen (any mode) | 0 B | — | 0 | — |

<sub>*from `--dump --renderer kitty` (headless, same animation).</sub>

The status line shows e.g. `kitty/shm 4x 1024x896 2688 KB shm | 564 sent 95 same`
(renderer/transmission, pre-upscale, sent pixel size, payload of the last frame,
frames sent vs. skipped as unchanged).

### Tests

```sh
cargo test --workspace                             # everything: unit tests, GBA save-ROM tests, tests/gba.rs and tests/snes.rs (headless), mgba-sys's layout checks, web's native tests
cargo test -p emuneko --no-default-features --features nes   # a one-console build (or --features gba)
EMUNEKO_TEST_S3=http://127.0.0.1:8014/emuneko-test EMUNEKO_TEST_S3_REGION=us-east-1 \
  EMUNEKO_SYNC_ACCESS_KEY_ID=testkey EMUNEKO_SYNC_SECRET_ACCESS_KEY=testsecret \
  cargo test -p emuneko syncs_two_libraries_through_s3   # sync against a real S3 server
python3 tools/pty_input_test.py path/to/game.nes     # end-to-end input, in a pseudo-terminal
python3 tools/pty_kitty_test.py path/to/game.nes     # end-to-end kitty graphics (also takes a .gba)
python3 tools/pty_audio_test.py path/to/game.nes 10  # live audio: queue level, fps, pause/reset
```

The pty tests play the terminal. `pty_input_test.py` answers (or ignores) the
kitty keyboard query, sends kitty key sequences (including AZERTY base-layout
keys and sub-frame taps), checks the `pad:` field on the status line, and checks
the error exit on terminals without the protocol. `pty_kitty_test.py` impersonates kitty: it answers the
graphics query, `CSI 16 t` and DA1, reads shm frames like kitty does (open,
check size, unlink) or reassembles chunked direct frames, and checks renderer
selection, escape structure (`a=T`, id reuse, `q=2`, sync output, chunking),
placement geometry, no output while frames are unchanged, delete-on-resize and
delete-on-exit, the stale-shm policy when frames are never read, no leaked shm
objects, half-block fallback when the query isn't answered, and `[graphics]`
in the config selecting the renderer and transmission, with `--renderer` /
`--kitty-transmit` overriding it. All three pty tests set `HOME` to a temp
dir, so a real `~/.emuneko/config.toml` doesn't affect them.

The S3 test runs only when `EMUNEKO_TEST_S3` is set, and it works with any
S3-compatible store. It writes under a fresh prefix. It requires the
store to pass the first-sync check completely and leave nothing
behind. Then it syncs two libraries both ways, including a conflict. To run it locally,
`cargo install s3s-fs --version 0.14.1 --features binary` (newer versions
need a newer Rust), then
`mkdir -p /tmp/s3/emuneko-test && s3s-fs --host 127.0.0.1 --access-key testkey --secret-key testsecret /tmp/s3`.
For R2, use `EMUNEKO_TEST_S3=https://<account-id>.r2.cloudflarestorage.com/<bucket>`
with an R2 API token's keys and leave out the region (`auto` is the default).
With `EMUNEKO_TEST_S3_ANY_TOKEN=1` (s3s-fs only, since it doesn't check
session tokens), the test also syncs with keys that carry made-up session
tokens. One set comes through `credentials = "wrangler"`, with a fake
wrangler and a stand-in for Cloudflare's API. The other comes from a
credentials command whose keys expire inside the refresh margin, so every
request fetches new ones.

`pty_audio_test.py` runs with `--volume 0` by default (real stream, no
sound), samples the status line for 10 s, and checks emu fps ≈ 60, the queue
stays in band without drifting, pause freezes the queue, and reset doesn't
underrun.

### Headless dump / benchmark

```sh
# Run 1700 frames with scripted input, print the last frame as ANSI, stats to stderr
cargo run --release -- game.nes --dump 1700 --dump-size 256x112 \
  --hold start:200-205 --hold right:1450-1700 > frame.ans
cat frame.ans                                  # view it in a terminal
python3 tools/ans2png.py frame.ans frame.png 4 8   # or render to PNG

# Also write the run's audio (48 kHz 16-bit; mono for NES, stereo for GBA/SNES);
# prints duration/peak/RMS
cargo run --release -- game.nes --dump 2400 --hold start:200-205 \
  --hold start:400-405 --hold start:600-605 --dump-wav run.wav > /dev/null
```

`--dump` is silent (audio mixing disabled) unless `--dump-wav` is given.

`--dump-png PATH` also writes the final frame as a 1:1 PNG. With
`--renderer kitty`, the dump still prints half-block ANSI but additionally
reports what the kitty renderer would send in direct mode (bytes/frame, frames
skipped as unchanged, encode time) and the shm payload size.

## Numbers (Apple Silicon, Nova the Squirrel)

| | 1:1 (256×112 cells) | half (128×56 cells) |
|---|---|---|
| Full redraw, avg | ~73 KB/frame (~4.4 MB/s @ 60 fps) | ~36 KB/frame (~2.2 MB/s) |
| Diffed, scrolling gameplay avg | ~6 KB/frame (~0.37 MB/s) | ~3.7 KB/frame (~0.22 MB/s) |
| Diffed, static screen | ~20 B/frame | ~20 B/frame |
| Emulation | ~0.8 ms/frame | ~0.8 ms/frame |
| Encode | ~0.13 ms/frame | ~0.06 ms/frame |

Raw palette output (the default) is what makes diffing effective; with
`--ntsc` the diff saves only ~25%.

## ROMs

No game ROMs are included. For a free NES test ROM, grab `nova.nes` from
[NovaSquirrel/NovaTheSquirrel releases](https://github.com/NovaSquirrel/NovaTheSquirrel/releases).
`tests/roms/flashcount/` has two tiny public-domain GBA ROMs written for the
tests (a Flash save boot counter), with their source; see its README.
`tests/roms/sramcount/` is the same idea for the SNES (SRAM).

## Licenses

GBA emulation uses [mGBA](https://github.com/mgba-emu/mgba) (Copyright ©
2013–2022 Jeffrey Pfau), licensed under the
[Mozilla Public License 2.0](https://www.mozilla.org/MPL/2.0/). Its unmodified
source is the git submodule `crates/mgba-sys/mgba` (tag 0.10.5), with its
`LICENSE` file; binaries built with the `gba` feature contain MPL-2.0 code,
whose source is available at that link.

SNES emulation uses [Snes9x](https://github.com/snes9xgit/snes9x) (copyright
the Snes9x authors listed in its `LICENSE`), whose license allows using,
modifying and distributing it free of charge for **non-commercial purposes
only**, with its license and copyright notice in every copy and derived
work; commercial use (selling it or software derived from it, bundling it
with commercial products) needs the copyright holders' permission. That's fine while emuneko is private, but it matters before a
public release or any commercial use: ship builds without the `snes`
feature, or get permission. Its unmodified source is the git submodule
`crates/snes9x-sys/snes9x` (tag 1.63), built with its own libretro frontend
(`libretro/libretro.cpp`) and `filter/snes_ntsc.c` (LGPL-2.1, by Shay Green).

PlayStation emulation uses
[Beetle PSX](https://github.com/libretro/beetle-psx-libretro) (a Mednafen
fork), licensed GPL-2.0, whose unmodified source is the git submodule
`crates/beetle-psx-sys/beetle-psx`; binaries built with the `ps1` feature
contain GPL-2.0 code. No BIOS is distributed.

NES emulation uses
[tetanes-core](https://github.com/lukexor/tetanes) (MIT/Apache-2.0).

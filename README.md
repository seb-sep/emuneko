<h1 align="center">
  <img src="assets/logo.svg" width="128" height="128" alt="">
  <br>emuneko
</h1>

An emulator frontend that lives entirely in the terminal, relying
on `kitty`'s [graphics](https://sw.kovidgoyal.net/kitty/graphics-protocol/) and [keyboard](https://sw.kovidgoyal.net/kitty/keyboard-protocol/) protocols,
with audio via `cpal`.

![emuneko running in kitty](assets/screenshot.png)

<p align="center"><sub><a href="https://goodboygalaxy.com/">Goodboy Galaxy</a> for the GBA</sub></p>

## Installation

Install ARM macOS and x86_64 Linux binaries from GitHub Releases:

```sh
curl -fsSL https://github.com/seb-sep/emuneko/releases/latest/download/install.sh | sh
```

Once installed, update in place with:

```sh
emuneko update
```

emuneko requires a terminal that supports the
[kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/)
(kitty, Ghostty, foot, Alacritty 0.13+, WezTerm with
`enable_kitty_keyboard = true`, etc.). 
Terminals without kitty graphics support will fall back to ASCII
halfblock rendering, you may need to tweak your text size to get this looking good.

## Basic Usage

```sh
emuneko                                               # open the interactive launcher
emuneko load -n "Super Mario World" smw.sfc           # import ROM file with name, console autodetects
emuneko load game.zip -n "Super Mario World"          # zip files also work
emuneko play "Super Mario World"                      # play a library game with its save
emuneko play "Super Mario World" --console snes       # narrow the search to one console
emuneko play "Super Mario World" -s                   # resume from the latest snapshot
emuneko path/to/game.gba                              # play a file detached (no save kept)
```

See [docs/usage.md](docs/usage.md) for launcher keys, library layout, and snapshots,
and [docs/controls.md](docs/controls.md) for controls and configuration.

## Console Support

- NES via [tetanes-core](https://github.com/lukexor/tetanes)
- SNES via [jgenesis snes-core](https://github.com/jsgroth/jgenesis)
- Sega Genesis / Mega Drive via [jgenesis genesis-core](https://github.com/jsgroth/jgenesis)
- GBA via [mGBA](https://github.com/mgba-emu/mgba)
- PlayStation via [Beetle PSX](https://github.com/libretro/beetle-psx-libretro)
  - d-pad support only
  - see [docs/psx.md](docs/psx.md) for BIOS and multi-disc usage
- Nintendo DS via [melonDS](https://github.com/melonDS-emu/melonDS)

## Build

Requires Rust (2024 edition). All six consoles are enabled by default:

```sh
git clone --recursive https://github.com/seb-sep/emuneko.git
# or, in an existing clone:
git submodule update --init
cargo build --release
```

Each console's support is gated behind a specific Cargo flag.
Some of them need extra dependencies:

- `nes`, `snes`, `genesis` — pure Rust only (no C toolchain needed).
- `gba` — `cmake` (3.5+), a C compiler, and `libclang` (`libclang-dev` on Debian/Ubuntu).
- `ps1` — a C compiler and `libclang`.
- `nds` — `cmake` and a C++17 compiler.
- `snes9x` (off by default) — a C++17 compiler and `libclang`.
Linux source builds also need `libasound2-dev` and `pkg-config` for `cpal` audio support.

To build a subset of consoles (for example, pure-Rust consoles only):

```sh
cargo build --release --no-default-features --features nes,snes,genesis
```

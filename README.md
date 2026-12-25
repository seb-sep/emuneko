<h1 align="center">
  <img src="web/logo.svg" width="128" height="128" alt="">
  <br>emuneko
</h1>

A multi-console retro emulator frontend that renders directly in the terminal
with Unicode half-block characters, or with real pixels via the
[kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/),
with audio via `cpal`.

![gameplay at 1:1](docs/gameplay-1x.png)

<sub>Nova the Squirrel (GPL-3.0 homebrew) at 1:1 — 256×112 cells, rendered from actual ANSI output.</sub>

## Installation

Prebuilt binaries are published on
[GitHub Releases](https://github.com/seb-sep/emuneko/releases) for Apple Silicon
macOS (`aarch64-apple-darwin`) and x86_64 Linux (`x86_64-unknown-linux-gnu`,
glibc 2.34+ and `libasound.so.2`):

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

## Usage

```sh
emuneko                                               # open the interactive launcher
emuneko load "path/to/Game (USA).zip" game.nes        # import ROMs into ~/.emuneko/roms
emuneko load -n "Super Mario Bros. 3" smb3.nes        # import with a custom name
emuneko load disc1.cue disc2.cue disc3.cue -n "FF7"   # import a multi-disc PS1 game
emuneko load ~/bios/                                  # install PS1 BIOS files
emuneko play "super mario"                            # play a library game with its save
emuneko play "super mario" --console snes             # narrow the search to one console
emuneko play "super mario" -s                         # resume from the latest snapshot
emuneko play ff7 --disc 2                             # start a multi-disc game on disc 2
emuneko path/to/game.gba                              # play a file detached (no save kept)
```

Other helpful commands: `emuneko list` (`ls`), `emuneko config guide` /
`emuneko config edit`, `emuneko sync`, and `emuneko tidy`. See
[docs/usage.md](docs/usage.md) for launcher keys, controls, snapshots,
configuration, and PlayStation setup.

## Changing controls

Key bindings live in `~/.emuneko/config.toml`, per console:

```toml
[snes.bind]
y = "j"
b = "k"
x = "u"
a = "i"
```

`emuneko config guide` has the steps, every button and key name, and the
defaults. It's written so a coding agent can do this for you: ask it to run that
command and set up the controls you want.

## Game support

| Console | Feature | Extensions | Core | Notes |
| --- | --- | --- | --- | --- |
| NES | `nes` | `.nes` (or `.zip`) | [tetanes-core](https://github.com/lukexor/tetanes) | Battery PRG-RAM saves |
| Game Boy Advance | `gba` | `.gba`, `.agb` (or `.zip`) | [mGBA](https://github.com/mgba-emu/mgba) 0.10.5 | Built-in HLE BIOS; SRAM, Flash, EEPROM, RTC |
| Super Nintendo | `snes` | `.sfc`, `.smc` (or `.zip`) | [jgenesis](https://github.com/jsgroth/jgenesis) `snes-core` | Pure Rust; opt-in `snes9x` feature also available |
| Sega Genesis / Mega Drive | `genesis` | `.md`, `.gen`, `.smd` (or `.zip`) | [jgenesis](https://github.com/jsgroth/jgenesis) `genesis-core` | Pure Rust; battery SRAM saves |
| PlayStation | `ps1` | `.cue`, `.m3u`, `.chd`, `.pbp` | [Beetle PSX](https://github.com/libretro/beetle-psx-libretro) | Requires your own PS1 BIOS; digital pad, multi-disc (`F6`) |
| Nintendo DS | `nds` | `.nds` (or `.zip`) | [melonDS](https://github.com/melonDS-emu/melonDS) | Dual-screen layout |

No commercial ROMs or BIOS images are included.

## Build from source

Requires Rust (2024 edition). All six consoles are enabled by default:

```sh
git clone --recursive git@github.com:seb-sep/emuneko.git
# or, in an existing clone:
git submodule update --init
cargo build --release
```

Native build dependencies by feature:

- `nes`, `snes`, `genesis` — pure Rust only (no C toolchain needed).
- `gba` — `cmake` (3.5+), a C compiler, and `libclang` (`libclang-dev` on Debian/Ubuntu).
- `ps1` — a C compiler and `libclang`.
- `nds` — `cmake` and a C++17 compiler.
- `snes9x` (off by default) — a C++17 compiler and `libclang`.

To build a subset of consoles (for example, pure-Rust consoles only):

```sh
cargo build --release -p emuneko --no-default-features --features nes,snes,genesis
```

(`-p emuneko` avoids cargo unifying features across the workspace.)

Prebuilt releases are cut manually via `.github/workflows/release.yml`
(`workflow_dispatch`).

## Documentation

- [docs/usage.md](docs/usage.md) — launcher, library layout, snapshots, PlayStation setup, input, and configuration
- [docs/saves.md](docs/saves.md) — battery save internals per console
- [docs/sync.md](docs/sync.md) — S3 / Cloudflare R2 library sync and credentials
- [docs/architecture.md](docs/architecture.md) — workspace layout, `Core` trait, half-block & kitty graphics renderers, audio pacing, tests, and benchmarks
- [docs/gba-test-roms.md](docs/gba-test-roms.md) — writing homebrew GBA test ROMs

## Licenses

emuneko's own code is licensed under the [MIT License](LICENSE). Default release
binaries statically link GPL-3.0 emulator cores (`jgenesis`, `melonDS`, and
`Beetle PSX`), so combined default binaries are distributed under the terms of
the **GNU General Public License v3.0 (GPL-3.0-only)** as a whole.

Upstream emulator cores:

- **NES** — [tetanes-core](https://github.com/lukexor/tetanes) (MIT / Apache-2.0)
- **GBA** — [mGBA](https://github.com/mgba-emu/mgba) 0.10.5 (MPL-2.0; unmodified submodule `crates/mgba-sys/mgba`)
- **SNES & Sega Genesis / Mega Drive** — [jgenesis](https://github.com/jsgroth/jgenesis) `v0.15.1` (GPL-3.0-only)
- **PlayStation** — [Beetle PSX](https://github.com/libretro/beetle-psx-libretro) (GPL-2.0-or-later; unmodified submodule `crates/beetle-psx-sys/beetle-psx`)
- **Nintendo DS** — [melonDS](https://github.com/melonDS-emu/melonDS) (GPL-3.0-or-later; unmodified submodule `crates/melonds-sys/melonds`)
- **Optional legacy SNES backend (`snes9x`, off by default)** — [Snes9x](https://github.com/snes9xgit/snes9x) 1.63 (non-commercial license, incompatible with GPL distribution; excluded from default and release builds)

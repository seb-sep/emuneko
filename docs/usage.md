# Usage, Input, and Configuration

## Launcher

`emuneko` on its own opens the launcher (`src/launcher.rs`): the library as a
tree, games nested under their console and each game's snapshots under it
(newest first), with its save and snapshot count.

| Key | Does |
| --- | --- |
| ↑/↓, k/j (Ctrl+P/N) | move; held, they repeat |
| PgUp/PgDn, Ctrl+U/D | a screen at a time |
| g/G, Home/End | top/bottom |
| Enter | on a console: open/close it; on a game: play it; on a snapshot: play from it |
| →/l | open (a console's games, a game's snapshots) |
| ←/h | close, or go up to the parent |
| d | delete the selected game or snapshot (prompts for confirmation) |
| s | run `emuneko sync` |
| q, Escape, Ctrl+C | quit |

Quitting a game brings you back to the launcher, on the same game, with the
library read again (so a snapshot just taken is there). If a game can't start,
the reason is shown on the launcher's bottom line. These keys are fixed; the
config's bindings are for playing.

## Library

`emuneko load ROM...` sets games up in `~/.emuneko/roms`: one folder per game,
per console. The folder's name is the game's name; the files in it have fixed
names: the ROM (extracted, if it came in a zip), its battery save, and
`game.toml`:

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

Nothing but the folder carries the name, so renaming a game is renaming its
folder.

- **Names** come from the ROM's file name without the extension (the entry's,
  for a zip), since iNES headers carry no title and No-Intro style names are the
  best around. `/`, `\` and `:` become `-`. A different ROM with a name that's
  taken gets `Name (2)`. `emuneko load -n NAME ROM` (`--name`) picks the name
  instead (one ROM at a time; an error if another game already has it).
- **Loading the same ROM again** (same console, CRC32, size and bytes, from
  anywhere, under any name) says it's already there and changes nothing.
- **An existing save** next to the source (`Game.zip` → `Game.sav`) is copied
  into the new folder as `save.sav`; the original is left alone.
- **`emuneko play NAME`** finds the game ignoring case and punctuation: an exact
  name first, then names containing the whole query (`megaman 2` →
  `Mega Man 2 (USA)`, not `Mega Man Zero 2`), then names containing every word.
  If that's still several games, it lists them; `--console` narrows the search.
- **`emuneko list`** (`ls`) prints console, name, save (size and age) and how
  many snapshots. `emuneko list CONSOLE` (`nes`, `gba`, `snes`, `genesis`,
  `ps1`, `nds`) lists one console's games; `emuneko list NAME` lists the games
  NAME matches, each with its snapshots. It only reads: folders not on the fixed
  names are marked `(untidy)`.
- The library is just folders: one added by hand (a ROM named after its folder,
  or the only ROM in it) is found without `game.toml`, and played with the
  `.sav` beside its ROM. Reading the library never changes it.
- **`emuneko tidy`** moves such folders, and ones from before the fixed names
  (`<game>.gba`, `<game>.sav`, a `name` and `rom` in `game.toml`), onto the
  fixed names: the ROM becomes `rom.<ext>`, the `.sav` beside it `save.sav`, and
  `game.toml` loses the old fields. Nothing is overwritten (a folder that
  already has a `save.sav` keeps it). `emuneko tidy -n` (`--dry-run`) shows what
  it would do.

## Snapshots

A snapshot is the whole console at one moment (memory, CPU, video, sound, and
the cartridge's save memory), as its emulator serializes it. The `snapshot` key
(`t` by default; `[commands] snapshot` in the config) takes one while playing a
library game, into the game's `snapshots/` folder, named after the UTC time
(`2026-11-07T15-04-05Z.ens`; `-2`, `-3`... for more in the same second). The
status line says so for a few seconds. Detached games have nowhere to keep one,
so the key just says that.

`emuneko play NAME -s` (`--snapshot`) starts from the latest instead of booting;
`-s TIME` from the one with that time, or the only one whose time starts that
way (`-s 2026-11-07T15`; `:` works for `-`). `emuneko play -s NAME` works too.
`emuneko list NAME` shows a game's snapshots.

By default nothing is snapshotted automatically. With `on_quit = true` in the
config's `[snapshots]` section, quitting takes one, named
`<UTC time>-auto.ens`; only the newest `keep` (3) of those are kept, and
snapshots from the key are never deleted.

Restoring brings the cartridge's save memory back to what it was too, and the
battery save follows it (on the GBA right away, on the NES and SNES once it
settles, as when the game saves). So loading an old snapshot and playing on
overwrites `save.sav` with that older save. Take a snapshot first if you might
want the current one back.

`.ens` files are emuneko's: a small header (console, emulator and version, the
ROM's CRC32 and size, when it was taken), then the emulator's own state. A file
that isn't a snapshot, or is for another console, ROM or emulator, is refused
before the emulator sees it; each emulator then checks its own version and
contents, and a state it can't load is an error that leaves nothing changed.
Snapshots from an older version of an emulator usually load; from a newer one,
they may not. `emuneko sync` syncs them with the rest of the game's folder.

## Detached play

`emuneko ROM` plays a file **detached**: nothing is added to the library, and no
save is read or written; what the game saves lasts until you quit (the status
line says `not kept`).

The console comes from the extension (`.nes`, `.gba`/`.agb`, `.sfc`/`.smc`,
`.md`/`.gen`/`.smd`, `.cue`/`.m3u`/`.chd`/`.pbp`, `.nds`). For a `.zip`, the
first matching ROM entry is used, read in memory (the zip isn't extracted or
modified). Stored and deflated zip entries are supported (no ZIP64 or
encryption).

Shrink your terminal font (or go fullscreen) to get closer to 256×113 cells
(NES) or 240×81 cells (GBA) for 1:1 half-block rendering.

Top-level CLI flags:

- `--renderer auto|halfblock|kitty` — video backend (overrides `[graphics] renderer`, default `auto`).
- `--config PATH` — config file to read instead of `~/.emuneko/config.toml`.
- `--disc N` — PS1 multi-disc game: start on disc N (from 1).

`emuneko play` additionally accepts `--console <nes|gba|snes|genesis|ps1|nds>`
to narrow a game search and `-s [<TIME>]` to boot from a snapshot.

## PlayStation

Beetle PSX (software renderer, interpreter CPU) plays discs with the digital pad
only: no analog sticks, no L3/R3. It is built for games like Final Fantasy VII
that need nothing more.

The pad, on the same hand-picked keys as the other consoles (`[ps1.bind]`):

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

**BIOS.** Not included, and not optional: the console won't boot without one.
`emuneko load FILE_OR_FOLDER` installs any argument that is exactly 512 KiB
without a ROM extension (or each such file in a folder) into
`~/.emuneko/roms/ps1/bios/`, named by the version in its header
(`psx-v3.0-na-19961118.bin`); nothing is overwritten, and a refused file says
why. `emuneko list` shows the BIOS installed per region. Each game boots with
the best BIOS of the region the core asks for (v3.0 first, then the newest); a
missing one is an error naming the region and what you have. The boot animation
plays; emuneko doesn't skip it.

**Discs.** `.cue` (with its `.bin` files), `.chd`, `.pbp` and `.m3u` playlists.
`emuneko load` takes several `.cue`s as one multi-disc game (or a playlist),
keeps them in the game's folder and writes a `rom.m3u` in disc order; library
discovery stays read-only, and `emuneko tidy` is the only cleanup. A game passed
by path (`emuneko game.cue`) is played detached, like a ROM.

**Changing discs.** `F6` (`next_disc` under `[commands]`) opens the tray, and
half a second later closes it on the next disc, wrapping around; the status line
shows `disc 2/3`. `--disc N` starts on disc N (from 1) and is ignored when
restoring a snapshot, since the snapshot holds its own disc.

**Saves.** Memory card 1 is the game's save (`save.sav`, as for the other
consoles, `memory card` in the status line); card 2 is off. Snapshots carry the
disc in the drive, the card and everything else.

The libretro layer, option table and test notes are in
[plans/ps1-beetle-psx.md](plans/ps1-beetle-psx.md). Set
`EMUNEKO_PS1_BIOS=path/to/bios.bin` to run the BIOS-dependent core tests.

## Input

emuneko requires the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/)
for real press/release events, and exits with an explanation if the terminal
doesn't answer its support query (`CSI ? u`). Supported by kitty, Ghostty, foot,
Alacritty (0.13+), WezTerm (with `enable_kitty_keyboard = true`) and others.

There is no TUI library: `src/term.rs` handles raw mode, the alternate screen,
window size and a single startup probe (graphics queries, `CSI ? u`, then a DA1
sentinel), and `src/input/kitty.rs` decodes kitty key events into emuneko's own
types.

- **Flags** 1 | 2 | 4 | 8 (`CSI > 15 u`): disambiguate, report
  press/repeat/release, report alternate keys, report every key (including
  Enter/Tab/Backspace and bare modifiers) as an escape code. Popped on exit
  (before leaving the alternate screen, since kitty keeps one flag stack per
  screen).
- **Physical keys**: bindings use the *base layout key* (the key's position on a
  US layout) when the terminal sends one, so WASD and Z/X keep their shape on
  AZERTY, Dvorak, etc. Without it, the key code is used.
- **Edges only**: the decoder emits key down/up; key repeat is dropped.
- **Per-frame sampling** (`src/input/mod.rs`): a button counts as pressed for a
  frame if its key is held, or was pressed since the previous frame, so a tap
  shorter than one frame still reaches the game.

Physical keys are tracked rather than buttons, so holding Right + D and
releasing one keeps the D-pad held. Focus-change reporting is enabled, and
losing focus clears all held keys (release events for keys let go in another
window never arrive). Hotkeys never reach the pad. The status line shows the
held buttons.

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

`P` pause (shows the controls overlay) · `R` reset · `fast_forward` (no default
key) hold for 4x speed · `Tab` toggle stats line · `T` take a snapshot · `F6`
next disc · `Q` / `Esc` / `Ctrl-C` quit (press again to confirm).

Run `emuneko config guide` for the full default bindings of every console
(including Genesis, PS1, and NDS).

To debug a lost or stuck button, `EMUNEKO_INPUT_LOG=/tmp/input.log emuneko ...`
logs every read from the terminal (the raw bytes and the key events decoded from
them) and every change in the pad the game sees, with times and frame numbers.

## Configuration

Settings are read from `~/.emuneko/config.toml` (or `--config PATH`). With no
file, everything has its built-in default. The file is TOML and every entry is
optional.

[`config.example.toml`](../config.example.toml) is the full default file, with
comments; `emuneko config init` writes exactly that to `~/.emuneko/config.toml`
(a unit test keeps the two identical). The `config` subcommands:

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
`# from file, line N`, the rest `# default`; a default that lost keys to another
binding says which and where. A ROM file literally named `config` runs with
`emuneko ./config`.

A binding is a single physical key, named by its unshifted US-layout character
(`x`, `1`, `/`, `space`) or by name (`enter`, `up`, `f5`, `kp0`, `leftshift`, or
`shift` for either side); web `KeyboardEvent.code` names like `KeyX` and
`ArrowUp` work too. There are no modifier combos. Setting a command or button
replaces its defaults, and keys you assign are removed from the defaults you
didn't touch. Otherwise a key bound twice is an error naming both lines. Ctrl-C
always quits.

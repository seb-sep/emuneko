# Usage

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

`emuneko load ROM` sets a game up in `~/.emuneko/roms`: one folder per game,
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
  instead (an error if another game already has it).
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

# PlayStation

Beetle PSX (software renderer, interpreter CPU) plays discs with the digital pad
only: no analog sticks, no L3/R3. It is built for games like Final Fantasy VII
that need nothing more.

```sh
emuneko load scph5501.bin                             # install a PS1 BIOS file
emuneko load disc1.cue disc2.cue disc3.cue -n "FF7"   # import a multi-disc PS1 game
emuneko play ff7 --disc 2                             # start a multi-disc game on disc 2
```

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
`emuneko load FILE` installs a file that is exactly 512 KiB without a ROM
extension into `~/.emuneko/roms/ps1/bios/`, named by the version in its header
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

Set `EMUNEKO_PS1_BIOS=path/to/bios.bin` to run the BIOS-dependent core tests.

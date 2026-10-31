# nes-halfblock

A proof-of-concept NES emulator frontend that renders directly in the terminal
with Unicode half-block characters. No audio.

Emulation is done by [`tetanes-core`](https://crates.io/crates/tetanes-core);
this crate is only the terminal frontend (video + input + frame pacing).

![gameplay at 1:1](docs/gameplay-1x.png)

<sub>Nova the Squirrel (GPL-3.0 homebrew) at 1:1 — 256×112 cells, rendered from a `--dump` of the actual ANSI output.</sub>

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

Two keyboard backends (`src/input.rs`), picked with `--input auto|kitty|legacy`:

- **kitty** — enables the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/)
  (flags 1 | 2 | 8: disambiguate, report press/repeat/release, report text keys
  as events). Key state is exact. Supported by kitty, Ghostty, WezTerm, iTerm2,
  Alacritty, foot, Rio, Warp, Windows Terminal, and others.
- **legacy** — plain terminal input, which only reports presses plus OS
  auto-repeat. A key counts as held until its events go quiet: a long window
  after the first press (to cover the delay before auto-repeat starts), then a
  short one once repeats arrive. On macOS the windows are derived from
  `defaults read -g InitialKeyRepeat/KeyRepeat` (+ slack); override with
  `--legacy-initial-ms` / `--legacy-repeat-ms`. Limitations: taps last the
  whole initial window, releases lag by the repeat window, and since the OS
  only repeats the most recent key, holding Right while tapping Jump drops Right.
- **auto** (default) — sends the kitty support query (`CSI ? u`) and uses kitty
  if the terminal answers, otherwise legacy.

Both backends track physical keys, so holding Right + D and releasing one keeps
the D-pad held. Focus-change reporting is enabled, and losing focus clears all
held keys (release events for keys let go in another window never arrive).
The status line shows the active backend and the currently held buttons.

| NES | Keys |
|---|---|
| D-pad | Arrows / WASD |
| A | X / K |
| B | Z / J |
| Start | Enter |
| Select | Space / Backspace / Shift (kitty only) |

`P` pause · `R` reset · `Tab` toggle stats line · `Q` / `Esc` / `Ctrl-C` quit

## Usage

```sh
cargo run --release -- path/to/game.nes
```

Shrink your terminal font (or go fullscreen) to get closer to 256×113 cells for 1:1.

Options:

- `--integer-scale` — only upscale by whole factors.
- `--no-crop` — show all 240 lines instead of cropping 8 lines of overscan top/bottom.
- `--ntsc` — use tetanes' NTSC composite filter (CRT look, but pixels change every frame so diffing stops helping).
- `--no-diff` — redraw every cell every frame (for bandwidth comparison).

### Tests

```sh
cargo test                                      # input backend unit tests
python3 tools/pty_input_test.py path/to/game.nes  # end-to-end, in a pseudo-terminal
```

The pty test plays the terminal: it answers (or ignores) the kitty query, sends
kitty / legacy key sequences, and checks the `pad:` field on the status line.

### Headless dump / benchmark

```sh
# Run 1700 frames with scripted input, print the last frame as ANSI, stats to stderr
cargo run --release -- game.nes --dump 1700 --dump-size 256x112 \
  --hold start:200-205 --hold right:1450-1700 > frame.ans
cat frame.ans                                  # view it in a terminal
python3 tools/ans2png.py frame.ans frame.png 4 8   # or render to PNG
```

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

No ROMs are included. For a free test ROM, grab `nova.nes` from
[NovaSquirrel/NovaTheSquirrel releases](https://github.com/NovaSquirrel/NovaTheSquirrel/releases).

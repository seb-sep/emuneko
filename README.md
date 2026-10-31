# nes-halfblock

A proof-of-concept NES emulator frontend that renders directly in the terminal
with Unicode half-block characters, or with real pixels via the
[kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/)
when the terminal supports it. No audio.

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

- `--renderer auto|halfblock|kitty` — video backend (default `auto`: kitty graphics if the terminal answers the query, else half-block).
- `--kitty-transmit auto|shm|direct` — how kitty frames are transmitted (default `auto`: shared memory if the terminal can read it, else direct).
- `--kitty-upscale N` — pre-upscale kitty frames by N before sending (default: auto, up to 4× with shm, 1× with direct).
- `--integer-scale` — only upscale by whole factors.
- `--no-crop` — show all 240 lines instead of cropping 8 lines of overscan top/bottom.
- `--ntsc` — use tetanes' NTSC composite filter (CRT look, but pixels change every frame so diffing stops helping).
- `--no-diff` — redraw every cell every frame (for bandwidth comparison).

## Kitty graphics

![kitty graphics renderer, shm, 4x pre-upscale](docs/kitty-shm.png)

<sub>Nova the Squirrel in a real kitty 0.42 window (`--renderer kitty`, shm, 4× pre-upscale).</sub>

`src/kitty_gfx.rs`. With `--renderer auto`, startup sends the graphics query
action (`a=q`, once with `t=d` and once with `t=s` pointing at a 1×1 shm
object) plus `CSI 16 t` (only if `TIOCGWINSZ` has no pixel size), followed by a
DA1 `CSI c` sentinel. Replies are read straight from the tty up to the DA1
answer, *before* the kitty keyboard query, so neither query swallows the
other's reply. No answer before DA1 → half-block.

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
cargo test                                      # input + kitty encoder unit tests
python3 tools/pty_input_test.py path/to/game.nes  # end-to-end input, in a pseudo-terminal
python3 tools/pty_kitty_test.py path/to/game.nes  # end-to-end kitty graphics
```

The pty tests play the terminal. `pty_input_test.py` answers (or ignores) the
kitty keyboard query, sends kitty / legacy key sequences, and checks the `pad:`
field on the status line. `pty_kitty_test.py` impersonates kitty: it answers the
graphics query, `CSI 16 t` and DA1, reads shm frames like kitty does (open,
check size, unlink) or reassembles chunked direct frames, and checks renderer
selection, escape structure (`a=T`, id reuse, `q=2`, sync output, chunking),
placement geometry, no output while frames are unchanged, delete-on-resize and
delete-on-exit, the stale-shm policy when frames are never read, no leaked shm
objects, and half-block fallback when the query isn't answered.

### Headless dump / benchmark

```sh
# Run 1700 frames with scripted input, print the last frame as ANSI, stats to stderr
cargo run --release -- game.nes --dump 1700 --dump-size 256x112 \
  --hold start:200-205 --hold right:1450-1700 > frame.ans
cat frame.ans                                  # view it in a terminal
python3 tools/ans2png.py frame.ans frame.png 4 8   # or render to PNG
```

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

No ROMs are included. For a free test ROM, grab `nova.nes` from
[NovaSquirrel/NovaTheSquirrel releases](https://github.com/NovaSquirrel/NovaTheSquirrel/releases).

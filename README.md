# emuneko

A proof-of-concept NES emulator frontend that renders directly in the terminal
with Unicode half-block characters, or with real pixels via the
[kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/)
when the terminal supports it, with audio via `cpal`.

Emulation is done by [`tetanes-core`](https://crates.io/crates/tetanes-core);
this crate is only the terminal frontend (video + input + audio output + frame pacing).

![gameplay at 1:1](docs/gameplay-1x.png)

<sub>Nova the Squirrel (GPL-3.0 homebrew) at 1:1 — 256×112 cells, rendered from a `--dump` of the actual ANSI output.</sub>

## Layout

Each layer has its own folder. `graphics/` and `audio/` see only the data types
in `cores/` (`Frame`, `Samples`) and never each other. `input/` knows no
consoles: it defines the `PadButton` trait and `PadState`, and each core
brings its own button enum. The list of known consoles lives in
`cores/mod.rs` (`CONSOLES`).

```
src/
├── main.rs            CLI, run loop and --dump, generic over any Core
├── term.rs            raw mode, alternate screen, window size, startup probe
├── cores/
│   ├── mod.rs         Core trait, VideoSpec, FrameOutput, console registry
│   ├── frame.rs       Frame (strided RGBA8 view), Rect
│   ├── samples.rs     Samples (f32 PCM), AudioFormat, Channels
│   └── nes.rs         TetanesCore and NesButton
├── graphics/
│   ├── mod.rs         Renderer trait, Rendered, Stats
│   ├── halfblock.rs   ▀ truecolor renderer
│   └── kitty.rs       kitty graphics protocol renderer
├── audio/
│   ├── mod.rs
│   ├── output.rs      cpal output stream and sample ring
│   ├── pacer.rs       audio-clock / timer frame pacing
│   └── wav.rs         --dump-wav writer
└── input/
    ├── mod.rs         Command, Keymap, PadState, per-frame sampling
    ├── keys.rs        PhysKey, Mods, KeyEvent, KeyboardProtocol trait
    ├── kitty.rs       kitty keyboard protocol decoder
    └── config.rs      ~/.emuneko/config.toml, generic over PadButton
```

## Cores

The frontend talks to the emulator only through the `Core` trait in
`src/cores/mod.rs`; `src/cores/nes.rs` (`TetanesCore`) is the only code that knows about
tetanes. Each frame, `Core::step` takes a `PadState` of the core's button enum
and returns a `FrameOutput`:

- `Frame`: a borrowed, strided RGBA8 image (`data: &[u8]`, `width`, `height`,
  `pitch` in bytes between rows), the same layout as libretro, SDL or FFmpeg
  frames. `Frame::crop` is a zero-copy view; renderers only ever see frames.
- `Samples`: f32 PCM with an `AudioFormat` (rate, mono/stereo), interleaved and
  nominally in [-1, 1]; outputs clamp.

`Core::video()` gives the frame rate (for pacing) and the visible area (the NES
overscan crop, ignored with `--no-crop`). A core with another native pixel
format converts to RGBA8 in its adapter. Renderers (`Renderer` in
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
status line) never reach the pad. The status line shows the held buttons.

| NES | Keys |
|---|---|
| D-pad | Arrows / WASD |
| A | X / K |
| B | Z / J |
| Start | Enter |
| Select | Space / Backspace / Shift |

`P` pause · `R` reset · `Tab` toggle stats line · `Q` / `Esc` / `Ctrl-C` quit

### Key bindings

Bindings are read from `~/.emuneko/config.toml` (or `--config PATH`). With
no file, every console uses its built-in defaults.
[`config.example.toml`](config.example.toml) lists every option with its
default:

```toml
[commands]
pause = ["p", "f2"]  # one key or a list

[bind.nes]           # one section per console
a = ["x", "k"]
start = "enter"
select = []          # unbind
```

A binding is a single physical key, named by its unshifted US-layout
character (`x`, `1`, `/`, `space`) or by name (`enter`, `up`, `f5`, `kp0`,
`leftshift`, or `shift` for either side); web `KeyboardEvent.code` names like
`KeyX` and `ArrowUp` work too. There are no modifier combos. Setting a
command or button replaces its defaults, and keys you assign are removed from
the defaults you didn't touch.

Each console has a fixed button enum implementing `PadButton` (`NesButton` in
`src/cores/nes.rs`, whose `CONSOLE` is `"nes"`), and its `[bind.<console>]`
section deserializes straight into it, as `[commands]` does into `Command`.
`src/input/config.rs` is generic: `Config::keymap::<B>()` parses only `B`'s
section. An unknown button or command is a serde error with its line number.
The file is then resolved into a key → action table, and every key must be
bound at most once across `[commands]` and the pad; a duplicate is an error
naming both lines. `cores::keymap` checks the section of every console in
`cores::CONSOLES`, not just the running one's, and rejects unknown section
names (with their line). Adding a console means adding its enum and one
`Console::of::<B>()` line there; nothing under `src/input/` changes. Ctrl-C
always quits.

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
- `--mute` — no audio; frames are paced by a 60.0988 fps timer instead.
- `--volume V` — output volume 0.0–1.0 (default 1). `--volume 0` keeps the
  stream and audio-driven pacing but plays silence (handy for automated runs).
- `--audio-buffer-ms MS` — audio pacing target, 20–250 (default 33, ~2 frames).
  Lower is less latency, higher tolerates terminal stalls better.

The status line shows `audio 48k q=45ms` (device rate and audio queued after
the latest frame, i.e. target plus up to one frame), plus ` xrun=N` if the
device ever ran dry. Otherwise it says `muted`, `no audio` (no device / stream
failed to open; the reason is printed before the game starts), or `audio lost`
(the stream stopped mid-game; pacing falls back to the timer).

## Audio

`src/audio/`. tetanes mixes mono f32 samples per emulated frame at whatever
rate it's told; we open the default output device with its default config
(rate, channel count, sample format), call `deck.set_sample_rate` with that
rate, and push each frame's samples into a lock-free SPSC ring buffer
(`rtrb`, 500 ms capacity). The cpal callback pops one sample per output frame,
copies it to every channel, converts to the device's sample format, and plays
silence on underrun. `P` makes the callback play silence without consuming the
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
cargo test                                         # key decoder, key names/config, input, probe, audio/pacing, kitty encoder unit tests
python3 tools/pty_input_test.py path/to/game.nes     # end-to-end input, in a pseudo-terminal
python3 tools/pty_kitty_test.py path/to/game.nes     # end-to-end kitty graphics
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
objects, and half-block fallback when the query isn't answered.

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

# Also write the run's audio (48 kHz mono 16-bit); prints duration/peak/RMS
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

No ROMs are included. For a free test ROM, grab `nova.nes` from
[NovaSquirrel/NovaTheSquirrel releases](https://github.com/NovaSquirrel/NovaTheSquirrel/releases).

# Architecture & Internals

## Layout

Two crates and two frontends. `crates/emuneko-core` is the emulation side with
no I/O of its own: the `Core` trait, the console cores behind it, each console's
button enum, battery saves through a `SaveStore`, sync planning, and ROM
detection. The terminal app (`src/`) and the browser app (`web/`) are frontends
on top of it; neither knows which emulator is running.

In the terminal app each layer has its own folder. `graphics/` and `audio/` see
only the core's data types (`Frame`, `Samples`) and never each other. `input/`
knows no consoles: it turns key events into the core's `PadState`, and each core
brings its own button enum. The consoles are `emuneko_core::rom::Console`;
`cores/mod.rs` turns it into `consoles()`, the config's view of them. Saves know
no consoles or emulators either: cores get a `Battery` and hand it their save
memory. `config/` sits on top of `input/` and `graphics/`: it deserializes
straight into their types (`Command`, each `PadButton` enum, `RendererMode`,
`TransmitMode`), and neither of them knows about it. It knows no consoles
either; callers hand it `cores::consoles()`.

Both frontends open games the same way: `emuneko_core::cores::open` reads a
ROM's console, opens the right core and hands it to the frontend's `WithCore`
visitor, which is generic over `Core`. So nothing outside the core crate names a
core, and adding a console touches the core crate (its core, its button enum, a
`Console` variant) and nothing else, bar the terminal's default keys and the web
app's touch pad, which is designed per console.

```
crates/emuneko-core/src/   (no terminal, audio device or browser code)
├── lib.rs
├── cores/
│   ├── mod.rs         Core trait, VideoSpec (and crop), FrameOutput, status_line
│   ├── open.rs        open(): the core for a ROM, handed to a WithCore visitor
│   ├── frame.rs       Frame (strided RGBA8 view), Rect
│   ├── libretro/      generic libretro frontend, LibretroFrontend<K>: callbacks, one-game lock, pixel/audio/input, save memory, snapshots, discs
│   ├── samples.rs     Samples (f32 PCM), AudioFormat, Channels
│   ├── nes/           NesButton, TetanesCore (`nes` feature)
│   ├── gba/           GbaButton, GbaCore via mGBA, save-type detection, VFile (`gba` feature)
│   ├── snes/          SnesButton, jgenesis snes-core (`snes` feature) & opt-in Snes9x (`snes9x` feature)
│   ├── genesis/       GenesisButton, jgenesis genesis-core (`genesis` feature)
│   ├── ps1/           Ps1Button, Beetle PSX libretro core, BIOS identification (`ps1` feature)
│   └── nds/           NdsButton, melonDS core (`nds` feature)
├── pad.rs             PadButton trait, PadState
├── saves/             Battery, SaveStore, FileStore (atomic writes), Settle
├── sync/              Files/Remote traits, three-way plan, tombstones, sync.json, memory tests
├── rom.rs             Console, console detection (extension / header), .zip reader, .sav path
├── disc.rs            disc images: .cue/.m3u parsing, fingerprints, grouping discs into one game
├── snapshot.rs        .ens snapshot files: header (console, emulator, ROM) + core state
└── named.rs           Named trait + named_enum!: config/CLI enums documented by their /// comments
crates/mgba-sys/       mGBA built with cmake (static) + bindgen; `mgba/` submodule
crates/melonds-sys/    melonDS built with cmake (static); `melonds/` submodule
crates/beetle-psx-sys/ Beetle PSX built with cc (static), symbols prefixed `beetle_`; `beetle-psx/` submodule
crates/snes9x-sys/     opt-in Snes9x built with cc (static), symbols prefixed `snes9x_`; `snes9x/` submodule
crates/libretro-sys/   libretro.h types and constants (bindgen) and RetroApi
crates/libretro-build/ build.rs helper for libretro -sys crates (symbol prefixing + bindings)
crates/libretro-fake/  tiny libretro core built three times to test multi-core linking
tools/check-core-symbols.sh  fails if two libretro core archives define the same global symbol
src/                   the terminal app
├── main.rs            CLI, run loop and --dump, generic over any Core
├── launcher.rs        interactive TUI launcher
├── update.rs          `emuneko update`: self-updater via GitHub Releases + SHA-256 verification
├── cli.rs             `emuneko config validate|show|guide|init|edit`
├── named.rs           clap parser for Named enums
├── library.rs         ~/.emuneko/roms: load (import), lookup by name, list, delete, snapshots
├── term.rs            raw mode, alternate screen, window size, startup probe
├── config/            ~/.emuneko/config.toml loading, bindings, generated guide/show
├── sync/              `emuneko sync`: S3/R2 client, credentials, listing, directory Files impl
├── cores/mod.rs       consoles() for config and each console's default keys
├── graphics/          Renderer trait, half-block truecolor renderer, kitty graphics renderer
├── audio/             cpal output stream, sample ring, audio-clock/timer pacer, resampler, WAV dump
└── input/             Command, Keymap, per-frame sampling, kitty keyboard protocol decoder
web/                   the browser app (see web/README.md)
tests/                 headless integration tests and homebrew save/SRAM test ROMs
```

## Cores

Both frontends talk to the emulator only through the `Core` trait in
`crates/emuneko-core/src/cores/mod.rs`. Each frame, `Core::step` takes a
`PadState` of the core's button enum and returns a `FrameOutput`:

- `Frame`: a borrowed, strided RGBA8 image (`data: &[u8]`, `width`, `height`,
  `pitch` in bytes between rows), the same layout as libretro, SDL or FFmpeg
  frames. `Frame::crop` is a zero-copy view; renderers only ever see frames.
- `Samples`: f32 PCM with an `AudioFormat` (rate, mono/stereo), interleaved and
  nominally in [-1, 1]; outputs clamp.

`Core::video()` gives the frame rate (for pacing) and the visible area. A core
with another native pixel format converts to RGBA8 in its adapter; mGBA's XBGR8
is already R, G, B, X in memory on little-endian hosts, so `GbaCore` hands out
its 240×160 buffer (pitch 960) without copying. `Core::save()` describes the
game's battery save (see [saves.md](saves.md)), and `Core::status()` can add
core-specific status text. Renderers (`Renderer` in `src/graphics/mod.rs`) take
a `Frame` and a terminal area and return the bytes to write, so any core works
with half-block and kitty graphics output.

## Half-block rendering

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

## Kitty graphics

![kitty graphics renderer, shm, 4x pre-upscale](kitty-shm.png)

<sub>Nova the Squirrel in a real kitty 0.42 window (`--renderer kitty`, shm, 4× pre-upscale).</sub>

`src/graphics/kitty.rs`. With `--renderer auto`, startup sends the graphics
query action (`a=q`, once with `t=d` and once with `t=s` pointing at a 1×1 shm
object) plus `CSI 16 t` (only if `TIOCGWINSZ` has no pixel size), followed by a
DA1 `CSI c` sentinel, in the same probe as the kitty keyboard query. Replies are
read straight from the tty, byte by byte, up to the DA1 answer, so key presses
that follow stay queued for the key decoder. No graphics answer before DA1 →
half-block.

- **Frames**: 24-bit RGB (`f=24`), re-transmitted every frame with `a=T` and a
  fixed image id + placement id. Re-transmitting an id atomically replaces the
  old image and its placement; the frame is wrapped in synchronized output
  (`CSI ?2026`), so there is no flicker. All commands use `q=2`, so kitty never
  writes responses into the input stream. Identical frames (memcmp against the
  last sent frame) are not sent at all.
- **Placement**: cell-based (`c=`/`r=`, `C=1`), so kitty scales on the GPU. The
  fit uses the real cell pixel size (`TIOCGWINSZ` `ws_xpixel/ws_ypixel`, else
  `CSI 16 t`, else 1:2), preserves aspect, and is centered. On resize the old
  placement is deleted (`a=d,d=I`) before the new one appears; on exit (and from
  the panic hook) the image is deleted.
- **Sharpness**: kitty samples images with linear filtering and the protocol has
  no nearest-neighbor option, so frames are pre-upscaled on the CPU by an
  integer factor k (nearest-neighbor). The GPU then only bridges the remaining
  < 2×, so edges stay sharp to within a screen pixel. The cost is k² more pixel
  data: trivial over shm, expensive over direct, hence the different defaults.
- **shm** (`t=s`): each frame goes into a fresh POSIX shm object
  (`/nesk<pid>.<seq>`, within macOS's 31-char limit); only its name travels over
  the tty. kitty unlinks objects after reading them. **Stale-object policy**:
  the last 64 names are remembered; when one falls out of that window it is
  `shm_unlink`ed by us (ENOENT = the terminal consumed it; success = it never
  did, counted as `stale` in the status line), and everything pending is
  unlinked on exit. A SIGKILL can still leak up to 64 objects.
- **direct** (`t=d`): zlib (`o=z`, fast level) → base64 → chunks of ≤ 4096 bytes
  (`m=1` … `m=0`; continuation chunks carry only `m`/`q`). Works over SSH.

Measured in kitty 0.42.1 on Apple Silicon (SMB3 title-screen animation,
1100×800 pt window, 2× Retina):

| | tty bytes/frame | pixel data/frame | MB/s on the tty @ 60 fps | render (encode + send) |
|---|---|---|---|---|
| shm, 4× (1024×896) | ~120 B | 2.69 MB via shm | ~0.01 | ~0.65 ms |
| shm, 2× (512×448) | ~118 B | 672 KB via shm | ~0.01 | ~0.7 ms |
| direct, 1× (256×224) | ~14.9 KB | 10 KB zlib | ~0.9 | ~0.6 ms |
| direct, 2× | ~33 KB* | | ~1.6* | |
| static screen (any mode) | 0 B | — | 0 | — |

<sub>*from `--dump --renderer kitty` (headless, same animation).</sub>

## Audio

`src/audio/`. We open the default output device with its default config (rate,
channel count, sample format). Cores hand out samples at their native rate (or
the device rate for tetanes), and `Resampler` (`src/audio/resample.rs`) converts
using cubic (Catmull-Rom) interpolation per channel with the phase carried
across frames and rate changes. Input already at the device rate passes through
untouched.

Each frame's samples go into a lock-free SPSC ring buffer (`rtrb`, 500 ms
capacity) as stereo frames (mono is duplicated). The cpal callback pops one
frame per output frame, plays L/R on a stereo device (the average on a mono
device and on any extra channels), converts to the device's sample format, and
plays silence on underrun. `P` makes the callback play silence without consuming
the queue; `R` discards what was queued before the reset. After start-up and
after a reset the callback waits until a full device buffer is queued before
playing, so it never plays a fragment and immediately underruns.

Pacing is audio-driven: the main loop emulates a frame only once the queue holds
less than the target (33 ms), then sleeps 0.5–2 ms at a time until it does
again. Drawing is skipped (emulation isn't) when the queue is still below target
right after pushing a frame, meaning we're more than a frame behind — the same
rule as the timer path. If the queue stops draining for 250 ms, or the stream
reports an error, it gives up on audio and falls back to the timer.

Letting the audio consumer drive emulation avoids clock drift between the CPU
timer and the sound card's crystal (which differ by tens of ppm and would
otherwise cause latency creep or periodic crackles).

## Tests

```sh
cargo test --workspace                                       # unit tests, GBA save-ROM tests, headless integration tests
cargo test -p emuneko --no-default-features --features nes   # single-console build
EMUNEKO_TEST_S3=http://127.0.0.1:8014/emuneko-test EMUNEKO_TEST_S3_REGION=us-east-1 \
  EMUNEKO_SYNC_ACCESS_KEY_ID=testkey EMUNEKO_SYNC_SECRET_ACCESS_KEY=testsecret \
  cargo test -p emuneko syncs_two_libraries_through_s3       # sync against a real S3 server
python3 tools/pty_input_test.py path/to/game.nes             # end-to-end input in a PTY
python3 tools/pty_kitty_test.py path/to/game.nes             # end-to-end kitty graphics
python3 tools/pty_audio_test.py path/to/game.nes 10          # live audio pacing
```

The S3 test runs only when `EMUNEKO_TEST_S3` is set, and works with any
S3-compatible store. To run it locally, install `s3s-fs`
(`cargo install s3s-fs --version 0.14.1 --features binary`) and run
`mkdir -p /tmp/s3/emuneko-test && s3s-fs --host 127.0.0.1 --access-key testkey --secret-key testsecret /tmp/s3`.

## Numbers (Apple Silicon, Nova the Squirrel)

Half-block renderer bandwidth and timing:

| | 1:1 (256×112 cells) | half (128×56 cells) |
|---|---|---|
| Full redraw, avg | ~73 KB/frame (~4.4 MB/s @ 60 fps) | ~36 KB/frame (~2.2 MB/s) |
| Diffed, scrolling gameplay avg | ~6 KB/frame (~0.37 MB/s) | ~3.7 KB/frame (~0.22 MB/s) |
| Diffed, static screen | ~20 B/frame | ~20 B/frame |
| Emulation | ~0.8 ms/frame | ~0.8 ms/frame |
| Encode | ~0.13 ms/frame | ~0.06 ms/frame |

## Test ROMs

No commercial ROMs are included. For a free NES test ROM, grab `nova.nes` from
[NovaSquirrel/NovaTheSquirrel releases](https://github.com/NovaSquirrel/NovaTheSquirrel/releases).
`tests/roms/flashcount/` has two tiny public-domain GBA ROMs written for the
tests (a Flash save boot counter), with their source; `tests/roms/sramcount/` is
the same idea for the SNES (SRAM); `tests/roms/saves/` has homebrew GBA save
test ROMs (see [gba-test-roms.md](gba-test-roms.md)).

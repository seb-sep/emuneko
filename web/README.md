# emuneko web (proof of concept)

mGBA running in the browser, as a Rust single-page app. Pick a `.gba` ROM
and play with the keyboard, or with the on-screen controls on a phone. No
saves or remapping yet.

## Build and run

Needs `rustup target add wasm32-unknown-unknown` and
`brew install llvm lld wasi-libc wasm-bindgen`. The `wasm-bindgen` CLI version
must match the crate's (pinned in `Cargo.toml`).

```sh
web/build.sh
python3 -m http.server -d web/dist 8080   # then open http://localhost:8080
```

To try it on a phone, serve on your LAN (`--bind 0.0.0.0`) and open the Mac's
address; the touch controls appear on touch screens.

## How it fits together

Build time:

1. `build.rs` runs CMake on the mGBA submodule (`crates/mgba-sys/mgba`) with
   Homebrew clang targeting `wasm32-wasip1`, so mGBA's C gets a real libc
   (wasi-libc) to compile against. It builds `libmgba.a`, GBA core only.
2. It compiles `shim.c`: a few flat C functions over mGBA's core (`emu_load`,
   `emu_run_frame`, `emu_video`, `emu_read_audio`, `emu_unload`), so Rust needs no bindings.
3. Cargo builds the Rust crate for `wasm32-unknown-unknown` and links both C
   libraries plus wasi-libc into one `.wasm`.
4. `wasm-bindgen` generates the JS glue (`dist/pkg/emuneko_web.js`) that
   loads the `.wasm` and backs `web-sys` calls with real browser APIs.

Run time:

1. `index.html` only loads the glue; `start` (in `src/lib.rs`) builds the page.
2. Picking a file reads it into memory; `emu_load` copies it into mGBA.
3. A `requestAnimationFrame` loop runs `emu_run_frame(buttons)` at 59.73 fps
   and copies the 240x160 frame onto a `<canvas>`. The frame's sound
   (resampled by mGBA to the browser's rate) goes into a Web Audio buffer
   scheduled right after the previous one (`src/audio.rs`).
4. Keyboard events and the touch controls (`src/touch.rs`) set the button
   bits that the next frame reads.

`src/libc_glue.rs` makes the C side work in a browser: Rust allocates through
wasi-libc's `malloc` (one heap), the C constructors run once at startup, and
the few WASI calls wasi-libc makes are answered in Rust (console output, a
clock, no files) instead of needing a WASI runtime.

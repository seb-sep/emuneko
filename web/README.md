# emuneko web

emuneko's cores in the browser, as a Rust single-page app. Pick a NES or GBA
ROM (or a zip holding one) and play with the keyboard, or with the on-screen
controls on a phone. No saves or remapping yet.

## Build and run

Needs `rustup target add wasm32-unknown-unknown` and
`brew install llvm lld wasi-libc wasm-bindgen` (llvm and wasi-libc are for
mGBA's C, see `crates/mgba-sys`). The `wasm-bindgen` CLI version must match
the crate's (pinned in `Cargo.toml`).

```sh
web/build.sh
python3 -m http.server -d web/dist 8080   # then open http://localhost:8080
```

To try it on a phone, serve on your LAN (`--bind 0.0.0.0`) and open the Mac's
address; the touch controls appear on touch screens.

`cargo test -p emuneko-web` runs the pure-Rust parts natively (key mapping,
touch layouts, and loading `roms/nova.nes` through the NES core if it's
there). This crate is a member of the repo's workspace, so it shares the root
`Cargo.lock` and `target/`.

Like the terminal app, it has a `nes` and a `gba` feature, both on by
default. There's no SNES in the browser: the terminal app's `snes` feature
(Snes9x, C++) is native only and not enabled here, so a `.sfc` file gets a
"built without SNES support" error (its touch pad is ready, though). A NES-only build needs no C toolchain:
`cargo build -p emuneko-web --release --target wasm32-unknown-unknown
--no-default-features --features nes` (then the `wasm-bindgen` step of
`build.sh`).

## How it fits together

The emulation is `crates/emuneko-core`, the same crate the terminal app
uses: the `Core` trait and the NES (tetanes) and GBA (mGBA) cores behind it.
This crate is only the browser side. It names no core; the only place it
names consoles is the touch pad, which is designed for each.

- `src/game.rs`: `open` reads the picked file (`rom::from_bytes`: extension,
  else header, zips unpacked) and hands it to `emuneko_core::cores::open`,
  which loads the right core and passes it to a `WithCore` visitor that
  wraps it in `Running<C: Core>`. The page holds it as a
  `Box<dyn Game>`: step a frame with these keys and touches held, give me the
  picture, the frame rate, the touch layout, the help line.
- `src/keys.rs`: `KeyboardEvent.code` to buttons, through each button's
  `PadButton::default_keys()` (the terminal app's defaults: `KeyX` is `x`,
  `ShiftLeft` is `shift`, `NumpadEnter` is `kpenter`).
- `src/touch.rs`: the on-screen pad, designed per console: `layout(console)`
  is a hand-written `Layout` for each (its controls, their order and labels,
  and the CSS class whose grid places them: `.pad.nes`, `.pad.gba`,
  `.pad.snes` in `index.html`). The match is exhaustive, so a new console needs a pad to
  build, and a test checks each pad has every button of its console exactly
  once. The pad is rebuilt on every load.
- `src/audio.rs`: cores are asked for samples at the AudioContext's rate;
  whatever `Samples` come back (mono or stereo) go into a Web Audio buffer
  scheduled right after the previous one.
- `src/lib.rs`: the page. A `requestAnimationFrame` loop steps the game at
  its own frame rate (NES 60.1, GBA 59.7 fps), draws the core's visible
  frame onto a `<canvas>` sized to it, and flushes the sound.
What mGBA's C needs in a browser (one heap via wasi-libc's `malloc`, its C
constructors, answers to wasi-libc's WASI calls) lives in `mgba-sys`'s `wasm`
module, linked in with the GBA core; nothing here sets it up.

Adding a console: a core in `emuneko-core` (which `cores::open` picks up), a
pad in `touch::layout`, and its grid in `index.html`.

Build time: Cargo builds `emuneko-core` for `wasm32-unknown-unknown`;
`mgba-sys` builds libmgba with clang for `wasm32-wasip1` and links it with
wasi-libc; tetanes is plain Rust (its RNG seed comes from
`crypto.getRandomValues`, via getrandom's `wasm_js` feature). `wasm-bindgen`
then generates the JS glue (`dist/pkg/emuneko_web.js`).

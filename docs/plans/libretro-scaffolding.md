# Plan: shared libretro scaffolding (parts 1 and 2)

Status: implemented (uncommitted at the time of writing). See "As built" at the end for where it differs from this plan. Part 3 (Beetle PSX) is in
[`ps1-beetle-psx.md`](ps1-beetle-psx.md) and depends on this.

## Goal

Make it possible to statically link more than one libretro core into emuneko,
and write the libretro frontend once instead of once per core.

1. Part 1: two new crates, `libretro-sys` (shared types, constants, C shim)
   and `libretro-build` (build-script helper that prefixes a core's symbols
   and generates its Rust API table). Move `snes9x-sys` onto them.
2. Part 2: a generic libretro frontend in `emuneko-core`, and `SnesCore`
   rewritten as a thin implementation on top of it. No behavior change.

## Why

Today `crates/snes9x-sys/build.rs` compiles Snes9x's `libretro/libretro.cpp`
into `libsnes9x.a` and bindgen emits plain `extern "C" { fn retro_run(); ... }`.
Any second libretro core exports the same names. Checked against Beetle PSX
(`fef6bef`, built in `/tmp` with `HAVE_HW=0 HAVE_LIGHTREC=0 HAVE_CHD=1`):

- 29 global symbols collide with `libsnes9x.a`: the 26 `retro_*` API
  functions, plus `retro_save_directory`, `log_cb`, `option_defs_us` and
  `option_defs_tr`. Nothing collides with `libmgba.a` (mGBA prefixes all of
  its symbols).
- Apple's linker (`ld-1167.5`) reports nothing. Whichever `libretro.o` it loads
  first supplies every `retro_*` function and the other is never loaded. A
  test program calling `retro_get_system_info` printed `Snes9x` or
  `Beetle PSX` depending only on archive order, and with Snes9x listed
  first but a Beetle-only global (`BIOSROM`) referenced, the map file showed
  only `libbeetle.a(libretro.o)` loaded. In emuneko that would be the SNES
  code silently driving Beetle, or the reverse.

`crates/emuneko-core/src/cores/snes/snes9x.rs` is 622 lines, and almost all
of it (callback plumbing, the single-instance lock, pixel and sample
conversion, SRAM persistence, serialize/unserialize, load order) is libretro,
not Snes9x.

## Part 1: crates

### `crates/libretro-sys`

- Vendors one pinned `libretro.h`. Take the newest of the cores' copies
  (Beetle's, `libretro-common/include/libretro.h`): libretro keeps old ABI
  layouts stable, so it is a superset of what Snes9x 1.63 compiled against.
  Each core still compiles against its own copy.
- bindgen once, here: `retro_*` types, `RETRO_*` constants. No functions;
  those are per-core.
- The C log shim from `snes9x-sys/shim.c` (`emuneko_snes9x_log`), made
  generic: a variadic `retro_log_printf_t` (Rust can't define C variadic
  functions) that writes to stderr when `EMUNEKO_RETRO_LOG` is set, with a
  `[<core>]` prefix. Because the log callback has no context pointer either,
  each core gets its own copy: `libretro-build` compiles the shim once per
  core with `-DEMUNEKO_CORE=<prefix>`, producing `emuneko_<prefix>_log`.
  Keep `EMUNEKO_SNES9X_LOG` working as an alias.
- `RetroApi`: a `#[derive(Clone, Copy)]` struct of the 26 API function
  pointers (`init`, `deinit`, `api_version`, `get_system_info`,
  `get_system_av_info`, `set_environment`, `set_video_refresh`,
  `set_audio_sample`, `set_audio_sample_batch`, `set_input_poll`,
  `set_input_state`, `set_controller_port_device`, `reset`, `run`,
  `serialize_size`, `serialize`, `unserialize`, `cheat_reset`, `cheat_set`,
  `load_game`, `load_game_special`, `unload_game`, `get_region`,
  `get_memory_data`, `get_memory_size`, plus the core's log function).
- Native only (`panic!` on wasm32 like `snes9x-sys` does today).
- Name: `libretro-sys` exists on crates.io; ours is `publish = false`, so
  the clash only matters for readability. Alternative: `retro-sys`.

### `crates/libretro-build`

A build-dependency used by every core `-sys` crate's `build.rs`. Sketch:

```rust
libretro_build::Core::new("snes9x")          // the symbol prefix
    .root("snes9x")
    .cpp_sources(SOURCES).c_sources(&["filter/snes_ntsc.c"])
    .defines(DEFINES).includes(&includes)
    .std_cpp("c++17")
    .extra_renames(&[])                     // core-internal globals to prefix
    .build();                               // compiles, writes OUT_DIR/api.rs
```

It owns the one canonical list of API functions (from `libretro.h`'s
`RETRO_API` declarations) and generates, into `OUT_DIR`:

- `rename.h`, force-included (`-include`) into every source file of the
  core: `#define retro_run snes9x_retro_run`, and so on for the API list,
  plus `extra_renames` (for Beetle: `log_cb`, `option_defs_us`,
  `option_defs_tr`, `retro_save_directory`).
- `stdio.h` guard: today's `snes9x-sys/shim.h` trick (`printf`/`puts`
  routed to functions that drop the text or send it to stderr with
  logging on) so a core can't write over the terminal. Generated per prefix
  (`emuneko_<prefix>_printf`). Add `putchar` and `fputs(..., stdout)` only
  if a core turns out to need them.
- `api.rs`: an `extern "C"` block with `#[link_name = "<prefix>_retro_run"]`
  and so on, and `pub static API: libretro_sys::RetroApi`. The `-sys` crate
  just does `include!(concat!(env!("OUT_DIR"), "/api.rs"))`.

Because the C renames and the Rust `link_name`s come from the same list,
they can't disagree. Core crates no longer need bindgen or libclang.

It also keeps today's build policy: always `-O2`, no debug info, warnings
off, `cargo:rerun-if-changed` for every source.

### `snes9x-sys` after part 1

- `build.rs` becomes the `SOURCES`/`DEFINES` lists plus one
  `libretro_build::Core` call.
- `shim.h`, `shim.c`, `wrapper.h` and the bindgen build-dependency go away.
- `src/lib.rs`: re-exports `libretro_sys` types, `API`, `VERSION`.
- Snes9x's emulation is untouched, so existing SNES `.ens` snapshots and
  `.srm` saves stay compatible. Note this in the commit message.

### Checks

- Runtime test, one per core, in `emuneko-core`: call
  `API.get_system_info` and assert `library_name` is `Snes9x` (later
  `Beetle PSX`). This catches the silent mis-binding above directly, and
  works on every platform.
- `tools/check-core-symbols.sh`: `nm -gU` over every core archive in
  `target/*/build/*-sys-*/out/` and fail on any global symbol defined in two
  of them. Run in CI. Today it would print the 29 symbols above; after
  part 1 it must print nothing. It also covers future cores that bundle
  libretro-common (e.g. `filestream_open`, `path_basename`), which the
  rename list doesn't.
- Deferred: linking each core into one relocatable object (`ld -r`) and
  hiding everything but its prefixed API. Stronger isolation, but per-linker
  build code. Revisit only if the symbol check starts firing.

## Part 2: the generic frontend

New module `crates/emuneko-core/src/cores/libretro/`, behind an internal
`libretro` cargo feature that `snes` (and later `ps1`) enable. Nothing outside
it and the per-core modules mentions libretro.

### Per-core trait

```rust
pub(crate) trait LibretroCore: 'static {
    type Button: PadButton;
    const NAME: &'static str;               // "Snes9x"; checked against library_name
    fn api() -> &'static RetroApi;
    fn slot() -> &'static Slot;             // this core's own statics
    fn retro_id(b: Self::Button) -> u32;    // RETRO_DEVICE_ID_JOYPAD_*
    fn version() -> &'static str;
    const PIXEL_FORMATS: &'static [retro_pixel_format];
    const MAX_SIZE: (usize, usize);         // largest frame accepted
    const OPTIONS: &'static [(&'static str, &'static str)]; // GET_VARIABLE answers
    fn visible(w: usize, h: usize) -> Rect { /* whole frame */ }
    fn save_label(size: usize) -> String;   // "SRAM 2K", "memory card"
}
```

### Callbacks without a context pointer

- Each core keeps its own `static SLOT: Slot` (the lock, the `Shared`
  pointer, the owning thread), returned by `K::slot()`.
- Callbacks are generic: `unsafe extern "C" fn video_refresh<K: LibretroCore>(..)`.
  Each monomorphization is a separate function that reads `K::slot()`, so
  two cores never share callback state, and a SNES test and a PS1 test can
  run on parallel test threads.
- The same-thread check that is `thread_local! HELD` today moves into
  `Slot` (owner `ThreadId` under a small mutex), since a generic can't have
  a per-type `thread_local!`. Behavior is unchanged: a second load on the
  same thread errors, and on another thread it waits.
- Every `retro_*` call goes through a `Retro<K>` handle that exists only
  while the lock is held, so the "one thread at a time" rule in
  `snes9x-sys/src/lib.rs` is enforced in one place.

### `LibretroFrontend<K>`: what is written once

`LibretroFrontend<K>` implements `Core` for every `K`.

- **Load:** environment callback first, then the other callbacks, `init`, then
  load. Read `get_system_info().need_fullpath` and pass the game as bytes
  (`retro_game_info.data`) or as a path; a mismatch with what the caller
  provided is an error. Then read `get_system_av_info`. Errors drop the
  frontend, which deinitializes the core and releases the lock (as
  `SnesCore::load` does now).
- **Video:** convert RGB565 and XRGB8888 to RGBA8 (Snes9x sends RGB565;
  Beetle's software renderer only XRGB8888; 0RGB1555 is the libretro
  default, so support it too). A null frame means "same as last", so answer
  `GET_CAN_DUPE` with true.
- **Audio:** `audio_sample` and `audio_sample_batch`, i16 to interleaved f32,
  only while audio is on (`GET_AUDIO_VIDEO_ENABLE` as today).
- **Timing:** `SET_SYSTEM_AV_INFO` updates fps and sample rate at runtime
  (Beetle uses it); `SET_GEOMETRY` is accepted and ignored (size comes from
  each frame).
- **Input:** a `u16` of `JOYPAD_*` bits for port 0, device `JOYPAD`. Answer
  `GET_INPUT_BITMASKS` with true and return the whole mask for
  `RETRO_DEVICE_ID_JOYPAD_MASK` (Beetle's `input.c` asks that way).
  `set_controller_port_device(0, RETRO_DEVICE_JOYPAD)` after load.
- **Options:** `GET_CORE_OPTIONS_VERSION` returns false, so cores fall back
  to the simple variables API. `SET_VARIABLES` / `SET_CORE_OPTIONS*` are
  accepted and ignored. `GET_VARIABLE` answers from `K::OPTIONS`; unknown
  keys return false (core default). `GET_VARIABLE_UPDATE` returns false.
- **Directories:** `GET_SYSTEM_DIRECTORY` / `GET_SAVE_DIRECTORY` from
  `LoadOptions` (paths kept alive as `CString`s in `Shared`); false when
  unset. Snes9x gets neither, as today.
- **Save memory:** today's `sram()`, `SnesSave`, `Settle` and `persist(now)`
  logic, unchanged: `RETRO_MEMORY_SAVE_RAM`, persisted once it has settled
  and on drop, nothing written for a game that never saved.
- **Snapshots:** `serialize_size`/`serialize`/`unserialize` as today. Accept
  `SET_SERIALIZATION_QUIRKS` and record the bits. `MUST_INITIALIZE` means
  `serialize` fails for the first frames: report that as "not ready yet"
  rather than a generic failure. `INCOMPLETE` only rules out netplay-style
  uses, so `.ens` snapshots are fine. Set `FRONT_VARIABLE_SIZE` in the
  reply, since we already call `serialize_size` before every snapshot and
  restore takes any length (Beetle then writes smaller states).
- **Disc control:** store the callbacks from `SET_DISK_CONTROL_INTERFACE`
  or `SET_DISK_CONTROL_EXT_INTERFACE`; answer
  `GET_DISK_CONTROL_INTERFACE_VERSION` with 1. Expose `disc_count()`,
  `disc()`, `set_disc(i)` (eject, set index, close). Unused by Snes9x.
- **Logging:** `GET_LOG_INTERFACE` hands out `emuneko_<prefix>_log`. With
  logging on, each unhandled environment command is logged once by number.
- **Declined:** hardware rendering (`SET_HW_RENDER`, `GET_PREFERRED_HW_RENDER`
  and the rest), rumble, LEDs, messages, perf, memory maps, display/HDR
  metadata, `GET_CURRENT_SOFTWARE_FRAMEBUFFER`, language.

### `SnesCore` after part 2

`cores/snes/snes9x.rs` shrinks to the `LibretroCore` impl
(`NAME = "Snes9x"`, `PIXEL_FORMATS = [RGB565]`, `MAX_SIZE = (1024, 896)` as
the current `video_refresh` bound allows, `OPTIONS = []`, the
`SnesButton` → `JOYPAD_*` map, `save_label` "SRAM {n}K") plus
`pub type SnesCore = LibretroFrontend<Snes9x>` and its `load`. `open.rs` is
unchanged. The `VideoSpec.visible` trick (a rect as big as the largest frame)
moves into the default `visible()`.

### Tests

The existing tests in `snes9x.rs` are the regression suite and should pass
unmodified (only `boot` may change to the new `load` signature):

- `boots_and_draws`
- `sram_is_saved_after_it_settles_and_reloaded`
- `snapshots_restore_the_console_and_its_sram`
- `bad_snapshots_are_refused`
- `drop_saves_without_waiting`
- `load_error_frees_the_console`
- `one_console_per_thread`
- `real_rom_if_given`

Plus `tests/snes.rs` (binary-level: PNG dump, library, `.sav`, copier
header, audio rate). New:

- the `library_name` check above;
- unit tests for the pixel converters (RGB565, XRGB8888, 0RGB1555) and
  the pitch handling;
- a fake core: a tiny C file in `libretro-sys`'s tests (built with
  `libretro-build`, prefix `fake`) that exercises environment commands,
  `SET_SYSTEM_AV_INFO`, the bitmask input path and disc control without
  needing a real emulator. Also proves two prefixed cores link side by side.

## Order of work and commits

On `master`, no worktree.

1. `libretro-sys` + `libretro-build`, the fake core and its test.
2. `snes9x-sys` onto `libretro-build` (prefix `snes9x`); `snes9x.rs` still
   the old code, calling `snes9x_sys::API.run` etc. All SNES tests pass.
3. The generic frontend; `SnesCore` becomes the thin impl. All tests pass.
4. `tools/check-core-symbols.sh` and its CI step.

## Open questions

- Crate names: `libretro-sys` / `libretro-build`, or `retro-sys` /
  `retro-build`?
- Keep `EMUNEKO_SNES9X_LOG`, or replace it with `EMUNEKO_RETRO_LOG`
  (optionally `=snes9x,beetle`)?
- CI: `release.yml` is the only workflow today. Add a test workflow for the
  symbol check, or run it from `release.yml`?


## As built

Deviations from the plan above:

- The generated prelude and API files are per prefix: `emuneko_<prefix>_prelude.h` and `api_<prefix>.rs`.
- The fake core is its own crate, `crates/libretro-fake`, built three times (`fake_xrgb`, `fake_565`, `fake_1555`), not a fake inside `libretro-sys`. Its test also proves three prefixed cores link side by side.
- `RetroApi` has 25 API function pointers plus `log`.
- `LibretroCore` gained `CONSOLE` and a defaulted `visible()`.
- `extra_renames` was applied to Snes9x too (`log_cb`, `retro_save_directory`, `retro_system_directory`, `option_defs_*`), so Snes9x and Beetle no longer collide.
- The generic loader is `LibretroFrontend::load_content`; `SnesCore::load(rom, battery)` is kept as a thin inherent wrapper, so callers did not change.
- `GET_VARIABLE_UPDATE` answers true with false data.
- `libretro-sys` has `doctest = false` (libretro.h's comments contain C snippets).

Open questions, resolved:

- Crate names stay `libretro-sys` and `libretro-build`.
- Logging: `EMUNEKO_RETRO_LOG` is the new variable; `EMUNEKO_SNES9X_LOG` still works for the C shim.
- CI: a new `.github/workflows/ci.yml` (macOS and Ubuntu, `cargo test --workspace --locked`, then `tools/check-core-symbols.sh`). Not yet run on GitHub.

Snes9x emulation itself is untouched, so `.ens` snapshots and `.srm` saves stay compatible.

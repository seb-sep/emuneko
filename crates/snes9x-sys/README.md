# snes9x-sys

Raw Rust bindings to [Snes9x](https://github.com/snes9xgit/snes9x) 1.63's
libretro core, for emuneko. Native targets only.

- `snes9x/` is a git submodule of the upstream repository, pinned to the
  `1.63` tag (`921f9f7b`), unmodified. Run `git submodule update --init` if
  it's empty.
- `build.rs` compiles the core's C++ sources (the `SOURCES_CXX` list of
  `snes9x/libretro/Makefile.common`, including Snes9x's own libretro frontend
  `libretro/libretro.cpp`) and `filter/snes_ntsc.c` with the `cc` crate into
  static libraries (no cmake, no make), always optimized (`-O2`, also in
  debug builds: the core is too slow unoptimized), C++17 without RTTI or
  exceptions, with the libretro Makefile's defines (`__LIBRETRO__`,
  `RIGHTSHIFT_IS_SAR`, ...). Then bindgen generates bindings for the
  `retro_*` API in `libretro/libretro.h`.
- `shim.h` is force-included into every Snes9x file: it routes the core's
  stray `printf`/`puts` (the memory map is printed on every ROM load) away
  from stdout, which emuneko draws the game on. `shim.c` prints them, and
  the `emuneko_snes9x_log` libretro log callback, to stderr only when
  `EMUNEKO_SNES9X_LOG` is set (log callback: warnings and errors).
- Snes9x keeps the console in global state and libretro's callbacks carry
  no context pointer, so there is one SNES per process; emuneko-core's
  `SnesCore` enforces that.
- Needs a C++17 compiler and libclang (for bindgen). Building for `wasm32`
  is refused with an explanation.

License: Snes9x's own (`snes9x/LICENSE`): free for **non-commercial** use and
distribution only, with its notice; commercial use needs the copyright
holders' permission. `filter/snes_ntsc.c` is LGPL-2.1 (Shay Green). The
glue in this crate (`build.rs`, `shim.*`, `wrapper.h`, `src/`) is emuneko's.

# snes9x-sys

Raw Rust bindings to [Snes9x](https://github.com/snes9xgit/snes9x) 1.63's
libretro core, for emuneko. Native targets only.

- `snes9x/` is a git submodule of the upstream repository, pinned to the
  `1.63` tag (`921f9f7b`), unmodified. Run `git submodule update --init` if
  it's empty.
- `build.rs` lists the core's C++ sources (the `SOURCES_CXX` list of
  `snes9x/libretro/Makefile.common`, including Snes9x's own libretro frontend
  `libretro/libretro.cpp`) and `filter/snes_ntsc.c`, and hands them to
  `libretro-build`, which compiles them with the `cc` crate into static
  libraries (no cmake, no make), always optimized (`-O2`, also in debug
  builds: the core is too slow unoptimized), C++17 without RTTI or
  exceptions, with the libretro Makefile's defines (`__LIBRETRO__`,
  `RIGHTSHIFT_IS_SAR`, ...).
- `libretro-build` also renames the 25 libretro API functions to
  `snes9x_retro_*` (and `log_cb`, `option_defs_*`, ... that every libretro
  frontend defines) through a header force-included into every file, and
  generates `API`, a `libretro_sys::RetroApi` of the prefixed functions, so
  another libretro core can be linked into the same binary. The header also
  routes the core's stray `printf`/`puts` (the memory map is printed on every
  ROM load) away from stdout, which emuneko draws the game on; they and the
  log callback (`API.log`, warnings and errors) print to stderr only when
  `EMUNEKO_RETRO_LOG` or `EMUNEKO_SNES9X_LOG` is set.
- Types and constants are `libretro-sys`'s, re-exported.
- Snes9x keeps the console in global state and libretro's callbacks carry
  no context pointer, so there is one SNES per process; emuneko-core's
  libretro frontend enforces that.
- Needs a C++17 compiler (libclang is needed by `libretro-sys`). Building for
  `wasm32` is refused with an explanation.

License: Snes9x's own (`snes9x/LICENSE`): free for **non-commercial** use and
distribution only, with its notice; commercial use needs the copyright
holders' permission. `filter/snes_ntsc.c` is LGPL-2.1 (Shay Green). The
glue in this crate (`build.rs`, `src/`) is emuneko's.

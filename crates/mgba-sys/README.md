# mgba-sys

Raw Rust bindings to [mGBA](https://github.com/mgba-emu/mgba) 0.10.5, GBA
core only, for emuneko.

- `mgba/` is a git submodule of the upstream repository, pinned to the
  `0.10.5` tag (`26b7884bc25a5933960f3cdcd98bac1ae14d42e2`), unmodified. Run
  `git submodule update --init` if it's empty.
- `build.rs` builds it with cmake as a static library with everything
  optional turned off (no frontends, debuggers, GB core, scripting, zlib/png,
  ffmpeg, ...), then generates bindings with bindgen.
- For `wasm32` targets it builds mGBA's "Generic" (no OS) platform instead,
  with Homebrew clang for `wasm32-wasip1` against wasi-libc (`LLVM_PREFIX`,
  `WASI_SYSROOT` override where they are), and links wasi-libc in. `wasm.c`
  stubs the one function that platform leaves out. `src/wasm.rs` (wasm32
  only) does the rest a browser needs: it answers wasi-libc's WASI imports
  in Rust (console output, a clock, no files), makes Rust allocate through
  wasi-libc's `malloc` so there's one heap (the `libc-alloc` feature, on by
  default), and `wasm::init()` runs the C constructors once.
- The bindings are generated with the exact `C_DEFINES` cmake compiled mGBA
  with (read from `build/CMakeFiles/mgba.dir/flags.make`), because some of
  those defines are only on the command line, not in the generated `flags.h`,
  and they change struct layouts. `wrapper.h` doesn't include `flags.h` at
  all: mGBA's own sources don't, and on the Generic platform it defines
  `MINIMAL_CORE`, which drops a field from `struct mCore` that libmgba has.
- `layout.c` is compiled with the same flags and records `sizeof`/`offsetof`
  for every struct field emuneko touches; `check_layout()` compares them with
  bindgen's layout, and `GbaCore::load` refuses to start on a mismatch.
- That check compares bindgen with the C compiler under the same headers, so
  it can't see headers that disagree with libmgba's own build (the
  `flags.h` case above). `check_core()` covers that from the other side:
  every `mCore` callback emuneko calls must be set in the core
  `GBACoreCreate` returns, which `GbaCore::load` checks before calling any.

Requirements: cmake 3.5+, a C compiler, libclang (for bindgen); for wasm,
`brew install llvm wasi-libc`.

## License

mGBA is Copyright © 2013–2022 Jeffrey Pfau and distributed under the
[Mozilla Public License 2.0](https://www.mozilla.org/MPL/2.0/); see
[`mgba/LICENSE`](mgba/LICENSE). Its source is at
<https://github.com/mgba-emu/mgba>. This crate's own files (`build.rs`,
`wrapper.h`, `layout.c`, `src/`) are also MPL-2.0.

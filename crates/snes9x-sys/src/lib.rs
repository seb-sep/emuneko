//! Snes9x 1.63's libretro core, built from source (the `snes9x` submodule)
//! as a static library with its libretro symbols prefixed `snes9x_` (see
//! `build.rs` and `libretro-build`), so it can sit in one binary beside
//! other libretro cores. [`API`] holds its entry points; the types and
//! constants are `libretro-sys`'s, re-exported.
//!
//! Snes9x keeps all emulator state in C++ globals: there is one console per
//! process. Callers must make sure only one game is loaded at a time and
//! that every `API` call (and so every callback) happens on one thread
//! at a time.
//!
//! Snes9x's license allows only non-commercial use and distribution (see
//! `snes9x/LICENSE`).

pub use libretro_sys::*;

include!(concat!(env!("OUT_DIR"), "/api_snes9x.rs"));

/// The Snes9x version built, e.g. "1.63" (from `snes9x/snes9x.h`).
pub const VERSION: &str = env!("EMUNEKO_SNES9X_VERSION");

//! Raw bindings to Snes9x 1.63's libretro core, built from source (the
//! `snes9x` submodule) as a static library. See `build.rs`.
//!
//! Snes9x keeps all emulator state in C++ globals: there is one console per
//! process. Callers must make sure only one game is loaded at a time and
//! that every `retro_*` call (and so every callback) happens on one thread
//! at a time.
//!
//! Snes9x's license allows only non-commercial use and distribution (see
//! `snes9x/LICENSE`).

#![allow(
    non_upper_case_globals,
    non_camel_case_types,
    non_snake_case,
    dead_code,
    clippy::all
)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

/// The Snes9x version built, e.g. "1.63" (from `snes9x/snes9x.h`).
pub const VERSION: &str = env!("EMUNEKO_SNES9X_VERSION");

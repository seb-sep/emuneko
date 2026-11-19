//! Beetle PSX's libretro core, built from source (the `beetle-psx`
//! submodule) as a static library with its libretro symbols prefixed
//! `beetle_` (see `build.rs` and `libretro-build`), so it can sit in one
//! binary beside other libretro cores. [`API`] holds its entry points; the
//! types and constants are `libretro-sys`'s, re-exported.
//!
//! Beetle keeps its emulator state in C globals: one console per process.
//! Callers must make sure only one game is loaded at a time and that every
//! `API` call (and so every callback) happens on one thread at a time. It is
//! built without threads, so nothing runs behind the caller's back.
//!
//! GPL-2.0-or-later.

pub use libretro_sys::*;

include!(concat!(env!("OUT_DIR"), "/api_beetle.rs"));

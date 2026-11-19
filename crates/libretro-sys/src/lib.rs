//! libretro's types and constants (from the vendored `vendor/libretro.h`,
//! the newest of the cores' copies: libretro keeps old layouts stable, so
//! it is a superset of what an older core was compiled against), and
//! [`RetroApi`], the functions of one statically linked core.
//!
//! No functions are declared here: every core's `-sys` crate builds its
//! core with its symbols prefixed (see `libretro-build`), so that several
//! cores can live in one binary, and gets its own [`RetroApi`] from there.

#![allow(
    non_upper_case_globals,
    non_camel_case_types,
    non_snake_case,
    dead_code,
    clippy::all
)]

use std::ffi::c_char;

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

/// One core's libretro entry points. Every call must happen on one thread
/// at a time, and the core keeps its state in globals: one game per core
/// per process.
#[derive(Clone, Copy)]
pub struct RetroApi {
    pub init: unsafe extern "C" fn(),
    pub deinit: unsafe extern "C" fn(),
    pub api_version: unsafe extern "C" fn() -> u32,
    pub get_system_info: unsafe extern "C" fn(*mut retro_system_info),
    pub get_system_av_info: unsafe extern "C" fn(*mut retro_system_av_info),
    pub set_environment: unsafe extern "C" fn(retro_environment_t),
    pub set_video_refresh: unsafe extern "C" fn(retro_video_refresh_t),
    pub set_audio_sample: unsafe extern "C" fn(retro_audio_sample_t),
    pub set_audio_sample_batch: unsafe extern "C" fn(retro_audio_sample_batch_t),
    pub set_input_poll: unsafe extern "C" fn(retro_input_poll_t),
    pub set_input_state: unsafe extern "C" fn(retro_input_state_t),
    pub set_controller_port_device: unsafe extern "C" fn(u32, u32),
    pub reset: unsafe extern "C" fn(),
    pub run: unsafe extern "C" fn(),
    pub serialize_size: unsafe extern "C" fn() -> usize,
    pub serialize: unsafe extern "C" fn(*mut std::ffi::c_void, usize) -> bool,
    pub unserialize: unsafe extern "C" fn(*const std::ffi::c_void, usize) -> bool,
    pub cheat_reset: unsafe extern "C" fn(),
    pub cheat_set: unsafe extern "C" fn(u32, bool, *const c_char),
    pub load_game: unsafe extern "C" fn(*const retro_game_info) -> bool,
    pub load_game_special: unsafe extern "C" fn(u32, *const retro_game_info, usize) -> bool,
    pub unload_game: unsafe extern "C" fn(),
    pub get_region: unsafe extern "C" fn() -> u32,
    pub get_memory_data: unsafe extern "C" fn(u32) -> *mut std::ffi::c_void,
    pub get_memory_size: unsafe extern "C" fn(u32) -> usize,
    /// A `retro_log_printf_t` that prints to stderr when
    /// `EMUNEKO_RETRO_LOG` is set (Rust can't define variadic functions,
    /// so it's C, compiled once per core).
    pub log: unsafe extern "C" fn(retro_log_level, *const c_char, ...),
    /// Copy out (and forget) what the core has logged since the last call,
    /// whatever the level or `EMUNEKO_RETRO_LOG`: up to `n - 1` bytes, NUL
    /// terminated; returns the length. For the few messages a frontend
    /// has to act on (the first part is kept if there's more).
    pub take_log: unsafe extern "C" fn(*mut c_char, usize) -> usize,
}

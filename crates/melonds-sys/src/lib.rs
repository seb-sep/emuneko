//! Thin C FFI bindings to upstream melonDS's static `core` library.

use std::ffi::{c_char, c_int};

/// melonDS version read from `melonds/CMakeLists.txt`.
pub const VERSION: &str = env!("EMUNEKO_MELONDS_VERSION");

/// Opaque handle to one melonDS console instance.
#[repr(C)]
pub struct MelonNds {
    _private: [u8; 0],
}

unsafe extern "C" {
    pub fn melonds_create(
        rom: *const u8,
        rom_len: u32,
        rom_name: *const c_char,
        save: *const u8,
        save_len: u32,
        sample_rate: f64,
    ) -> *mut MelonNds;
    pub fn melonds_destroy(ctx: *mut MelonNds);
    pub fn melonds_reset(ctx: *mut MelonNds);
    pub fn melonds_set_keys(ctx: *mut MelonNds, mask: u32);
    pub fn melonds_touch(ctx: *mut MelonNds, x: u16, y: u16);
    pub fn melonds_release_touch(ctx: *mut MelonNds);
    pub fn melonds_set_lid_closed(ctx: *mut MelonNds, closed: bool);
    pub fn melonds_set_sample_rate(ctx: *mut MelonNds, rate: f64);
    pub fn melonds_run_frame(ctx: *mut MelonNds);
    pub fn melonds_get_framebuffers(
        ctx: *mut MelonNds,
        top: *mut *const u32,
        bottom: *mut *const u32,
    ) -> bool;
    pub fn melonds_read_audio(ctx: *mut MelonNds, buf: *mut i16, max_samples: c_int) -> c_int;
    pub fn melonds_drain_audio(ctx: *mut MelonNds);
    pub fn melonds_save_data(ctx: *const MelonNds, len: *mut u32) -> *const u8;
    pub fn melonds_take_save_dirty(ctx: *mut MelonNds) -> bool;
    pub fn melonds_snapshot(ctx: *mut MelonNds, len: *mut u32) -> *mut u8;
    pub fn melonds_free_buf(ptr: *mut u8);
    pub fn melonds_restore(ctx: *mut MelonNds, data: *const u8, len: u32) -> bool;
}

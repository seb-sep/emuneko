//! Three copies of one tiny libretro core (`c/fake.c`), differing in
//! symbol prefix, name and pixel format, for testing the libretro frontend
//! and that several cores can be linked into one binary.

use std::ffi::CStr;

/// What the core learned from the frontend, in its "system RAM" region
/// (`RETRO_MEMORY_SYSTEM_RAM`); `struct debug` in `c/fake.c`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Debug {
    pub option: [u8; 16],
    pub sysdir: [u8; 64],
    pub savedir: [u8; 64],
    pub disc_index: i32,
    pub ejected: i32,
    pub frames: u32,
    pub mask: u32,
    pub mask_bits: u32,
    pub quirks: u32,
    pub bitmasks: i32,
    pub can_dupe: i32,
    pub game_size: i32,
    pub resets: i32,
    pub hw_render_refused: i32,
}

impl Debug {
    /// Read the core's debug block. Call only while a game is loaded in
    /// `api`'s core, from the thread that loaded it.
    ///
    /// # Safety
    /// The core must be this crate's.
    pub unsafe fn read(api: &libretro_sys::RetroApi) -> Debug {
        unsafe {
            let size = (api.get_memory_size)(libretro_sys::RETRO_MEMORY_SYSTEM_RAM);
            assert_eq!(size, std::mem::size_of::<Debug>());
            let p = (api.get_memory_data)(libretro_sys::RETRO_MEMORY_SYSTEM_RAM);
            *p.cast::<Debug>()
        }
    }
}

/// A NUL-terminated field as text.
pub fn text(field: &[u8]) -> String {
    CStr::from_bytes_until_nul(field)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_default()
}

macro_rules! core {
    ($name:ident, $api:literal) => {
        pub mod $name {
            include!(concat!(env!("OUT_DIR"), "/", $api));
        }
    };
}

core!(xrgb, "api_fake_xrgb.rs");
core!(rgb565, "api_fake_565.rs");
core!(rgb1555, "api_fake_1555.rs");


#[cfg(test)]
mod tests {
    use super::*;
    use libretro_sys::retro_system_info;

    fn name(api: &libretro_sys::RetroApi) -> String {
        let mut info = retro_system_info::default();
        // SAFETY: the core's own entry point, before anything is loaded.
        unsafe { (api.get_system_info)(&mut info) };
        unsafe { CStr::from_ptr(info.library_name) }
            .to_string_lossy()
            .into_owned()
    }

    /// Each prefixed core answers as itself: the linker didn't merge them.
    #[test]
    fn three_cores_link_side_by_side() {
        assert_eq!(name(&xrgb::API), "Fake XRGB");
        assert_eq!(name(&rgb565::API), "Fake 565");
        assert_eq!(name(&rgb1555::API), "Fake 1555");
    }
}

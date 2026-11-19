//! [`SnesCore`]: Snes9x 1.63, through its own libretro frontend
//! (`crates/snes9x-sys`), behind the [`Core`](crate::cores::Core) trait.
//! Everything libretro (callbacks, the one-game lock, pixel and sample
//! conversion, save memory, snapshots) is in [`crate::cores::libretro`];
//! this is what is specific to Snes9x.
//!
//! Video: Snes9x renders RGB565 at 256 or 512 pixels wide (hi-res modes 5
//! and 6, pseudo hi-res) and 224 or 448 lines tall (interlace), with the
//! overscan lines already cropped by libretro.cpp's default; the size can
//! change from one frame to the next.
//! Audio: 16-bit stereo at Snes9x's 32040 Hz.
//! Battery saves: the cartridge SRAM, the same raw `.srm` bytes other
//! emulators use.
//!
//! Core options, directories and the rest the environment callback is asked
//! for are left at Snes9x's defaults (overscan cropped, Gaussian
//! interpolation, no hi-res blending, BIOS files from `.`).

use anyhow::Result;
use snes9x_sys as s;

use super::SnesButton;
use crate::cores::libretro::{Content, LibretroCore, LibretroFrontend, LoadOptions, Slot};
use crate::saves::Battery;

/// Snes9x as a [`LibretroCore`].
pub struct Snes9x;

static SLOT: Slot = Slot::new();

impl LibretroCore for Snes9x {
    type Button = SnesButton;
    const NAME: &'static str = "Snes9x";
    const CONSOLE: &'static str = "SNES";
    const PIXEL_FORMATS: &'static [u32] = &[s::retro_pixel_format_RETRO_PIXEL_FORMAT_RGB565];
    /// The largest frame Snes9x hands us with overscan cropped: 512 wide
    /// (hi-res), 448 tall (interlace).
    const MAX_SIZE: (usize, usize) = (512, 448);

    fn api() -> &'static s::RetroApi {
        &s::API
    }

    fn slot() -> &'static Slot {
        &SLOT
    }

    fn retro_id(b: SnesButton) -> u32 {
        match b {
            SnesButton::B => s::RETRO_DEVICE_ID_JOYPAD_B,
            SnesButton::Y => s::RETRO_DEVICE_ID_JOYPAD_Y,
            SnesButton::Select => s::RETRO_DEVICE_ID_JOYPAD_SELECT,
            SnesButton::Start => s::RETRO_DEVICE_ID_JOYPAD_START,
            SnesButton::Up => s::RETRO_DEVICE_ID_JOYPAD_UP,
            SnesButton::Down => s::RETRO_DEVICE_ID_JOYPAD_DOWN,
            SnesButton::Left => s::RETRO_DEVICE_ID_JOYPAD_LEFT,
            SnesButton::Right => s::RETRO_DEVICE_ID_JOYPAD_RIGHT,
            SnesButton::A => s::RETRO_DEVICE_ID_JOYPAD_A,
            SnesButton::X => s::RETRO_DEVICE_ID_JOYPAD_X,
            SnesButton::L => s::RETRO_DEVICE_ID_JOYPAD_L,
            SnesButton::R => s::RETRO_DEVICE_ID_JOYPAD_R,
        }
    }

    fn version() -> String {
        s::VERSION.to_string()
    }

    fn save_label(size: usize) -> String {
        format!("SRAM {}K", size.div_ceil(1024))
    }
}

/// A SNES running in Snes9x. Only one exists at a time per process.
pub type SnesCore = LibretroFrontend<Snes9x>;

impl SnesCore {
    /// Load a bare ROM image (no copier header: [`crate::rom`] strips it)
    /// and power on, with `battery`'s save in SRAM if the cart has any.
    /// Waits if another thread has a SNES running.
    pub fn load(rom: Vec<u8>, battery: Battery) -> Result<Self> {
        Self::load_content(Content::Bytes(rom), battery, LoadOptions::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cores::Core;
    use crate::cores::status_line;
    use crate::pad::PadState;
    use crate::saves::{MemStore, SETTLE_FRAMES};

    /// `tests/roms/sramcount`: a boot counter in SRAM; the bottom half of
    /// the screen shows `COLORS[count & 3]`, the top half is blue.
    const ROM: &[u8] = include_bytes!("../../../../../tests/roms/sramcount/sramcount.sfc");
    const BLUE: [u8; 3] = [0, 0, 255];
    const COLORS: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 0], [255, 255, 0], [255, 0, 255]];

    fn boot(rom: &[u8], store: &MemStore) -> SnesCore {
        SnesCore::load(rom.to_vec(), Battery::open(store.clone()).unwrap()).unwrap()
    }

    fn frames(core: &mut SnesCore, n: u32) {
        for _ in 0..n {
            core.step(PadState::default()).unwrap();
        }
    }

    fn pixel(core: &mut SnesCore, x: usize, y: usize) -> [u8; 3] {
        let f = core.frame();
        let p = &f.row(y)[x * 4..x * 4 + 3];
        // RGB565 -> RGBA8 widens 5 bits; round to full intensity or zero.
        p.iter()
            .map(|&c| if c >= 0x80 { 255 } else { 0 })
            .collect::<Vec<_>>()
            .try_into()
            .unwrap()
    }

    fn counter(store: &MemStore) -> Option<(u8, u8, usize)> {
        store.data.borrow().as_ref().map(|d| (d[0], d[1], d.len()))
    }

    /// The `snes9x_` prefixed symbols are Snes9x's: with another libretro
    /// core linked, an unprefixed `retro_get_system_info` would answer for
    /// whichever the linker happened to load first.
    #[test]
    fn the_linked_core_is_snes9x() {
        let mut info = s::retro_system_info::default();
        // SAFETY: valid before anything is loaded.
        unsafe { (s::API.get_system_info)(&mut info) };
        // SAFETY: a static NUL-terminated string.
        let name = unsafe { std::ffi::CStr::from_ptr(info.library_name) };
        assert_eq!(name.to_str().unwrap(), Snes9x::NAME);
    }

    #[test]
    fn boots_and_draws() {
        let store = MemStore::default();
        let mut core = boot(ROM, &store);
        assert!(
            (core.video().frame_rate - 60.1).abs() < 0.1,
            "{}",
            core.video().frame_rate
        );
        frames(&mut core, 10);
        let f = core.frame();
        assert_eq!((f.width(), f.height()), (256, 224));
        assert_eq!(pixel(&mut core, 128, 20), BLUE);
        assert_eq!(pixel(&mut core, 128, 200), COLORS[1]);
        let out = core.step(PadState::default()).unwrap();
        let audio = out.audio.expect("audio on by default");
        assert_eq!(audio.format().sample_rate, 32040);
        assert!(
            !audio.interleaved().is_empty(),
            "a frame's worth of (silent) samples"
        );
    }

    #[test]
    fn sram_is_saved_after_it_settles_and_reloaded() {
        let store = MemStore::default();
        let mut core = boot(ROM, &store);
        assert_eq!(status_line(&core).as_deref(), Some("save SRAM 2K"));
        frames(&mut core, 2);
        assert_eq!(counter(&store), None, "not until SRAM settles");
        frames(&mut core, SETTLE_FRAMES + 1);
        assert_eq!(counter(&store), Some((1, 0xA5, 2048)));
        assert_eq!(core.save_writes(), 1);
        drop(core);
        for n in 2..=5u8 {
            let mut core = boot(ROM, &store);
            frames(&mut core, SETTLE_FRAMES + 3);
            assert_eq!(counter(&store), Some((n, 0xA5, 2048)));
            assert_eq!(pixel(&mut core, 10, 200), COLORS[n as usize & 3]);
        }
    }

    #[test]
    fn snapshots_restore_the_console_and_its_sram() {
        let store = MemStore::default();
        let mut core = boot(ROM, &store);
        frames(&mut core, SETTLE_FRAMES + 2);
        assert_eq!(counter(&store), Some((1, 0xA5, 2048)));
        let snap = core.snapshot().unwrap();
        drop(core);
        let mut core = boot(ROM, &store);
        frames(&mut core, SETTLE_FRAMES + 2);
        assert_eq!(counter(&store), Some((2, 0xA5, 2048)));
        assert_eq!(pixel(&mut core, 10, 200), COLORS[2]);
        core.restore(&snap).unwrap();
        frames(&mut core, SETTLE_FRAMES + 2);
        assert_eq!(counter(&store), Some((1, 0xA5, 2048)));
        assert_eq!(pixel(&mut core, 10, 200), COLORS[1]);
    }

    #[test]
    fn bad_snapshots_are_refused() {
        let store = MemStore::default();
        let mut core = boot(ROM, &store);
        frames(&mut core, 3);
        let good = core.snapshot().unwrap();
        for (what, state) in [
            ("empty", &[][..]),
            ("truncated", &good[..good.len() / 2]),
            ("garbage", &vec![0x5a; good.len()][..]),
        ] {
            let err = core.restore(state).expect_err(what).to_string();
            assert!(err.contains("refused"), "{what}: {err}");
        }
        frames(&mut core, 1);
        assert_eq!(pixel(&mut core, 10, 200), COLORS[1]);
    }

    #[test]
    fn drop_saves_without_waiting() {
        let store = MemStore::default();
        let mut core = boot(ROM, &store);
        frames(&mut core, 2);
        drop(core);
        assert_eq!(counter(&store), Some((1, 0xA5, 2048)));
    }

    #[test]
    fn load_error_frees_the_console() {
        let store = MemStore::default();
        // (Snes9x boots any non-empty garbage, so only empty is an error.)
        let e = SnesCore::load(vec![], Battery::open(store.clone()).unwrap());
        assert!(e.is_err());
        let mut core = boot(ROM, &store);
        frames(&mut core, 2);
    }

    #[test]
    fn one_console_per_thread() {
        let store = MemStore::default();
        let _core = boot(ROM, &store);
        let e = SnesCore::load(ROM.to_vec(), Battery::open(store.clone()).unwrap());
        assert!(format!("{:#}", e.err().unwrap()).contains("one SNES game"));
    }

    /// Boot a real game: `EMUNEKO_SNES_ROM=path/to/game.sfc`.
    #[test]
    fn real_rom_if_given() {
        let Some(path) = std::env::var_os("EMUNEKO_SNES_ROM") else {
            return;
        };
        let rom = crate::rom::load(std::path::Path::new(&path), None).unwrap();
        let store = MemStore::default();
        let mut core = boot(&rom.data, &store);
        frames(&mut core, 600);
        let f = core.frame();
        let first = &f.row(0)[..4];
        let varied = (0..f.height()).any(|y| f.row(y).chunks(4).any(|p| p != first));
        assert!(varied, "a blank frame after 10 seconds");
    }
}

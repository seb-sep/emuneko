//! [`Ps1Core`]: Beetle PSX (Mednafen's PSX module), through its libretro
//! interface (`crates/beetle-psx-sys`), behind the [`Core`](crate::cores::Core)
//! trait. Everything libretro is in [`crate::cores::libretro`]; this is what
//! is specific to Beetle.
//!
//! Beetle is built with the software renderer and the interpreter (no GPU
//! context in a terminal, no JIT), and without threads. Games are discs:
//! Beetle opens `.cue`, `.chd`, `.pbp` and `.m3u` itself, so the game is
//! passed by path, and it needs a BIOS in the system directory.
//!
//! Video: XRGB8888, 256 to 640 pixels wide and 240 or 480 lines tall (576
//! on PAL), changing with the game's video mode.
//! Audio: 16-bit stereo at 44100 Hz.
//! Battery saves: memory card 1, 128 KiB.

use std::path::{Path, PathBuf};

use anyhow::Result;
use beetle_psx_sys as b;

use super::Ps1Button;
use super::bios::{MissingBios, Region};
use crate::cores::libretro::{Content, LibretroCore, LibretroFrontend, LoadOptions, Slot};
use crate::saves::Battery;

/// Beetle PSX as a [`LibretroCore`].
pub struct Beetle;

static SLOT: Slot = Slot::new();

impl LibretroCore for Beetle {
    type Button = Ps1Button;
    const NAME: &'static str = "Beetle PSX";
    const CONSOLE: &'static str = "PS1";
    const PIXEL_FORMATS: &'static [u32] = &[b::retro_pixel_format_RETRO_PIXEL_FORMAT_XRGB8888];
    /// Beetle's surface: 700 wide, 576 tall (PAL).
    const MAX_SIZE: (usize, usize) = (700, 576);
    const OPTIONS: &'static [(&'static str, &'static str)] = &[
        // No GPU context in a terminal. The default is `hardware`.
        ("beetle_psx_renderer", "software"),
        // Memory card 1 through RETRO_MEMORY_SAVE_RAM, so `Battery` owns it,
        // and no card 2, which Beetle would write to the save directory.
        ("beetle_psx_use_mednafen_memcard0_method", "libretro"),
        ("beetle_psx_enable_memcard1", "disabled"),
        // No read-ahead thread.
        ("beetle_psx_cd_access_method", "sync"),
        // Show the BIOS boot animation; revisit if it gets annoying.
        ("beetle_psx_skip_bios", "disabled"),
        // Without it every frame is the GPU's whole scanline (up to 700
        // wide), black margins included. `static` cuts the margins and
        // keeps the height at the video mode's 240 or 480 lines.
        ("beetle_psx_crop_overscan", "static"),
        // The region's real BIOS, not the bundled open one.
        ("beetle_psx_override_bios", "disabled"),
    ];

    /// Without the BIOS for the disc's region Beetle logs "Firmware is
    /// missing: scph5501.bin" and boots the open BIOS it carries, which
    /// games don't expect. Refuse that.
    fn after_load(log: &str) -> Result<()> {
        const MISSING: &str = "Firmware is missing:";
        if let Some(at) = log.find(MISSING) {
            let name = log[at + MISSING.len()..]
                .split_whitespace()
                .next()
                .unwrap_or("");
            if let Some(region) = Region::from_beetle_name(name) {
                return Err(MissingBios(region).into());
            }
        }
        Ok(())
    }

    fn api() -> &'static b::RetroApi {
        &b::API
    }

    fn slot() -> &'static Slot {
        &SLOT
    }

    fn retro_id(button: Ps1Button) -> u32 {
        match button {
            Ps1Button::Up => b::RETRO_DEVICE_ID_JOYPAD_UP,
            Ps1Button::Down => b::RETRO_DEVICE_ID_JOYPAD_DOWN,
            Ps1Button::Left => b::RETRO_DEVICE_ID_JOYPAD_LEFT,
            Ps1Button::Right => b::RETRO_DEVICE_ID_JOYPAD_RIGHT,
            // As RetroArch maps them.
            Ps1Button::Cross => b::RETRO_DEVICE_ID_JOYPAD_B,
            Ps1Button::Circle => b::RETRO_DEVICE_ID_JOYPAD_A,
            Ps1Button::Square => b::RETRO_DEVICE_ID_JOYPAD_Y,
            Ps1Button::Triangle => b::RETRO_DEVICE_ID_JOYPAD_X,
            Ps1Button::L1 => b::RETRO_DEVICE_ID_JOYPAD_L,
            Ps1Button::R1 => b::RETRO_DEVICE_ID_JOYPAD_R,
            Ps1Button::L2 => b::RETRO_DEVICE_ID_JOYPAD_L2,
            Ps1Button::R2 => b::RETRO_DEVICE_ID_JOYPAD_R2,
            Ps1Button::Select => b::RETRO_DEVICE_ID_JOYPAD_SELECT,
            Ps1Button::Start => b::RETRO_DEVICE_ID_JOYPAD_START,
        }
    }

    fn version() -> String {
        let mut info = b::retro_system_info::default();
        // SAFETY: valid before anything is loaded.
        unsafe { (b::API.get_system_info)(&mut info) };
        if info.library_version.is_null() {
            return String::new();
        }
        // SAFETY: a static NUL-terminated string.
        unsafe { std::ffi::CStr::from_ptr(info.library_version) }
            .to_string_lossy()
            .into_owned()
    }

    fn save_label(_size: usize) -> String {
        "memory card".into()
    }
}

/// What a PS1 game needs besides the disc.
pub struct Ps1Options {
    /// A directory with the BIOS (`scph5500.bin`, `scph5501.bin` or
    /// `scph5502.bin`, by region).
    pub system_dir: PathBuf,
}

/// A PlayStation running in Beetle PSX. Only one exists at a time per
/// process.
pub type Ps1Core = LibretroFrontend<Beetle>;

impl Ps1Core {
    /// Load the disc image at `game` (a `.cue`, `.chd`, `.pbp` or `.m3u`) and
    /// power on, with `battery`'s save in memory card 1. Waits if another
    /// thread has a PS1 running.
    pub fn load(game: &Path, battery: Battery, opts: Ps1Options) -> Result<Self> {
        Self::load_content(
            Content::Path(game.to_path_buf()),
            battery,
            LoadOptions {
                system_dir: Some(opts.system_dir),
                save_dir: None,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With another libretro core linked, an unprefixed
    /// `retro_get_system_info` would answer for whichever the linker loaded
    /// first.
    #[test]
    fn the_linked_core_is_beetle() {
        let mut info = b::retro_system_info::default();
        // SAFETY: valid before anything is loaded.
        unsafe { (b::API.get_system_info)(&mut info) };
        // SAFETY: a static NUL-terminated string.
        let name = unsafe { std::ffi::CStr::from_ptr(info.library_name) };
        assert_eq!(name.to_str().unwrap(), Beetle::NAME);
        assert!(info.need_fullpath);
    }
}

/// These need a PS1 BIOS, which can't be shipped: `EMUNEKO_PS1_BIOS` names
/// a 512 KiB dump (any region; it is offered as the North American one, so
/// Beetle logs that its checksum differs and runs it). Without it they are
/// skipped, like `real_rom_if_given`. The disc is a blank one made here, so
/// the BIOS boots to its logo and then to its "no disc" screen, which is
/// all the core needs to run. `EMUNEKO_PS1_GAME` points at a real disc for
/// the last test.
#[cfg(test)]
mod tests_with_bios {
    use super::*;
    use crate::cores::{Core, FrameOutput};
    use crate::pad::PadState;
    use crate::saves::{MemStore, SETTLE_FRAMES};

    /// A scratch directory, removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("emuneko-ps1-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A system directory holding the BIOS as `scph5501.bin`.
    fn system_dir(tag: &str) -> Option<Dir> {
        let bios = std::env::var("EMUNEKO_PS1_BIOS").ok()?;
        let d = Dir::new(tag);
        std::fs::copy(bios, d.0.join("scph5501.bin")).unwrap();
        Some(d)
    }

    /// A one-track disc of zeros: valid to Beetle, and not a game.
    fn blank_disc(dir: &Dir) -> PathBuf {
        numbered_disc(dir, "blank", 400)
    }

    /// A disc image of `sectors` empty sectors, as `<name>.cue` and `.bin`.
    /// Discs of different lengths are different discs to the core.
    fn numbered_disc(dir: &Dir, name: &str, sectors: usize) -> PathBuf {
        std::fs::write(dir.0.join(format!("{name}.bin")), vec![0u8; 2352 * sectors]).unwrap();
        let cue = dir.0.join(format!("{name}.cue"));
        std::fs::write(
            &cue,
            format!("FILE \"{name}.bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n"),
        )
        .unwrap();
        cue
    }

    fn load(disc: &Path, sys: &Dir, store: &MemStore) -> Ps1Core {
        Ps1Core::load(
            disc,
            Battery::open(store.clone()).unwrap(),
            Ps1Options {
                system_dir: sys.0.clone(),
            },
        )
        .unwrap()
    }

    fn frames(core: &mut Ps1Core, n: u32) {
        for _ in 0..n {
            core.step(PadState::default()).unwrap();
        }
    }

    /// Beetle doesn't refuse a missing BIOS: it logs "Firmware is missing"
    /// and boots the open one it carries, which is not what a game expects.
    /// The core turns that log line into a [`MissingBios`] error.
    #[test]
    fn without_a_bios_loading_says_which_region_is_missing() {
        let d = Dir::new("nobios");
        let disc = blank_disc(&d);
        let sys = Dir::new("nobios-sys");
        let e = Ps1Core::load(
            &disc,
            Battery::open(MemStore::default()).unwrap(),
            Ps1Options {
                system_dir: sys.0.clone(),
            },
        )
        .err()
        .expect("no BIOS is an error");
        let m = e.downcast_ref::<MissingBios>().expect("a MissingBios");
        assert_eq!(m.0, Region::NorthAmerica);
    }

    #[test]
    fn boots_draws_and_makes_sound() {
        let Some(sys) = system_dir("boot-sys") else {
            return;
        };
        let d = Dir::new("boot");
        let store = MemStore::default();
        let mut core = load(&blank_disc(&d), &sys, &store);
        assert_eq!(
            core.emulator().split(' ').take(2).collect::<Vec<_>>(),
            ["Beetle", "PSX"]
        );
        let mut sound = false;
        let mut sizes = std::collections::BTreeSet::new();
        for _ in 0..240 {
            let FrameOutput { video, audio } = core.step(PadState::default()).unwrap();
            sizes.insert((video.width(), video.height()));
            let a = audio.unwrap();
            assert_eq!(a.format().sample_rate, 44100);
            sound |= a.interleaved().iter().any(|s| *s != 0.0);
        }
        assert!(sound, "the BIOS startup sound");
        // The logo is on screen: some non-black pixels, and no margins
        // (overscan is cropped to 640 or 256 .. 368 wide).
        let f = core.frame();
        assert!(
            f.width() <= 640 && f.height() >= 240,
            "{}x{}",
            f.width(),
            f.height()
        );
        assert!((0..f.height()).any(|y| f.row(y).chunks(4).any(|p| p[..3] != [0, 0, 0])));
        assert!(!sizes.is_empty());
    }

    #[test]
    fn the_memory_card_is_the_battery_save() {
        let Some(sys) = system_dir("card-sys") else {
            return;
        };
        let d = Dir::new("card");
        // A card with a header and some data, as a game would leave it.
        let mut card = vec![0u8; 128 * 1024];
        card[..2].copy_from_slice(b"MC");
        card[127] = 0x0E; // the header frame's checksum
        card[4096] = 0x51;
        let store = MemStore::with(&card);
        {
            let mut core = load(&blank_disc(&d), &sys, &store);
            assert_eq!(core.save().unwrap().kind, "memory card");
            frames(&mut core, SETTLE_FRAMES + 5);
        }
        assert_eq!(
            store.data.borrow().as_deref(),
            Some(&card[..]),
            "a card nothing wrote to comes back as it was"
        );
        // A card the game has not touched is not stored at all.
        let store = MemStore::default();
        {
            let mut core = load(&blank_disc(&d), &sys, &store);
            frames(&mut core, SETTLE_FRAMES + 5);
        }
        assert!(store.data.borrow().is_none());
    }

    #[test]
    fn an_m3u_makes_a_multi_disc_game() {
        let Some(sys) = system_dir("disc-sys") else {
            return;
        };
        let d = Dir::new("disc");
        for (n, sectors) in [("disc1", 400), ("disc2", 500), ("disc3", 600)] {
            numbered_disc(&d, n, sectors);
        }
        let m3u = d.0.join("game.m3u");
        std::fs::write(&m3u, "disc1.cue\ndisc2.cue\ndisc3.cue\n").unwrap();
        let mut core = load(&m3u, &sys, &MemStore::default());
        frames(&mut core, 30);
        let at = |c: &Ps1Core| c.discs().map(|d| (d.count, d.current));
        assert_eq!(at(&core), Some((3, 0)));
        assert_eq!(core.status().as_deref(), Some("disc 1/3"));
        core.set_disc(2).unwrap();
        // The tray is open for a while; the status already says where to.
        assert_eq!(at(&core), Some((3, 2)));
        frames(&mut core, 40);
        assert_eq!(at(&core), Some((3, 2)));
        // The disc in the drive is part of the state.
        let snap = core.snapshot().unwrap();
        core.set_disc(1).unwrap();
        frames(&mut core, 40);
        assert_eq!(at(&core), Some((3, 1)));
        core.restore(&snap).unwrap();
        assert_eq!(at(&core), Some((3, 2)));
        assert!(core.set_disc(3).is_err());
    }

    #[test]
    fn snapshots_round_trip() {
        let Some(sys) = system_dir("snap-sys") else {
            return;
        };
        let d = Dir::new("snap");
        let store = MemStore::default();
        let mut core = load(&blank_disc(&d), &sys, &store);
        frames(&mut core, 120);
        let snap = core.snapshot().unwrap();
        assert!(snap.len() > 2 << 20, "{} bytes", snap.len());
        frames(&mut core, 60);
        let later = core.frame().row(100).to_vec();
        core.restore(&snap).unwrap();
        frames(&mut core, 60);
        assert_eq!(core.frame().row(100), later, "the same 60 frames again");
    }

    /// A real game: boots, draws, and doesn't fall over for ten seconds.
    #[test]
    fn real_game_if_given() {
        let (Ok(game), Some(sys)) = (std::env::var("EMUNEKO_PS1_GAME"), system_dir("real-sys"))
        else {
            return;
        };
        let store = MemStore::default();
        let mut core = load(Path::new(&game), &sys, &store);
        frames(&mut core, 600);
        let f = core.frame();
        assert!((0..f.height()).any(|y| f.row(y).chunks(4).any(|p| p[..3] != [0, 0, 0])));
    }
}

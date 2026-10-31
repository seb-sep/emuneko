//! The GBA core: mGBA 0.10.5 (built from source by `crates/mgba-sys`) behind
//! the [`Core`] trait, plus the GBA button enum. Nothing else outside the sys
//! crate knows about mGBA.
//!
//! The button enum is always compiled, so `[bind.gba]` stays valid config in
//! NES-only builds; the core itself needs the `gba` cargo feature.
//!
//! Saves: the frontend picks the path (next to the ROM). The file is opened
//! read/write and handed to mGBA before reset; mGBA maps it with
//! `MAP_SHARED` and writes through, msyncing a few frames after the game
//! stops writing and on teardown ([`Drop`]). So a save the game made is in
//! the file even if emuneko is killed. The save type is chosen in this order
//! (see [`save::decide`]): the existing file's size, mGBA's built-in
//! per-game override table (applied by reset), the ROM's library ID string
//! (`FLASH1M_V…` etc.), else mGBA's autodetection on first access.

use serde::Deserialize;

use crate::input::PadButton;

#[cfg(feature = "gba")]
pub use imp::GbaCore;

/// Every button on a GBA. Serde names are the config names.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GbaButton {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    L,
    R,
    Select,
    Start,
}

impl PadButton for GbaButton {
    const CONSOLE: &'static str = "gba";
    const ALL: &'static [GbaButton] = &[
        GbaButton::Up,
        GbaButton::Down,
        GbaButton::Left,
        GbaButton::Right,
        GbaButton::A,
        GbaButton::B,
        GbaButton::L,
        GbaButton::R,
        GbaButton::Select,
        GbaButton::Start,
    ];

    fn name(self) -> &'static str {
        match self {
            GbaButton::Up => "up",
            GbaButton::Down => "down",
            GbaButton::Left => "left",
            GbaButton::Right => "right",
            GbaButton::A => "a",
            GbaButton::B => "b",
            GbaButton::L => "l",
            GbaButton::R => "r",
            GbaButton::Select => "select",
            GbaButton::Start => "start",
        }
    }

    fn label(self) -> &'static str {
        match self {
            GbaButton::Up => "↑",
            GbaButton::Down => "↓",
            GbaButton::Left => "←",
            GbaButton::Right => "→",
            GbaButton::A => "A",
            GbaButton::B => "B",
            GbaButton::L => "L",
            GbaButton::R => "R",
            GbaButton::Select => "Sel",
            GbaButton::Start => "St",
        }
    }

    /// Same keys as the NES pad for the shared buttons. L/R: `u`/`i` sit
    /// above `j`/`k` (B/A), and `c`/`v` continue the `z`/`x` row.
    fn default_keys(self) -> &'static [&'static str] {
        match self {
            GbaButton::Up => &["up", "w"],
            GbaButton::Down => &["down", "s"],
            GbaButton::Left => &["left", "a"],
            GbaButton::Right => &["right", "d"],
            GbaButton::A => &["x", "k"],
            GbaButton::B => &["z", "j"],
            GbaButton::L => &["u", "c"],
            GbaButton::R => &["i", "v"],
            GbaButton::Select => &["backspace", "space", "shift"],
            GbaButton::Start => &["enter", "kpenter"],
        }
    }
}

// --------------------------------------------------------------------------
// Save-type selection (pure, unit-tested)
// --------------------------------------------------------------------------

#[cfg(feature = "gba")]
pub mod save {
    use std::fmt;

    /// A cartridge save chip.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SaveType {
        /// 32 KiB SRAM / FRAM.
        Sram,
        /// 64 KiB flash (512 Kbit).
        Flash64,
        /// 128 KiB flash (1 Mbit, two banks).
        Flash128,
        /// 512 B EEPROM (4 Kbit). mGBA grows it to 8 KiB if the game
        /// addresses past 512 B, so it's also the guess for "some EEPROM".
        Eeprom512,
        /// 8 KiB EEPROM (64 Kbit).
        Eeprom8k,
    }

    impl SaveType {
        /// The type a save file of `len` bytes was made for. Some emulators
        /// (mGBA included) append a 16-byte RTC block, so the low byte is
        /// ignored.
        pub fn from_size(len: u64) -> Option<SaveType> {
            match len & !0xFF {
                0x200 => Some(SaveType::Eeprom512),
                0x2000 => Some(SaveType::Eeprom8k),
                0x8000 => Some(SaveType::Sram),
                0x1_0000 => Some(SaveType::Flash64),
                0x2_0000 => Some(SaveType::Flash128),
                _ => None,
            }
        }

        /// Find the save library's ID string that Nintendo's SDK linked into
        /// the ROM (`EEPROM_V122`, `SRAM_V113`, `FLASH1M_V103`, ...). `None`
        /// if there is none, or if strings for different types are present.
        pub fn sniff(rom: &[u8]) -> Option<SaveType> {
            const IDS: &[(&[u8], SaveType)] = &[
                (b"EEPROM", SaveType::Eeprom512),
                (b"SRAM_F", SaveType::Sram),
                (b"SRAM", SaveType::Sram),
                (b"FLASH1M", SaveType::Flash128),
                (b"FLASH512", SaveType::Flash64),
                (b"FLASH", SaveType::Flash64),
            ];
            let mut found = None;
            // Every ID ends in `_V` + three digits; scan for that, then
            // check what precedes it.
            for i in 0..rom.len().saturating_sub(4) {
                if &rom[i..i + 2] != b"_V" || !rom[i + 2..i + 5].iter().all(u8::is_ascii_digit) {
                    continue;
                }
                let before = &rom[..i];
                let Some(&(_, t)) = IDS.iter().find(|(id, _)| before.ends_with(id)) else {
                    continue;
                };
                match found {
                    None => found = Some(t),
                    Some(prev) if prev == t => {}
                    Some(_) => return None,
                }
            }
            found
        }

        pub fn label(self) -> &'static str {
            match self {
                SaveType::Sram => "SRAM 32K",
                SaveType::Flash64 => "flash 64K",
                SaveType::Flash128 => "flash 128K",
                SaveType::Eeprom512 => "EEPROM 512B",
                SaveType::Eeprom8k => "EEPROM 8K",
            }
        }
    }

    impl fmt::Display for SaveType {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.label())
        }
    }

    /// Where the save type came from.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Source {
        /// Size of the existing save file.
        File,
        /// mGBA's per-game override table (by game code).
        Table,
        /// The ROM's save-library ID string.
        Rom,
        /// mGBA autodetects it on the game's first save access.
        Auto,
    }

    impl Source {
        pub fn label(self) -> &'static str {
            match self {
                Source::File => "from .sav size",
                Source::Table => "from mGBA's game table",
                Source::Rom => "from ROM ID",
                Source::Auto => "autodetect",
            }
        }
    }

    /// Pick the save type: the existing file's size wins (it's what the
    /// player's data is), then mGBA's override table if it set one, then
    /// the ROM's ID string, else leave it to autodetection. Returns the type
    /// to force, if any, and where the final type comes from.
    pub fn decide(
        file: Option<SaveType>,
        table_set: bool,
        rom: Option<SaveType>,
    ) -> (Option<SaveType>, Source) {
        match (file, table_set, rom) {
            (Some(t), _, _) => (Some(t), Source::File),
            (None, true, _) => (None, Source::Table),
            (None, false, Some(t)) => (Some(t), Source::Rom),
            (None, false, None) => (None, Source::Auto),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn sizes() {
            assert_eq!(SaveType::from_size(512), Some(SaveType::Eeprom512));
            assert_eq!(SaveType::from_size(8192), Some(SaveType::Eeprom8k));
            assert_eq!(SaveType::from_size(32768), Some(SaveType::Sram));
            assert_eq!(SaveType::from_size(65536), Some(SaveType::Flash64));
            assert_eq!(SaveType::from_size(131072), Some(SaveType::Flash128));
            // With mGBA's 16-byte RTC trailer.
            assert_eq!(SaveType::from_size(131072 + 16), Some(SaveType::Flash128));
            for n in [0, 16, 100, 4096, 40000, 1 << 20] {
                assert_eq!(SaveType::from_size(n), None, "{n}");
            }
        }

        fn rom(with: &[&[u8]]) -> Vec<u8> {
            let mut v = vec![0u8; 4096];
            for (i, s) in with.iter().enumerate() {
                let at = 512 + i * 256;
                v[at..at + s.len()].copy_from_slice(s);
            }
            v
        }

        #[test]
        fn sniffing() {
            let t = |ids: &[&[u8]]| SaveType::sniff(&rom(ids));
            assert_eq!(t(&[b"FLASH1M_V103"]), Some(SaveType::Flash128));
            assert_eq!(t(&[b"FLASH512_V131"]), Some(SaveType::Flash64));
            assert_eq!(t(&[b"FLASH_V126"]), Some(SaveType::Flash64));
            assert_eq!(t(&[b"SRAM_V112"]), Some(SaveType::Sram));
            assert_eq!(t(&[b"SRAM_F_V100"]), Some(SaveType::Sram));
            assert_eq!(t(&[b"EEPROM_V124"]), Some(SaveType::Eeprom512));
            // Repeats are fine; conflicting types are ambiguous.
            assert_eq!(
                t(&[b"FLASH1M_V103", b"FLASH1M_V103"]),
                Some(SaveType::Flash128)
            );
            assert_eq!(t(&[b"SRAM_V112", b"EEPROM_V124"]), None);
            // Needs `_V` + 3 digits, and a known prefix.
            assert_eq!(t(&[b"FLASH1M_V1"]), None);
            assert_eq!(t(&[b"FLASH1M_Vabc"]), None);
            assert_eq!(t(&[b"FOO_V123"]), None);
            assert_eq!(t(&[]), None);
            // At the very end of the ROM.
            let mut v = vec![0u8; 64];
            v.extend_from_slice(b"SRAM_V113");
            assert_eq!(SaveType::sniff(&v), Some(SaveType::Sram));
            assert_eq!(SaveType::sniff(b"_V12"), None);
        }

        #[test]
        fn decision_order() {
            use SaveType::*;
            // The file's size beats everything.
            assert_eq!(
                decide(Some(Flash128), true, Some(Sram)),
                (Some(Flash128), Source::File)
            );
            // Then the table (already applied by reset: nothing to force).
            assert_eq!(decide(None, true, Some(Sram)), (None, Source::Table));
            // Then the ROM string.
            assert_eq!(
                decide(None, false, Some(Flash64)),
                (Some(Flash64), Source::Rom)
            );
            assert_eq!(decide(None, false, None), (None, Source::Auto));
        }
    }
}

// --------------------------------------------------------------------------
// The core
// --------------------------------------------------------------------------

#[cfg(feature = "gba")]
mod imp {
    use std::ffi::{CStr, CString, c_char, c_int};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{self, NonNull};
    use std::sync::Once;

    use anyhow::{Context, Result, bail, ensure};
    use mgba_sys as m;

    use super::GbaButton;
    use super::save::{SaveType, Source, decide};
    use crate::cores::{AudioFormat, Channels, Core, Frame, FrameOutput, Rect, Samples, VideoSpec};
    use crate::input::{PadButton, PadState};

    #[cfg(target_endian = "big")]
    compile_error!("mGBA's XBGR8 frames are only RGBA8 bytes on little-endian hosts");

    const WIDTH: usize = 240;
    const HEIGHT: usize = 160;
    /// CPU clock (16.78 MHz) / cycles per frame (228 lines x 1232).
    const CLOCK: u32 = m::GBA_ARM7TDMI_FREQUENCY;
    const FPS: f64 = CLOCK as f64 / m::VIDEO_TOTAL_LENGTH as f64;
    /// blip_buf capacity in samples per channel; drained every frame (at
    /// most ~4400 per frame at the highest 262 kHz mixing rate).
    const AUDIO_BUFFER: usize = 0x2000;

    /// GBA key bits for `setKeys`.
    fn key_bit(b: GbaButton) -> u32 {
        1 << match b {
            GbaButton::A => 0,
            GbaButton::B => 1,
            GbaButton::Select => 2,
            GbaButton::Start => 3,
            GbaButton::Right => 4,
            GbaButton::Left => 5,
            GbaButton::Up => 6,
            GbaButton::Down => 7,
            GbaButton::R => 8,
            GbaButton::L => 9,
        }
    }

    fn to_mgba(t: SaveType) -> m::SavedataType {
        match t {
            SaveType::Sram => m::SavedataType_SAVEDATA_SRAM,
            SaveType::Flash64 => m::SavedataType_SAVEDATA_FLASH512,
            SaveType::Flash128 => m::SavedataType_SAVEDATA_FLASH1M,
            SaveType::Eeprom512 => m::SavedataType_SAVEDATA_EEPROM512,
            SaveType::Eeprom8k => m::SavedataType_SAVEDATA_EEPROM,
        }
    }

    fn mgba_label(t: m::SavedataType) -> &'static str {
        match t {
            m::SavedataType_SAVEDATA_AUTODETECT => "not detected yet",
            m::SavedataType_SAVEDATA_FORCE_NONE => "none",
            m::SavedataType_SAVEDATA_SRAM => SaveType::Sram.label(),
            m::SavedataType_SAVEDATA_FLASH512 => SaveType::Flash64.label(),
            m::SavedataType_SAVEDATA_FLASH1M => SaveType::Flash128.label(),
            m::SavedataType_SAVEDATA_EEPROM => SaveType::Eeprom8k.label(),
            m::SavedataType_SAVEDATA_EEPROM512 => SaveType::Eeprom512.label(),
            m::SavedataType_SAVEDATA_SRAM512 => "SRAM 64K",
            _ => "unknown",
        }
    }

    // ---- logging ----

    unsafe extern "C" {
        fn vsnprintf(buf: *mut c_char, n: usize, fmt: *const c_char, ap: m::va_list) -> c_int;
    }

    /// mGBA prints to stdout when no logger is set, which would corrupt the
    /// terminal. Drop everything, unless EMUNEKO_MGBA_LOG is set (then
    /// warnings and above go to stderr; useful with --dump).
    unsafe extern "C" fn log_cb(
        _: *mut m::mLogger,
        category: c_int,
        level: m::mLogLevel,
        fmt: *const c_char,
        ap: m::va_list,
    ) {
        static VERBOSE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*VERBOSE.get_or_init(|| std::env::var_os("EMUNEKO_MGBA_LOG").is_some()) {
            return;
        }
        let mut buf = [0 as c_char; 512];
        // SAFETY: mGBA passes a printf format and its matching va_list;
        // vsnprintf NUL-terminates within `buf`.
        unsafe {
            vsnprintf(buf.as_mut_ptr(), buf.len(), fmt, ap);
            let cat = CStr::from_ptr(m::mLogCategoryName(category)).to_string_lossy();
            let msg = CStr::from_ptr(buf.as_ptr()).to_string_lossy();
            eprintln!("[mGBA {cat} {level:#x}] {msg}");
        }
    }

    fn install_logger() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let logger = Box::leak(Box::new(m::mLogger {
                log: Some(log_cb),
                filter: ptr::null_mut(),
            }));
            // SAFETY: the logger lives forever.
            unsafe { m::mLogSetDefaultLogger(logger) };
        });
    }

    fn cpath(p: &Path) -> Result<CString> {
        CString::new(p.as_os_str().as_bytes())
            .with_context(|| format!("path {} contains a NUL byte", p.display()))
    }

    // ---- the core ----

    /// A GBA running in mGBA. Owns the `mCore`; dropping it deinitializes
    /// the core, which flushes and closes the save file.
    pub struct GbaCore {
        core: NonNull<m::mCore>,
        /// mGBA renders straight into this (XBGR8 = R, G, B, X bytes on
        /// little-endian). Boxed so it never moves.
        video: Box<[u32]>,
        /// `VFileFromMemory` doesn't copy, so the ROM must outlive the core.
        _rom: Box<[u8]>,
        audio_on: bool,
        /// Current `GBAAudio::sampleInterval` (CPU cycles per sample); the
        /// mixing rate is `CLOCK / interval` (32768 Hz by default).
        interval: i32,
        pcm: Vec<i16>,
        audio: Vec<f32>,
        save_path: PathBuf,
        /// The save file didn't exist before we opened (and created) it.
        save_created: bool,
        /// Forced at load, re-applied after each reset (reset re-applies
        /// mGBA's override table).
        forced: Option<SaveType>,
        save_source: Source,
    }

    impl GbaCore {
        /// Load a ROM image, attach the save file at `save` (created if
        /// missing) and power on. `bios`: a real GBA BIOS image instead of
        /// mGBA's built-in HLE BIOS.
        pub fn load(rom: Vec<u8>, save: &Path, bios: Option<&Path>) -> Result<Self> {
            m::check_layout().map_err(anyhow::Error::msg)?;
            install_logger();
            let mut rom = rom.into_boxed_slice();
            let sniffed = SaveType::sniff(&rom);
            let mut video = vec![0u32; WIDTH * HEIGHT].into_boxed_slice();

            // Open (or create) the save file ourselves first, for a clear
            // error and to learn its size.
            let old_len = std::fs::metadata(save).ok().map(|md| md.len());
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(save)
                .with_context(|| format!("opening save file {}", save.display()))?;
            let save_c = cpath(save)?;
            let bios_c = bios.map(cpath).transpose()?;

            // SAFETY: plain mGBA API use, in the documented order: create,
            // init, buffers, ROM, save, BIOS, reset. Every pointer handed
            // over outlives the core (owned by `Self`, freed after deinit).
            unsafe {
                let core = NonNull::new(m::GBACoreCreate()).context("GBACoreCreate failed")?;
                let c = core.as_ptr();
                ensure!((*c).init.unwrap()(c), "mGBA core init failed");
                let mut this = GbaCore {
                    core,
                    video: Box::default(),
                    _rom: Box::default(),
                    audio_on: true,
                    interval: 0,
                    pcm: Vec::new(),
                    audio: Vec::new(),
                    save_path: save.to_path_buf(),
                    save_created: old_len.is_none(),
                    forced: None,
                    save_source: Source::Auto,
                };
                // From here on, errors drop `this`, which deinits the core.
                m::mCoreInitConfig(c, ptr::null());
                (*c).setVideoBuffer.unwrap()(c, video.as_mut_ptr(), WIDTH);
                (*c).setAudioBufferSize.unwrap()(c, AUDIO_BUFFER);

                let vf = m::VFileFromMemory(rom.as_mut_ptr().cast(), rom.len());
                ensure!(!vf.is_null(), "VFileFromMemory failed");
                if !m::GBAIsROM(vf) {
                    (*vf).close.unwrap()(vf);
                    bail!("not a GBA ROM (no valid cartridge header)");
                }
                ensure!((*c).loadROM.unwrap()(c, vf), "mGBA couldn't load the ROM");
                this._rom = rom;
                this.video = video;

                let svf = m::VFileOpen(save_c.as_ptr(), libc::O_CREAT | libc::O_RDWR);
                ensure!(
                    !svf.is_null(),
                    "mGBA couldn't open save file {}",
                    save.display()
                );
                ensure!(
                    (*c).loadSave.unwrap()(c, svf),
                    "mGBA couldn't attach save file {}",
                    save.display()
                );

                if let (Some(bios), Some(bios_c)) = (bios, &bios_c) {
                    let bvf = m::VFileOpen(bios_c.as_ptr(), libc::O_RDONLY);
                    ensure!(!bvf.is_null(), "can't open BIOS {}", bios.display());
                    if !m::GBAIsBIOS(bvf) {
                        (*bvf).close.unwrap()(bvf);
                        bail!("{} is not a GBA BIOS image", bios.display());
                    }
                    ensure!(
                        (*c).loadBIOS.unwrap()(c, bvf, 0),
                        "mGBA couldn't load BIOS {}",
                        bios.display()
                    );
                }

                (*c).reset.unwrap()(c);
                let table_set = this.savedata_type() != m::SavedataType_SAVEDATA_AUTODETECT;
                let file = old_len.and_then(SaveType::from_size);
                (this.forced, this.save_source) = decide(file, table_set, sniffed);
                this.apply_forced();
                this.sync_audio_rate();
                Ok(this)
            }
        }

        fn gba(&self) -> *mut m::GBA {
            // SAFETY: `board` is the GBA struct for a GBA core.
            unsafe { (*self.core.as_ptr()).board.cast() }
        }

        fn savedata_type(&self) -> m::SavedataType {
            // SAFETY: the core is alive; plain field read.
            unsafe { (*self.gba()).memory.savedata.type_ }
        }

        fn apply_forced(&mut self) {
            if let Some(t) = self.forced {
                // SAFETY: no-op if already that type; else re-inits savedata
                // on the same file before the game touches it.
                unsafe { m::GBASavedataForceType(&mut (*self.gba()).memory.savedata, to_mgba(t)) };
            }
        }

        /// Follow the game's mixing rate (SOUNDBIAS can switch it between
        /// 32768 and 262144 Hz): blip_buf then outputs at that rate.
        fn sync_audio_rate(&mut self) {
            // SAFETY: field read and blip calls on the core's own channels.
            unsafe {
                let interval = (*self.gba()).audio.sampleInterval.max(1);
                if interval == self.interval {
                    return;
                }
                self.interval = interval;
                let rate = f64::from(CLOCK) / f64::from(interval);
                for ch in 0..2 {
                    let b = self.channel(ch);
                    m::blip_set_rates(b, f64::from(CLOCK), rate);
                }
            }
        }

        fn channel(&self, ch: c_int) -> *mut m::blip_t {
            let c = self.core.as_ptr();
            // SAFETY: GBA cores have channels 0 (left) and 1 (right).
            unsafe { (*c).getAudioChannel.unwrap()(c, ch) }
        }

        /// The current mixing rate in Hz.
        fn rate(&self) -> u32 {
            CLOCK / self.interval.max(1) as u32
        }

        /// Pull this frame's samples out of blip_buf (always, so it never
        /// fills up), as interleaved stereo f32.
        fn drain_audio(&mut self) {
            let (l, r) = (self.channel(0), self.channel(1));
            self.audio.clear();
            // SAFETY: reads at most `n` stereo frames into a buffer of 2n.
            unsafe {
                let n = m::blip_samples_avail(l)
                    .min(m::blip_samples_avail(r))
                    .max(0);
                if !self.audio_on {
                    m::blip_clear(l);
                    m::blip_clear(r);
                    return;
                }
                self.pcm.resize(n as usize * 2, 0);
                let p = self.pcm.as_mut_ptr();
                m::blip_read_samples(l, p, n, 1);
                m::blip_read_samples(r, p.add(1), n, 1);
            }
            self.audio
                .extend(self.pcm.iter().map(|&s| f32::from(s) / 32768.0));
        }

        fn video_frame(&self) -> Frame<'_> {
            // SAFETY: reinterpreting the u32 pixels as bytes.
            let bytes = unsafe {
                std::slice::from_raw_parts(self.video.as_ptr().cast::<u8>(), self.video.len() * 4)
            };
            Frame::new(bytes, WIDTH, HEIGHT, WIDTH * 4).expect("GBA frame size")
        }
    }

    impl Core for GbaCore {
        type Button = GbaButton;

        fn video(&self) -> VideoSpec {
            VideoSpec {
                visible: Rect {
                    x: 0,
                    y: 0,
                    w: WIDTH,
                    h: HEIGHT,
                },
                frame_rate: FPS,
            }
        }

        /// The GBA always reports its native mixing rate (usually 32768 Hz,
        /// stereo); the frontend resamples. Only on/off matters here.
        fn set_audio(&mut self, rate: Option<u32>) {
            self.audio_on = rate.is_some();
        }

        fn step(&mut self, pad: PadState<GbaButton>) -> Result<FrameOutput<'_>> {
            let keys = GbaButton::ALL
                .iter()
                .filter(|b| pad.contains(**b))
                .fold(0, |k, &b| k | key_bit(b));
            let c = self.core.as_ptr();
            // The rate in effect while this frame's samples were mixed.
            let rate = self.rate();
            // SAFETY: the core is alive and single-threaded.
            unsafe {
                (*c).setKeys.unwrap()(c, keys);
                (*c).runFrame.unwrap()(c);
            }
            self.drain_audio();
            self.sync_audio_rate();
            let audio = if self.audio_on {
                let format = AudioFormat {
                    sample_rate: rate,
                    channels: Channels::Stereo,
                };
                Some(Samples::new(&self.audio, format)?)
            } else {
                None
            };
            Ok(FrameOutput {
                video: self.video_frame(),
                audio,
            })
        }

        fn frame(&mut self) -> Frame<'_> {
            self.video_frame()
        }

        fn reset(&mut self) {
            let c = self.core.as_ptr();
            // SAFETY: the core is alive.
            unsafe { (*c).reset.unwrap()(c) };
            self.apply_forced();
            self.sync_audio_rate();
        }

        fn status(&self) -> Option<String> {
            Some(format!(
                "save {} ({})",
                mgba_label(self.savedata_type()),
                self.save_source.label()
            ))
        }
    }

    impl Drop for GbaCore {
        fn drop(&mut self) {
            let c = self.core.as_ptr();
            // SAFETY: deinit unmaps (msync) and closes the save and ROM
            // VFiles, then frees the core. Our buffers are freed after this.
            unsafe {
                m::mCoreConfigDeinit(&mut (*c).config);
                (*c).deinit.unwrap()(c);
            }
            // Don't leave an empty .sav behind for games that never saved.
            if self.save_created && std::fs::metadata(&self.save_path).is_ok_and(|md| md.len() == 0)
            {
                let _ = std::fs::remove_file(&self.save_path);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn rate_and_fps() {
            assert!((FPS - 59.7275).abs() < 1e-4, "{FPS}");
            assert_eq!(CLOCK / 512, 32768);
        }

        #[test]
        fn key_bits_are_distinct() {
            let all = GbaButton::ALL.iter().fold(0, |k, &b| {
                assert_eq!(k & key_bit(b), 0);
                k | key_bit(b)
            });
            assert_eq!(all, 0x3FF);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::value::{Error, StrDeserializer};

    #[test]
    fn names_match_serde() {
        for &b in GbaButton::ALL {
            let parsed = GbaButton::deserialize(StrDeserializer::<Error>::new(b.name())).unwrap();
            assert_eq!(parsed, b);
        }
    }
}

//! [`GbaCore`]: mGBA behind the [`Core`] trait.

use std::ffi::{CStr, CString, c_char, c_int};
use std::path::Path;
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::sync::Once;

use anyhow::{Context, Result, bail, ensure};
use mgba_sys as m;

use super::clib;

use super::GbaButton;
use super::save_type::{SaveType, Source, decide};
use super::vfile::SaveFile;
use crate::cores::{AudioFormat, Channels, Core, Frame, FrameOutput, Rect, Samples, VideoSpec};
use crate::named::Named;
use crate::pad::PadState;
use crate::saves::{Battery, SaveInfo};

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

/// A `va_list` as a function receives it. Where it's an array type (x86_64
/// outside Windows: `__va_list_tag[1]`), C passes a pointer to its first
/// element; elsewhere (macOS and Linux on arm64, wasm) the `va_list` itself.
#[cfg(all(target_arch = "x86_64", not(windows)))]
type VaListArg = *mut m::__va_list_tag;
#[cfg(not(all(target_arch = "x86_64", not(windows))))]
type VaListArg = m::va_list;

unsafe extern "C" {
    fn vsnprintf(buf: *mut c_char, n: usize, fmt: *const c_char, ap: VaListArg) -> c_int;
}

/// mGBA prints to stdout when no logger is set, which would corrupt the
/// terminal. Drop everything, unless EMUNEKO_MGBA_LOG is set (then
/// warnings and above go to stderr; useful with --dump).
unsafe extern "C" fn log_cb(
    _: *mut m::mLogger,
    category: c_int,
    level: m::mLogLevel,
    fmt: *const c_char,
    ap: VaListArg,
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
    CString::new(p.as_os_str().as_encoded_bytes())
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
    /// The battery save; shared with our save `VFile` (owned by mGBA),
    /// which persists to it.
    battery: Rc<Battery>,
    /// Forced at load, re-applied after each reset (reset re-applies
    /// mGBA's override table).
    forced: Option<SaveType>,
    save_source: Source,
}

impl GbaCore {
    /// Load a ROM image, attach the battery save (stored on the game's
    /// first save; an existing save's size picks the save type) and power
    /// on. `bios`: a real GBA BIOS image instead of
    /// mGBA's built-in HLE BIOS.
    pub fn load(rom: Vec<u8>, battery: Battery, bios: Option<&Path>) -> Result<Self> {
        #[cfg(target_arch = "wasm32")]
        m::wasm::init();
        m::check_layout().map_err(anyhow::Error::msg)?;
        install_logger();
        let mut rom = rom.into_boxed_slice();
        let sniffed = SaveType::sniff(&rom);
        let mut video = vec![0u32; WIDTH * HEIGHT].into_boxed_slice();

        // An existing save's length picks the type.
        let old_len = battery.stored().map(|d| d.len() as u64);
        let battery = Rc::new(battery);
        let bios_c = bios.map(cpath).transpose()?;

        // SAFETY: plain mGBA API use, in the documented order: create,
        // init, buffers, ROM, save, BIOS, reset. Every pointer handed
        // over outlives the core (owned by `Self`, freed after deinit).
        unsafe {
            let core = NonNull::new(m::GBACoreCreate()).context("GBACoreCreate failed")?;
            let c = core.as_ptr();
            // On failure the (never initialized) core struct leaks.
            m::check_core(c).map_err(anyhow::Error::msg)?;
            ensure!((*c).init.unwrap()(c), "mGBA core init failed");
            let mut this = GbaCore {
                core,
                video: Box::default(),
                _rom: Box::default(),
                audio_on: true,
                interval: 0,
                pcm: Vec::new(),
                audio: Vec::new(),
                battery: battery.clone(),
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

            // mGBA owns it from here (savedata.realVf) and frees it via
            // its close callback, even if loadSave fails.
            let svf = SaveFile::new(battery).into_vfile();
            ensure!(
                (*c).loadSave.unwrap()(c, svf),
                "mGBA couldn't attach the save file"
            );

            if let (Some(bios), Some(bios_c)) = (bios, &bios_c) {
                let bvf = m::VFileOpen(bios_c.as_ptr(), clib::O_RDONLY);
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

/// Running in pieces, for [`GbaLink`](super::GbaLink): it interleaves its
/// cores a few hundred cycles at a time rather than a frame.
impl GbaCore {
    pub(super) fn sio(&self) -> *mut m::GBASIO {
        // SAFETY: a field of the live GBA.
        unsafe { &raw mut (*self.gba()).sio }
    }

    pub(super) fn set_keys(&mut self, pad: PadState<GbaButton>) {
        let keys = GbaButton::ALL
            .iter()
            .filter(|b| pad.contains(**b))
            .fold(0, |k, &b| k | key_bit(b));
        let c = self.core.as_ptr();
        // SAFETY: the core is alive.
        unsafe { (*c).setKeys.unwrap()(c, keys) };
    }

    /// Run the CPU up to its next event, and handle it.
    pub(super) fn run_loop(&mut self) {
        let c = self.core.as_ptr();
        // SAFETY: the core is alive and single-threaded.
        unsafe { (*c).runLoop.unwrap()(c) };
    }

    /// Frames finished since power on.
    pub(super) fn frame_counter(&self) -> u32 {
        let c = self.core.as_ptr();
        // SAFETY: the core is alive.
        unsafe { (*c).frameCounter.unwrap()(c) }
    }

    /// CPU cycles run, wrapping at 2^32 (every 4 minutes or so). mGBA's
    /// 64-bit `mTimingGlobalTime` only counts in debugger builds.
    pub(super) fn cycles(&self) -> u32 {
        // SAFETY: a field of the live GBA.
        unsafe { m::mTimingCurrentTime(&(*self.gba()).timing) as u32 }
    }

    /// The mixing rate now; pass it to [`take_audio`](Self::take_audio)
    /// once the samples it covers are mixed.
    pub(super) fn audio_rate(&self) -> u32 {
        self.rate()
    }

    /// Move the samples mixed since the last call (mixed at `rate`) to
    /// [`audio`](Self::audio), and follow any change of rate the game
    /// made. Their format, or `None` with audio off.
    pub(super) fn take_audio(&mut self, rate: u32) -> Option<AudioFormat> {
        self.drain_audio();
        self.sync_audio_rate();
        self.audio_on.then_some(AudioFormat {
            sample_rate: rate,
            channels: Channels::Stereo,
        })
    }

    /// What [`take_audio`](Self::take_audio) took: interleaved stereo.
    pub(super) fn audio(&self) -> &[f32] {
        &self.audio
    }

    /// The screen as mGBA has drawn it so far: 240x160 RGBA8, packed.
    pub(super) fn pixels(&self) -> &[u8] {
        // SAFETY: reinterpreting the u32 pixels as bytes.
        unsafe {
            std::slice::from_raw_parts(self.video.as_ptr().cast::<u8>(), self.video.len() * 4)
        }
    }
}

/// Hooks for the in-crate save tests (`tests_roms`).
#[cfg(test)]
impl GbaCore {
    /// A 32-bit read through the bus, as the CPU sees it.
    pub fn bus_read32(&self, addr: u32) -> u32 {
        let c = self.core.as_ptr();
        // SAFETY: the core is alive; bus reads have no side effects on RAM.
        unsafe { (*c).busRead32.unwrap()(c, addr) }
    }

    pub fn save_writes(&self) -> u64 {
        self.battery.writes()
    }

    pub fn save_error(&self) -> Option<String> {
        self.battery.error()
    }

    /// Give the cart an RTC, like mGBA's table does for Pokémon. Reads the
    /// existing save's RTC trailer, if any.
    pub fn force_rtc(&mut self) {
        let o = m::GBACartridgeOverride {
            id: [0; 4],
            savetype: m::SavedataType_SAVEDATA_AUTODETECT,
            hardware: m::GBAHardwareDevice_HW_RTC as c_int,
            idleLoop: u32::MAX, // IDLE_LOOP_NONE
            mirroring: false,
            vbaBugCompat: false,
        };
        // SAFETY: the core is alive; the override is read during the call.
        unsafe { m::GBAOverrideApply(self.gba(), &o) };
    }

    /// The RTC registers as mGBA holds them: 7 time bytes and control.
    pub fn rtc_regs(&self) -> [u8; 8] {
        // SAFETY: plain field reads.
        unsafe {
            let rtc = &(*self.gba()).memory.hw.rtc;
            let mut r = [0u8; 8];
            r[..7].copy_from_slice(&rtc.time);
            r[7] = rtc.control;
            r
        }
    }
}

/// Close a VFile of ours.
///
/// # Safety
///
/// `vf` is a live VFile, not used again.
unsafe fn close(vf: *mut m::VFile) {
    // SAFETY: per the contract.
    unsafe {
        if let Some(close) = (*vf).close {
            close(vf);
        }
    }
}

/// Save states (the whole console, as mGBA serializes it).
impl GbaCore {
    /// The console's state, as mGBA writes it with `flags`
    /// (`SAVESTATE_*`). An error, never a panic, if mGBA can't.
    pub fn save_state(&mut self, flags: u32) -> Result<Vec<u8>> {
        let c = self.core.as_ptr();
        // SAFETY: a memory VFile we create, use and close here, on every
        // path.
        unsafe {
            let vf = m::VFileMemChunk(ptr::null(), 0);
            ensure!(!vf.is_null(), "mGBA couldn't make a buffer for the state");
            let out = (|| {
                ensure!(
                    m::mCoreSaveStateNamed(c, vf, flags as c_int),
                    "mGBA couldn't save the state"
                );
                let size = (*vf).size.context("mGBA buffer has no size")?;
                let seek = (*vf).seek.context("mGBA buffer can't seek")?;
                let read = (*vf).read.context("mGBA buffer can't be read")?;
                let n = usize::try_from(size(vf)).context("mGBA state size")?;
                let mut out = vec![0u8; n];
                seek(vf, 0, clib::SEEK_SET);
                let got = read(vf, out.as_mut_ptr().cast(), n);
                ensure!(
                    usize::try_from(got).ok() == Some(n),
                    "mGBA state: read {got} of {n} bytes"
                );
                Ok(out)
            })();
            close(vf);
            out
        }
    }

    /// Load a state from [`save_state`](Self::save_state) with `flags`.
    /// mGBA checks it (format and version, that it's for this game and
    /// ROM, sane CPU state) before applying anything, so on an error the
    /// running game is as it was.
    pub fn load_state(&mut self, state: &[u8], flags: u32) -> Result<()> {
        let c = self.core.as_ptr();
        // SAFETY: VFileMemChunk copies `state`; closed here.
        unsafe {
            let vf = m::VFileMemChunk(state.as_ptr().cast(), state.len());
            ensure!(!vf.is_null(), "mGBA couldn't make a buffer for the state");
            let ok = m::mCoreLoadStateNamed(c, vf, flags as c_int);
            close(vf);
            ensure!(
                ok,
                "mGBA refused the state ({} bytes): not a GBA state, damaged, \
                 from a newer mGBA, or for another game",
                state.len()
            );
        }
        Ok(())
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
        self.set_keys(pad);
        // The rate in effect while this frame's samples were mixed.
        let rate = self.rate();
        let c = self.core.as_ptr();
        // SAFETY: the core is alive and single-threaded.
        unsafe { (*c).runFrame.unwrap()(c) };
        let audio = match self.take_audio(rate) {
            Some(format) => Some(Samples::new(&self.audio, format)?),
            None => None,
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

    fn emulator(&self) -> String {
        format!("mGBA {}", m::VERSION)
    }

    /// With the save memory and the cartridge clock; no screenshot (that
    /// would make it a PNG) and no cheats.
    fn snapshot(&mut self) -> Result<Vec<u8>> {
        self.save_state(m::SAVESTATE_SAVEDATA | m::SAVESTATE_RTC)
    }

    fn restore(&mut self, state: &[u8]) -> Result<()> {
        self.load_state(state, m::SAVESTATE_SAVEDATA | m::SAVESTATE_RTC)?;
        self.sync_audio_rate();
        Ok(())
    }

    fn save(&self) -> Option<SaveInfo> {
        let kind = format!(
            "{} ({})",
            mgba_label(self.savedata_type()),
            self.save_source.label()
        );
        Some(SaveInfo::of(kind, &self.battery))
    }
}

impl Drop for GbaCore {
    fn drop(&mut self) {
        let c = self.core.as_ptr();
        // SAFETY: deinit unmaps and closes the save VFile (which persists
        // it if it changed) and the ROM's, then frees the core. Our
        // buffers, and the battery (which reports a failed write when
        // dropped), are freed after this.
        unsafe {
            m::mCoreConfigDeinit(&mut (*c).config);
            (*c).deinit.unwrap()(c);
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

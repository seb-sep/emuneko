//! [`SnesCore`]: Snes9x 1.63, through its own libretro frontend
//! (`crates/snes9x-sys`), behind the [`Core`] trait.
//!
//! libretro is a callback API: `retro_run` emulates a frame and calls back
//! with its video, audio and an input query, and the "environment" callback
//! answers the core's questions about the frontend. The callbacks carry no
//! context pointer, and Snes9x keeps the console in C++ globals, so there
//! is one SNES per process: [`SnesCore::load`] takes a process-wide lock
//! (waiting for another thread's core to drop), and the callbacks find this
//! core's buffers through [`SHARED`].
//!
//! Video: Snes9x renders RGB565 at 256 or 512 pixels wide (hi-res modes 5
//! and 6, pseudo hi-res) and 224 or 448 lines tall (interlace), with the
//! overscan lines already cropped by libretro.cpp's default; the size can
//! change from one frame to the next. We convert to RGBA8 as it arrives.
//! Audio: 16-bit stereo at Snes9x's 32040 Hz; the frontend resamples.
//!
//! Battery saves: the cartridge SRAM (`RETRO_MEMORY_SAVE_RAM`), the same
//! raw `.srm` bytes other emulators use. Snes9x doesn't say when a game has
//! finished writing it, so like the NES core we persist once it has stopped
//! changing ([`Settle`]), and on drop.

use std::cell::Cell;
use std::ffi::{c_uint, c_void};
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Result, bail, ensure};
use snes9x_sys as s;

use super::SnesButton;
use crate::cores::{AudioFormat, Channels, Core, Frame, FrameOutput, Rect, Samples, VideoSpec};
use crate::named::Named;
use crate::pad::PadState;
use crate::saves::{Battery, SaveInfo, Settle};

/// The largest frame Snes9x hands us with overscan cropped: 512 wide
/// (hi-res), 448 tall (interlace).
const MAX_WIDTH: usize = 512;
const MAX_HEIGHT: usize = 448;
/// Before the first frame.
const BASE_WIDTH: usize = 256;
const BASE_HEIGHT: usize = 224;

/// Held by the one live core (see the module docs).
static ONE: Mutex<()> = Mutex::new(());

thread_local! {
    /// Whether this thread holds [`ONE`], so a second load here errors
    /// instead of deadlocking.
    static HELD: Cell<bool> = const { Cell::new(false) };
}

/// The live core's callback state, or null. Only dereferenced inside
/// `retro_*` calls made by that core (on its thread, under [`ONE`]).
static SHARED: AtomicPtr<Shared> = AtomicPtr::new(ptr::null_mut());

/// What the callbacks read and write.
struct Shared {
    /// The latest frame, RGBA8, `width * height` packed.
    video: Vec<u8>,
    width: usize,
    height: usize,
    /// This frame's samples, interleaved stereo f32.
    audio: Vec<f32>,
    audio_on: bool,
    /// Held buttons, bit `RETRO_DEVICE_ID_JOYPAD_*`.
    pad: u16,
}

/// The libretro id of each button.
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

/// Run `f` on the live core's state; nothing if there is none.
fn with_shared<R: Default>(f: impl FnOnce(&mut Shared) -> R) -> R {
    let p = SHARED.load(Ordering::Acquire);
    if p.is_null() {
        return R::default();
    }
    // SAFETY: non-null only while its `SnesCore` lives, and callbacks only
    // run inside that core's `retro_*` calls, while it holds no reference.
    f(unsafe { &mut *p })
}

// ---- callbacks ----

unsafe extern "C" fn environment(cmd: c_uint, data: *mut c_void) -> bool {
    // SAFETY (all arms): libretro defines `data`'s type for each command.
    match cmd {
        s::RETRO_ENVIRONMENT_SET_PIXEL_FORMAT => {
            let fmt = unsafe { *data.cast::<s::retro_pixel_format>() };
            fmt == s::retro_pixel_format_RETRO_PIXEL_FORMAT_RGB565
        }
        s::RETRO_ENVIRONMENT_GET_LOG_INTERFACE => {
            let cb = unsafe { &mut *data.cast::<s::retro_log_callback>() };
            cb.log = Some(s::emuneko_snes9x_log);
            true
        }
        s::RETRO_ENVIRONMENT_GET_AUDIO_VIDEO_ENABLE => {
            // Bit 0: render video, bit 1: produce audio.
            let audio = with_shared(|sh| sh.audio_on);
            unsafe { *data.cast::<i32>() = if audio { 3 } else { 1 } };
            true
        }
        // Accepted and ignored: we take the size from each frame.
        s::RETRO_ENVIRONMENT_SET_GEOMETRY => true,
        // Everything else (core options, directories, ...) unsupported:
        // Snes9x falls back to its defaults (overscan cropped, Gaussian
        // interpolation, no hi-res blending, BIOS files from `.`).
        _ => false,
    }
}

unsafe extern "C" fn video_refresh(
    data: *const c_void,
    width: c_uint,
    height: c_uint,
    pitch: usize,
) {
    if data.is_null() {
        return; // a duplicate frame: keep the last
    }
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || w > MAX_WIDTH * 2 || h > MAX_HEIGHT * 2 {
        return;
    }
    with_shared(|sh| {
        sh.width = w;
        sh.height = h;
        sh.video.resize(w * h * 4, 0);
        for y in 0..h {
            // SAFETY: libretro: `h` rows of `w` RGB565 pixels, `pitch` bytes apart.
            let row = unsafe {
                std::slice::from_raw_parts(data.cast::<u8>().add(y * pitch).cast::<u16>(), w)
            };
            let out = &mut sh.video[y * w * 4..(y + 1) * w * 4];
            for (px, o) in row.iter().zip(out.chunks_exact_mut(4)) {
                let (r, g, b) = ((px >> 11) & 31, (px >> 5) & 63, px & 31);
                o[0] = ((r << 3) | (r >> 2)) as u8;
                o[1] = ((g << 2) | (g >> 4)) as u8;
                o[2] = ((b << 3) | (b >> 2)) as u8;
                o[3] = 0xFF;
            }
        }
    });
}

unsafe extern "C" fn audio_sample(l: i16, r: i16) {
    with_shared(|sh| {
        if sh.audio_on {
            sh.audio
                .extend([f32::from(l) / 32768.0, f32::from(r) / 32768.0]);
        }
    });
}

unsafe extern "C" fn audio_batch(data: *const i16, frames: usize) -> usize {
    with_shared(|sh| {
        if sh.audio_on && !data.is_null() {
            // SAFETY: libretro: `frames` interleaved stereo frames.
            let pcm = unsafe { std::slice::from_raw_parts(data, frames * 2) };
            sh.audio.extend(pcm.iter().map(|&v| f32::from(v) / 32768.0));
        }
    });
    frames
}

unsafe extern "C" fn input_poll() {}

unsafe extern "C" fn input_state(port: c_uint, device: c_uint, _index: c_uint, id: c_uint) -> i16 {
    if port != 0 || device != s::RETRO_DEVICE_JOYPAD || id > 15 {
        return 0;
    }
    with_shared(|sh| i16::from(sh.pad & (1 << id) != 0))
}

// ---- the core ----

/// A SNES running in Snes9x. Only one exists at a time per process.
pub struct SnesCore {
    /// Owned (from `Box::into_raw`); the callbacks reach it via [`SHARED`].
    shared: *mut Shared,
    fps: f64,
    rate: u32,
    /// The cart's battery save; `None` for a cart without SRAM.
    save: Option<SnesSave>,
    _one: MutexGuard<'static, ()>,
}

struct SnesSave {
    battery: Battery,
    settle: Settle,
    /// The SRAM as loaded, so a game that never saves stores nothing.
    initial: Vec<u8>,
}

impl SnesCore {
    /// Load a bare ROM image (no copier header: [`crate::rom`] strips it)
    /// and power on, with `battery`'s save in SRAM if the cart has any.
    /// Waits if another thread has a SNES running.
    pub fn load(rom: Vec<u8>, battery: Battery) -> Result<Self> {
        if HELD.get() {
            bail!("only one SNES game can run at a time (Snes9x is one console per process)");
        }
        let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        HELD.set(true);
        let shared = Box::into_raw(Box::new(Shared {
            video: vec![0; BASE_WIDTH * BASE_HEIGHT * 4],
            width: BASE_WIDTH,
            height: BASE_HEIGHT,
            audio: Vec::new(),
            audio_on: true,
            pad: 0,
        }));
        SHARED.store(shared, Ordering::Release);
        // SAFETY: libretro's documented order: environment first, then the
        // other callbacks, init, load. From `this` on, errors drop it,
        // which deinitializes Snes9x and releases the lock.
        unsafe {
            s::retro_set_environment(Some(environment));
            s::retro_set_video_refresh(Some(video_refresh));
            s::retro_set_audio_sample(Some(audio_sample));
            s::retro_set_audio_sample_batch(Some(audio_batch));
            s::retro_set_input_poll(Some(input_poll));
            s::retro_set_input_state(Some(input_state));
            s::retro_init();
            let mut this = SnesCore {
                shared,
                fps: 0.0,
                rate: 0,
                save: None,
                _one: one,
            };
            ensure!(!rom.is_empty(), "empty SNES ROM");
            let info = s::retro_game_info {
                path: ptr::null(),
                data: rom.as_ptr().cast(),
                size: rom.len(),
                meta: ptr::null(),
            };
            if !s::retro_load_game(&info) {
                bail!("Snes9x couldn't load the ROM (not a SNES ROM, or an unsupported cart)");
            }
            drop(rom); // Snes9x copied it
            let mut av = s::retro_system_av_info::default();
            s::retro_get_system_av_info(&mut av);
            this.fps = av.timing.fps;
            this.rate = av.timing.sample_rate.round() as u32;
            ensure!(this.fps > 0.0 && this.rate > 0, "Snes9x reported no timing");

            if let Some(sram) = this.sram() {
                if let Some(d) = battery.stored() {
                    // A save of another size is copied as far as it fits;
                    // the next write fixes the size.
                    let n = d.len().min(sram.len());
                    sram[..n].copy_from_slice(&d[..n]);
                }
                let sram = this.sram().unwrap();
                this.save = Some(SnesSave {
                    settle: Settle::new(sram),
                    initial: sram.to_vec(),
                    battery,
                });
            }
            Ok(this)
        }
    }

    /// The cartridge SRAM, if the cart has any.
    fn sram(&mut self) -> Option<&mut [u8]> {
        // SAFETY: Snes9x's SRAM buffer, valid while the game is loaded;
        // borrowed through `&mut self`, and not touched by the callbacks.
        unsafe {
            let n = s::retro_get_memory_size(s::RETRO_MEMORY_SAVE_RAM);
            let p = s::retro_get_memory_data(s::RETRO_MEMORY_SAVE_RAM).cast::<u8>();
            (n > 0 && !p.is_null()).then(|| std::slice::from_raw_parts_mut(p, n))
        }
    }

    fn shared(&self) -> &Shared {
        // SAFETY: owned by us; the callbacks only run inside our `retro_*`
        // calls, never while this borrow is alive.
        unsafe { &*self.shared }
    }

    fn shared_mut(&mut self) -> &mut Shared {
        // SAFETY: as in `shared`.
        unsafe { &mut *self.shared }
    }

    fn video_frame(&self) -> Frame<'_> {
        let sh = self.shared();
        Frame::packed(&sh.video, sh.width, sh.height).expect("SNES frame size")
    }

    /// Persist SRAM once it has settled; with `now`, if it differs from
    /// what was stored or loaded.
    fn persist(&mut self, now: bool) {
        let Some(mut save) = self.save.take() else {
            return;
        };
        if let Some(sram) = self.sram() {
            if now {
                if save.battery.exists() || sram != save.initial.as_slice() {
                    save.battery.persist(sram);
                }
            } else if save.settle.tick(sram) {
                save.battery.persist(sram);
            }
        }
        self.save = Some(save);
    }
}

/// Hooks for the in-crate tests.
#[cfg(test)]
impl SnesCore {
    pub fn save_writes(&self) -> u64 {
        self.save.as_ref().map_or(0, |s| s.battery.writes())
    }
}

impl Core for SnesCore {
    type Button = SnesButton;

    fn video(&self) -> VideoSpec {
        VideoSpec {
            // Snes9x already crops overscan, so the whole frame is shown,
            // at whatever size it comes. A rect as big as the largest frame
            // makes `VideoSpec::crop` keep each one whole.
            visible: Rect {
                x: 0,
                y: 0,
                w: MAX_WIDTH,
                h: MAX_HEIGHT,
            },
            frame_rate: self.fps,
        }
    }

    /// Snes9x always mixes at its native 32040 Hz stereo; the frontend
    /// resamples. Only on/off matters here.
    fn set_audio(&mut self, rate: Option<u32>) {
        let sh = self.shared_mut();
        sh.audio_on = rate.is_some();
        sh.audio.clear();
    }

    fn step(&mut self, pad: PadState<SnesButton>) -> Result<FrameOutput<'_>> {
        let bits = SnesButton::ALL
            .iter()
            .filter(|b| pad.contains(**b))
            .fold(0u16, |k, &b| k | 1 << retro_id(b));
        {
            let sh = self.shared_mut();
            sh.pad = bits;
            sh.audio.clear();
        }
        // SAFETY: the game is loaded; the callbacks write `Shared`, which
        // no Rust reference covers during the call.
        unsafe { s::retro_run() };
        self.persist(false);
        let rate = self.rate;
        let sh = self.shared();
        let audio = if sh.audio_on {
            let format = AudioFormat {
                sample_rate: rate,
                channels: Channels::Stereo,
            };
            Some(Samples::new(&sh.audio, format)?)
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
        // SAFETY: the game is loaded. A soft reset keeps SRAM.
        unsafe { s::retro_reset() };
    }

    fn emulator(&self) -> String {
        format!("Snes9x {}", s::VERSION)
    }

    fn snapshot(&mut self) -> Result<Vec<u8>> {
        // SAFETY: the game is loaded; Snes9x writes at most `n` bytes.
        unsafe {
            let n = s::retro_serialize_size();
            ensure!(n > 0, "Snes9x has no state to save");
            let mut out = vec![0u8; n];
            ensure!(
                s::retro_serialize(out.as_mut_ptr().cast(), n),
                "Snes9x couldn't save the state"
            );
            Ok(out)
        }
    }

    /// Snes9x checks the format and version and reads every block into
    /// scratch buffers before applying any. It doesn't record which game a
    /// state is for: the snapshot header does.
    fn restore(&mut self, state: &[u8]) -> Result<()> {
        // SAFETY: the game is loaded; Snes9x only reads `state`.
        let ok = unsafe { s::retro_unserialize(state.as_ptr().cast(), state.len()) };
        ensure!(
            ok,
            "Snes9x refused the snapshot ({} bytes): damaged, or from a newer Snes9x",
            state.len()
        );
        self.shared_mut().audio.clear();
        Ok(())
    }

    fn save(&self) -> Option<SaveInfo> {
        let s = self.save.as_ref()?;
        let size = s.initial.len();
        Some(SaveInfo::of(
            format!("SRAM {}K", size.div_ceil(1024)),
            &s.battery,
        ))
    }
}

impl Drop for SnesCore {
    fn drop(&mut self) {
        self.persist(true);
        // SAFETY: unload (a no-op in Snes9x) and deinit free Snes9x's
        // buffers; no callback runs after that, so `Shared` can go. The
        // lock is released after this, when `_one` drops.
        unsafe {
            s::retro_unload_game();
            s::retro_deinit();
        }
        SHARED.store(ptr::null_mut(), Ordering::Release);
        // SAFETY: from `Box::into_raw` in `load`, freed once.
        drop(unsafe { Box::from_raw(self.shared) });
        HELD.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cores::status_line;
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

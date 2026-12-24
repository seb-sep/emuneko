//! A generic libretro frontend: [`LibretroFrontend<K>`] implements [`Core`]
//! for any statically linked libretro core `K` (see [`LibretroCore`]), so
//! each console's module only says what is specific to its core: its
//! buttons, pixel format, options and save label. Nothing outside this
//! module and those modules mentions libretro.
//!
//! libretro is a callback API: `retro_run` emulates a frame and calls back
//! with its video, audio and an input query, and the "environment" callback
//! answers the core's questions about the frontend. The callbacks carry no
//! context pointer, and a core keeps its state in C globals, so there is
//! one game per core per process. Each core has its own [`Slot`]: loading
//! takes its lock (waiting for another thread's game to drop; a second one
//! on the same thread is an error), and the callbacks, which are generic
//! over the core so that every core gets its own copies, find the live
//! game's buffers through the slot.
//!
//! Video: the core's frame is converted to RGBA8 as it arrives (RGB565,
//! XRGB8888 and 0RGB1555); its size may change from frame to frame.
//! Audio: 16-bit stereo at the rate the core reports, as f32; the
//! frontend resamples. Input: player 1's joypad. Core options: answered
//! from [`LibretroCore::OPTIONS`].
//!
//! Battery saves: the core's `RETRO_MEMORY_SAVE_RAM`, the same raw bytes
//! other emulators use. A core doesn't say when a game has finished
//! writing it, so like the NES core we persist once it has stopped changing
//! ([`Settle`]), and on drop.

use std::ffi::{CStr, CString, c_uint};
use std::marker::PhantomData;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::thread::{self, ThreadId};

use anyhow::{Result, bail, ensure};
use libretro_sys as r;

use crate::cores::{
    AudioFormat, Channels, Core, Discs, Frame, FrameOutput, Rect, Samples, VideoSpec,
};
use crate::named::Named;
use crate::pad::{PadButton, PadState};
use crate::saves::{Battery, SaveInfo, Settle};

mod env;
#[cfg(test)]
mod tests;
mod video;

/// What a libretro core's module provides.
pub trait LibretroCore: 'static {
    type Button: PadButton;
    /// The core's `library_name` ("Snes9x"); loading checks it, which
    /// catches a core bound to another core's symbols.
    const NAME: &'static str;
    /// The console, for messages ("SNES").
    const CONSOLE: &'static str;
    /// The `retro_pixel_format`s the core may use, in no order; any other
    /// is refused, and the core picks another.
    const PIXEL_FORMATS: &'static [u32];
    /// The largest frame the core sends (anything over twice that is
    /// dropped); also the size of the [`visible`](Self::visible) rect.
    const MAX_SIZE: (usize, usize);
    /// The core's options (`GET_VARIABLE` answers: key, value); a key not
    /// listed gets the core's own default.
    const OPTIONS: &'static [(&'static str, &'static str)] = &[];

    /// Look at what the core logged while loading the game, and refuse it
    /// (with a typed error the frontend can act on) for a message the core
    /// only logs, not fails on.
    fn after_load(_log: &str) -> Result<()> {
        Ok(())
    }

    fn api() -> &'static r::RetroApi;
    /// This core's own statics: `static SLOT: Slot = Slot::new();`.
    fn slot() -> &'static Slot;
    /// The libretro id (`RETRO_DEVICE_ID_JOYPAD_*`) of a button.
    fn retro_id(b: Self::Button) -> u32;
    /// The version of the core built, for [`Core::emulator`].
    fn version() -> String;
    /// What the status line calls a save of `size` bytes ("SRAM 2K").
    fn save_label(size: usize) -> String;
    /// The part of a frame normally shown. A rect as big as the largest
    /// frame makes `VideoSpec::crop` keep each frame whole, whatever its
    /// size.
    fn visible() -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: Self::MAX_SIZE.0,
            h: Self::MAX_SIZE.1,
        }
    }
}

/// Frames the tray stays open when swapping discs (half a second).
const DISC_SWAP_FRAMES: u32 = 30;

/// What the core has logged since the last call.
fn take_log(api: &r::RetroApi) -> String {
    let mut buf = vec![0 as std::ffi::c_char; 4096];
    // SAFETY: `buf` is 4096 writable bytes, and the shim NUL-terminates.
    let n = unsafe { (api.take_log)(buf.as_mut_ptr(), buf.len()) };
    let bytes: Vec<u8> = buf[..n.min(buf.len() - 1)]
        .iter()
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// One core's process-wide state: the lock that allows one live game, and
/// the live game's callback state.
pub struct Slot {
    lock: Mutex<()>,
    /// The live game's [`Shared`], or null. Only dereferenced inside
    /// `retro_*` calls made by that game (on its thread, under `lock`).
    shared: AtomicPtr<Shared>,
    /// The thread holding `lock`, so a second load there errors instead of
    /// deadlocking.
    owner: Mutex<Option<ThreadId>>,
}

impl Slot {
    pub const fn new() -> Self {
        Slot {
            lock: Mutex::new(()),
            shared: AtomicPtr::new(ptr::null_mut()),
            owner: Mutex::new(None),
        }
    }

    fn owner(&self) -> MutexGuard<'_, Option<ThreadId>> {
        self.owner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take the lock, waiting for another thread's game.
    fn acquire(&'static self, console: &str, name: &str) -> Result<Held> {
        if *self.owner() == Some(thread::current().id()) {
            bail!("only one {console} game can run at a time ({name} is one console per process)");
        }
        let guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        *self.owner() = Some(thread::current().id());
        Ok(Held {
            slot: self,
            _guard: guard,
        })
    }
}

/// The slot's lock, held.
struct Held {
    slot: &'static Slot,
    _guard: MutexGuard<'static, ()>,
}

impl Drop for Held {
    fn drop(&mut self) {
        *self.slot.owner() = None;
        // The lock is released after this, when `_guard` drops.
    }
}

/// What the callbacks read and write.
struct Shared {
    /// The latest frame, RGBA8, `width * height` packed.
    video: Vec<u8>,
    width: usize,
    height: usize,
    /// The `retro_pixel_format` the core chose (0RGB1555 until it does).
    format: u32,
    /// This frame's samples, interleaved stereo f32.
    audio: Vec<f32>,
    audio_on: bool,
    /// Held buttons, bit `RETRO_DEVICE_ID_JOYPAD_*`.
    pad: u16,
    fps: f64,
    rate: u32,
    /// `GET_VARIABLE` answers, NUL-terminated for the core.
    options: Vec<(CString, CString)>,
    system_dir: Option<CString>,
    save_dir: Option<CString>,
    /// `RETRO_SERIALIZATION_QUIRK_*` bits the core reported.
    quirks: u32,
    disk: Option<r::retro_disk_control_callback>,
    /// `EMUNEKO_RETRO_LOG`: log unhandled environment commands.
    log: bool,
    unhandled: Vec<u32>,
}

impl Shared {
    fn new<K: LibretroCore>(opts: &LoadOptions) -> Result<Self> {
        let cstr = |p: &Option<PathBuf>| -> Result<Option<CString>> {
            p.as_ref()
                .map(|p| {
                    CString::new(p.to_string_lossy().into_owned())
                        .map_err(|_| anyhow::anyhow!("{}: a NUL in the path", p.display()))
                })
                .transpose()
        };
        let options = K::OPTIONS
            .iter()
            .map(|(k, v)| Ok((CString::new(*k)?, CString::new(*v)?)))
            .collect::<Result<_>>()?;
        Ok(Shared {
            video: Vec::new(),
            width: 0,
            height: 0,
            format: r::retro_pixel_format_RETRO_PIXEL_FORMAT_0RGB1555,
            audio: Vec::new(),
            audio_on: true,
            pad: 0,
            fps: 0.0,
            rate: 0,
            options,
            system_dir: cstr(&opts.system_dir)?,
            save_dir: cstr(&opts.save_dir)?,
            quirks: 0,
            disk: None,
            log: std::env::var_os("EMUNEKO_RETRO_LOG").is_some(),
            unhandled: Vec::new(),
        })
    }
}

/// The game to load: bytes in memory, or a file the core opens itself
/// (the core's `need_fullpath`).
pub enum Content {
    Bytes(Vec<u8>),
    Path(PathBuf),
}

/// Directories the core may use (`GET_SYSTEM_DIRECTORY` for its BIOS files,
/// `GET_SAVE_DIRECTORY`); a core asking for one that is `None` is told
/// there isn't one.
#[derive(Default)]
pub struct LoadOptions {
    pub system_dir: Option<PathBuf>,
    pub save_dir: Option<PathBuf>,
}

/// A game running in libretro core `K`. Only one exists per core per
/// process.
pub struct LibretroFrontend<K: LibretroCore> {
    /// Owned (from `Box::into_raw`); the callbacks reach it via the slot.
    shared: *mut Shared,
    /// The game's battery save; `None` for a game without save memory.
    save: Option<LibSave>,
    /// Frames emulated.
    frames: u64,
    /// A disc swap in progress: the disc to put in, and the frames before
    /// the tray closes on it.
    swap: Option<(usize, u32)>,
    /// Released last, after the core is gone.
    _held: Held,
    _core: PhantomData<K>,
}

struct LibSave {
    battery: Battery,
    settle: Settle,
    /// The memory as loaded, so a game that never saves stores nothing.
    initial: Vec<u8>,
}

impl<K: LibretroCore> LibretroFrontend<K> {
    /// Load `content` and power on, with `battery`'s save in the core's
    /// save memory if the game has any. Waits if another thread has this
    /// core running.
    pub fn load_content(content: Content, battery: Battery, opts: LoadOptions) -> Result<Self> {
        let api = K::api();
        let slot = K::slot();
        let shared = Box::new(Shared::new::<K>(&opts)?);
        let path = match &content {
            Content::Path(p) => Some(CString::new(p.to_string_lossy().into_owned())?),
            Content::Bytes(_) => None,
        };
        let held = slot.acquire(K::CONSOLE, K::NAME)?;
        let shared = Box::into_raw(shared);
        slot.shared.store(shared, Ordering::Release);
        // SAFETY: libretro's documented order: environment first, then the
        // other callbacks, init, load. From `this` on, errors drop it,
        // which deinitializes the core and releases the lock.
        unsafe {
            (api.set_environment)(Some(env::environment::<K>));
            (api.set_video_refresh)(Some(env::video_refresh::<K>));
            (api.set_audio_sample)(Some(env::audio_sample::<K>));
            (api.set_audio_sample_batch)(Some(env::audio_batch::<K>));
            (api.set_input_poll)(Some(env::input_poll));
            (api.set_input_state)(Some(env::input_state::<K>));
            (api.init)();
            let mut this = LibretroFrontend {
                shared,
                save: None,
                frames: 0,
                swap: None,
                _held: held,
                _core: PhantomData,
            };

            let mut sys = r::retro_system_info::default();
            (api.get_system_info)(&mut sys);
            let name = if sys.library_name.is_null() {
                "?".into()
            } else {
                CStr::from_ptr(sys.library_name).to_string_lossy()
            };
            ensure!(
                name == K::NAME,
                "the libretro core linked as {} is {name}",
                K::NAME
            );
            let info = match &content {
                Content::Bytes(data) => {
                    ensure!(!data.is_empty(), "empty {} ROM", K::CONSOLE);
                    ensure!(
                        !sys.need_fullpath,
                        "{} needs the game as a file, not in memory",
                        K::NAME
                    );
                    r::retro_game_info {
                        path: ptr::null(),
                        data: data.as_ptr().cast(),
                        size: data.len(),
                        meta: ptr::null(),
                    }
                }
                Content::Path(p) => {
                    ensure!(
                        sys.need_fullpath,
                        "{} takes the game in memory, not as a file ({})",
                        K::NAME,
                        p.display()
                    );
                    r::retro_game_info {
                        path: path.as_ref().unwrap().as_ptr(),
                        data: ptr::null(),
                        size: 0,
                        meta: ptr::null(),
                    }
                }
            };
            take_log(api); // what init said isn't about this game
            let loaded = (api.load_game)(&info);
            let log = take_log(api);
            if loaded {
                K::after_load(&log)?;
            }
            if !loaded {
                bail!(
                    "{} couldn't load the {} game (not one, or an unsupported one)",
                    K::NAME,
                    K::CONSOLE
                );
            }
            drop(content); // the core copied it
            (api.set_controller_port_device)(0, r::RETRO_DEVICE_JOYPAD);
            let mut av = r::retro_system_av_info::default();
            (api.get_system_av_info)(&mut av);
            let sh = this.shared_mut();
            sh.fps = av.timing.fps;
            sh.rate = av.timing.sample_rate.round() as u32;
            ensure!(
                sh.fps > 0.0 && sh.rate > 0,
                "{} reported no timing",
                K::NAME
            );
            // Before the first frame: black, at the size it says it will
            // be (transparent, like a frame not yet drawn).
            let (w, h) = (
                (av.geometry.base_width as usize).clamp(1, K::MAX_SIZE.0),
                (av.geometry.base_height as usize).clamp(1, K::MAX_SIZE.1),
            );
            sh.width = w;
            sh.height = h;
            sh.video = vec![0; w * h * 4];

            if let Some(mem) = this.memory() {
                if let Some(d) = battery.stored() {
                    // A save of another size is copied as far as it fits;
                    // the next write fixes the size.
                    let n = d.len().min(mem.len());
                    mem[..n].copy_from_slice(&d[..n]);
                }
                let mem = this.memory().unwrap();
                this.save = Some(LibSave {
                    settle: Settle::new(mem),
                    initial: mem.to_vec(),
                    battery,
                });
            }
            Ok(this)
        }
    }

    /// The game's save memory, if it has any.
    fn memory(&mut self) -> Option<&mut [u8]> {
        let api = K::api();
        // SAFETY: the core's save buffer, valid while the game is loaded;
        // borrowed through `&mut self`, and not touched by the callbacks.
        unsafe {
            let n = (api.get_memory_size)(r::RETRO_MEMORY_SAVE_RAM);
            let p = (api.get_memory_data)(r::RETRO_MEMORY_SAVE_RAM).cast::<u8>();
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
        Frame::packed(&sh.video, sh.width, sh.height).expect("libretro frame size")
    }

    /// Persist the save memory once it has settled; with `now`, if it
    /// differs from what was stored or loaded.
    fn persist(&mut self, now: bool) {
        let Some(mut save) = self.save.take() else {
            return;
        };
        if let Some(mem) = self.memory() {
            if now {
                if save.battery.exists() || mem != save.initial.as_slice() {
                    save.battery.persist(mem);
                }
            } else if save.settle.tick(mem) {
                save.battery.persist(mem);
            }
        }
        self.save = Some(save);
    }

    /// How many discs the game has (0 if the core has no disc control).
    fn disc_count(&self) -> usize {
        let Some(d) = self.shared().disk else {
            return 0;
        };
        // SAFETY: the core's own callback, while the game is loaded.
        d.get_num_images.map_or(0, |f| unsafe { f() } as usize)
    }

    /// The disc the core says is selected.
    fn core_disc(&self) -> usize {
        let Some(d) = self.shared().disk else {
            return 0;
        };
        // SAFETY: as in `disc_count`.
        d.get_image_index.map_or(0, |f| unsafe { f() } as usize)
    }

    /// Open or close the tray; whether the core agreed.
    fn tray(&mut self, open: bool) -> Result<()> {
        let eject = self.shared().disk.and_then(|d| d.set_eject_state);
        let Some(eject) = eject else {
            bail!("{} can't change discs", K::NAME);
        };
        // SAFETY: the core's own callback, while the game is loaded.
        ensure!(
            unsafe { eject(open) },
            "{} wouldn't {} the disc tray",
            K::NAME,
            if open { "open" } else { "close" }
        );
        Ok(())
    }

    /// Put disc `i` in and close the tray (the end of a swap).
    fn finish_swap(&mut self, i: usize) -> Result<()> {
        let set = self.shared().disk.and_then(|d| d.set_image_index);
        let Some(set) = set else {
            bail!("{} can't change discs", K::NAME);
        };
        // SAFETY: as in `tray`.
        let ok = unsafe { set(i as c_uint) };
        self.tray(false)?;
        ensure!(ok, "{} wouldn't switch to disc {}", K::NAME, i + 1);
        Ok(())
    }
}

/// Hooks for the in-crate tests.
#[cfg(test)]
impl<K: LibretroCore> LibretroFrontend<K> {
    pub fn save_writes(&self) -> u64 {
        self.save.as_ref().map_or(0, |s| s.battery.writes())
    }
}

impl<K: LibretroCore> Core for LibretroFrontend<K> {
    type Button = K::Button;

    fn video(&self) -> VideoSpec {
        VideoSpec {
            visible: K::visible(),
            frame_rate: self.shared().fps,
            square_pixels: false,
        }
    }

    /// The core mixes at its own rate; the frontend resamples. Only
    /// on/off matters here.
    fn set_audio(&mut self, rate: Option<u32>) {
        let sh = self.shared_mut();
        sh.audio_on = rate.is_some();
        sh.audio.clear();
    }

    fn step(&mut self, pad: PadState<K::Button>) -> Result<FrameOutput<'_>> {
        let bits = K::Button::ALL
            .iter()
            .filter(|b| pad.contains(**b))
            .fold(0u16, |k, &b| k | 1 << K::retro_id(b));
        {
            let sh = self.shared_mut();
            sh.pad = bits;
            sh.audio.clear();
        }
        // SAFETY: the game is loaded; the callbacks write `Shared`, which
        // no Rust reference covers during the call.
        unsafe { (K::api().run)() };
        self.frames += 1;
        if let Some((i, left)) = self.swap {
            if left > 1 {
                self.swap = Some((i, left - 1));
            } else {
                self.swap = None;
                // The tray is already open; a failure here leaves the game
                // as it is, with the old disc.
                if self.finish_swap(i).is_err() {
                    let _ = self.tray(false);
                }
            }
        }
        self.persist(false);
        let sh = self.shared();
        let audio = if sh.audio_on {
            let format = AudioFormat {
                sample_rate: sh.rate,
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
        // SAFETY: the game is loaded. A soft reset keeps save memory.
        unsafe { (K::api().reset)() };
    }

    fn emulator(&self) -> String {
        format!("{} {}", K::NAME, K::version())
    }

    fn snapshot(&mut self) -> Result<Vec<u8>> {
        let api = K::api();
        // SAFETY: the game is loaded; the core writes at most `n` bytes.
        unsafe {
            let n = (api.serialize_size)();
            ensure!(n > 0, "{} has no state to save", K::NAME);
            let mut out = vec![0u8; n];
            if !(api.serialize)(out.as_mut_ptr().cast(), n) {
                // Some cores can't save until they have run a while.
                ensure!(
                    self.shared().quirks & r::RETRO_SERIALIZATION_QUIRK_MUST_INITIALIZE == 0
                        || self.frames >= 10,
                    "{} can't save a state yet; it has to run a few frames first",
                    K::NAME
                );
                bail!("{} couldn't save the state", K::NAME);
            }
            Ok(out)
        }
    }

    /// The core checks the format and version before applying anything. It
    /// doesn't record which game a state is for: the snapshot header does.
    fn restore(&mut self, state: &[u8]) -> Result<()> {
        // SAFETY: the game is loaded; the core only reads `state`.
        let ok = unsafe { (K::api().unserialize)(state.as_ptr().cast(), state.len()) };
        ensure!(
            ok,
            "{} refused the snapshot ({} bytes): damaged, or from a newer {}",
            K::NAME,
            state.len(),
            K::NAME
        );
        self.shared_mut().audio.clear();
        // The state has its own tray and disc.
        self.swap = None;
        Ok(())
    }

    fn discs(&self) -> Option<Discs> {
        let count = self.disc_count();
        (count > 1).then(|| Discs {
            count,
            current: self.swap.map_or_else(|| self.core_disc(), |(i, _)| i),
        })
    }

    fn set_disc(&mut self, i: usize) -> Result<()> {
        let count = self.disc_count();
        ensure!(count > 0, "{} has no disc control", K::NAME);
        ensure!(i < count, "no disc {} (the game has {count})", i + 1);
        if self.swap.is_none() {
            self.tray(true)?;
        }
        self.swap = Some((i, DISC_SWAP_FRAMES));
        Ok(())
    }

    fn status(&self) -> Option<String> {
        let d = self.discs()?;
        Some(format!("disc {}/{}", d.current + 1, d.count))
    }

    fn save(&self) -> Option<SaveInfo> {
        let s = self.save.as_ref()?;
        Some(SaveInfo::of(K::save_label(s.initial.len()), &s.battery))
    }
}

impl<K: LibretroCore> Drop for LibretroFrontend<K> {
    fn drop(&mut self) {
        self.persist(true);
        let api = K::api();
        // SAFETY: unload and deinit free the core's buffers; no callback
        // runs after that, so `Shared` can go. The lock is released after
        // this, when `_held` drops.
        unsafe {
            (api.unload_game)();
            (api.deinit)();
        }
        K::slot().shared.store(ptr::null_mut(), Ordering::Release);
        // SAFETY: from `Box::into_raw` in `load_content`, freed once.
        drop(unsafe { Box::from_raw(self.shared) });
    }
}

//! The callbacks a libretro core calls, generic over the core so that each
//! gets its own copies (a plain `extern "C" fn` has no context pointer;
//! the core's [`Slot`](super::Slot) finds the live game's state instead).

use std::ffi::{CStr, c_char, c_uint, c_void};
use std::ptr;
use std::sync::atomic::Ordering;

use libretro_sys as r;

use super::{LibretroCore, Shared, video};

/// The command number without libretro's EXPERIMENTAL and PRIVATE flags.
const FLAGS: u32 = r::RETRO_ENVIRONMENT_EXPERIMENTAL | r::RETRO_ENVIRONMENT_PRIVATE;
const GET_AUDIO_VIDEO_ENABLE: u32 = r::RETRO_ENVIRONMENT_GET_AUDIO_VIDEO_ENABLE & !FLAGS;
const GET_INPUT_BITMASKS: u32 = r::RETRO_ENVIRONMENT_GET_INPUT_BITMASKS & !FLAGS;
const GET_DISK_CONTROL_INTERFACE_VERSION: u32 =
    r::RETRO_ENVIRONMENT_GET_DISK_CONTROL_INTERFACE_VERSION & !FLAGS;
const SET_DISK_CONTROL_EXT_INTERFACE: u32 =
    r::RETRO_ENVIRONMENT_SET_DISK_CONTROL_EXT_INTERFACE & !FLAGS;
const SET_CORE_OPTIONS_V2: u32 = r::RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2 & !FLAGS;
const SET_CORE_OPTIONS_V2_INTL: u32 = r::RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2_INTL & !FLAGS;
const SET_CORE_OPTIONS_UPDATE_DISPLAY_CALLBACK: u32 =
    r::RETRO_ENVIRONMENT_SET_CORE_OPTIONS_UPDATE_DISPLAY_CALLBACK & !FLAGS;

/// Run `f` on the live game's state; the default if there is none.
fn with_shared<K: LibretroCore, R: Default>(f: impl FnOnce(&mut Shared) -> R) -> R {
    let p = K::slot().shared.load(Ordering::Acquire);
    if p.is_null() {
        return R::default();
    }
    // SAFETY: non-null only while its game lives, and callbacks only run
    // inside that game's `retro_*` calls, while no reference to it is held.
    f(unsafe { &mut *p })
}

pub(super) unsafe extern "C" fn environment<K: LibretroCore>(
    cmd: c_uint,
    data: *mut c_void,
) -> bool {
    // SAFETY (all arms): libretro defines `data`'s type for each command.
    match cmd & !FLAGS {
        r::RETRO_ENVIRONMENT_SET_PIXEL_FORMAT => {
            let fmt = unsafe { *data.cast::<u32>() };
            let ok = K::PIXEL_FORMATS.contains(&fmt);
            if ok {
                with_shared::<K, ()>(|sh| sh.format = fmt);
            }
            ok
        }
        // A null frame means "the same as last".
        r::RETRO_ENVIRONMENT_GET_CAN_DUPE => {
            unsafe { *data.cast::<bool>() = true };
            true
        }
        r::RETRO_ENVIRONMENT_GET_LOG_INTERFACE => {
            let cb = unsafe { &mut *data.cast::<r::retro_log_callback>() };
            cb.log = Some(K::api().log);
            true
        }
        GET_AUDIO_VIDEO_ENABLE => {
            // Bit 0: render video, bit 1: produce audio.
            let audio = with_shared::<K, _>(|sh| sh.audio_on);
            unsafe { *data.cast::<i32>() = if audio { 3 } else { 1 } };
            true
        }
        // The size comes from each frame.
        r::RETRO_ENVIRONMENT_SET_GEOMETRY => true,
        r::RETRO_ENVIRONMENT_SET_SYSTEM_AV_INFO => {
            let av = unsafe { &*data.cast::<r::retro_system_av_info>() };
            if av.timing.fps > 0.0 && av.timing.sample_rate > 0.0 {
                with_shared::<K, ()>(|sh| {
                    sh.fps = av.timing.fps;
                    sh.rate = av.timing.sample_rate.round() as u32;
                });
            }
            true
        }
        // Player 1's whole pad in one query (a null `data` just asks).
        GET_INPUT_BITMASKS => true,
        r::RETRO_ENVIRONMENT_GET_VARIABLE => {
            let var = unsafe { &mut *data.cast::<r::retro_variable>() };
            var.value = ptr::null();
            if var.key.is_null() {
                return false;
            }
            let key = unsafe { CStr::from_ptr(var.key) };
            with_shared::<K, _>(|sh| {
                let hit = sh.options.iter().find(|(k, _)| k.as_c_str() == key);
                // The CString lives as long as the game does.
                var.value = hit.map_or(ptr::null(), |(_, v)| v.as_ptr());
                hit.is_some()
            })
        }
        r::RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE => {
            unsafe { *data.cast::<bool>() = false };
            true
        }
        // Cores fall back to the plain variables API when this says no.
        r::RETRO_ENVIRONMENT_GET_CORE_OPTIONS_VERSION => false,
        // Accepted and ignored: the options are ours.
        r::RETRO_ENVIRONMENT_SET_VARIABLES
        | r::RETRO_ENVIRONMENT_SET_CORE_OPTIONS
        | r::RETRO_ENVIRONMENT_SET_CORE_OPTIONS_INTL
        | r::RETRO_ENVIRONMENT_SET_CORE_OPTIONS_DISPLAY
        | SET_CORE_OPTIONS_V2
        | SET_CORE_OPTIONS_V2_INTL
        | SET_CORE_OPTIONS_UPDATE_DISPLAY_CALLBACK
        | r::RETRO_ENVIRONMENT_SET_INPUT_DESCRIPTORS
        | r::RETRO_ENVIRONMENT_SET_CONTROLLER_INFO
        | r::RETRO_ENVIRONMENT_SET_SUBSYSTEM_INFO
        | r::RETRO_ENVIRONMENT_SET_PERFORMANCE_LEVEL
        | r::RETRO_ENVIRONMENT_SET_SUPPORT_NO_GAME => true,
        r::RETRO_ENVIRONMENT_GET_SYSTEM_DIRECTORY => dir::<K>(data, |sh| &sh.system_dir),
        r::RETRO_ENVIRONMENT_GET_SAVE_DIRECTORY => dir::<K>(data, |sh| &sh.save_dir),
        r::RETRO_ENVIRONMENT_SET_SERIALIZATION_QUIRKS => {
            let quirks = unsafe { &mut *data.cast::<u64>() };
            // We call `retro_serialize_size` before every snapshot, and
            // restore takes any length, so a state of varying size is fine.
            *quirks |= u64::from(r::RETRO_SERIALIZATION_QUIRK_FRONT_VARIABLE_SIZE);
            let q = *quirks as u32;
            with_shared::<K, ()>(|sh| sh.quirks = q);
            true
        }
        r::RETRO_ENVIRONMENT_SET_DISK_CONTROL_INTERFACE => {
            let d = unsafe { *data.cast::<r::retro_disk_control_callback>() };
            with_shared::<K, ()>(|sh| sh.disk = Some(d));
            true
        }
        SET_DISK_CONTROL_EXT_INTERFACE => {
            // The extended struct starts with the plain one's callbacks.
            let e = unsafe { *data.cast::<r::retro_disk_control_ext_callback>() };
            let d = r::retro_disk_control_callback {
                set_eject_state: e.set_eject_state,
                get_eject_state: e.get_eject_state,
                get_image_index: e.get_image_index,
                set_image_index: e.set_image_index,
                get_num_images: e.get_num_images,
                replace_image_index: e.replace_image_index,
                add_image_index: e.add_image_index,
            };
            with_shared::<K, ()>(|sh| sh.disk = Some(d));
            true
        }
        GET_DISK_CONTROL_INTERFACE_VERSION => {
            unsafe { *data.cast::<c_uint>() = 1 };
            true
        }
        // Everything else (hardware rendering, rumble, LEDs, messages,
        // perf counters, memory maps, ...) is declined: the core falls back
        // to its software path. Each is logged once, if logging is on.
        other => {
            with_shared::<K, ()>(|sh| {
                if sh.log && !sh.unhandled.contains(&other) {
                    sh.unhandled.push(other);
                    eprintln!("[{}] unhandled environment command {other}", K::NAME);
                }
            });
            false
        }
    }
}

/// Answer a directory query: a `const char **`.
fn dir<K: LibretroCore>(
    data: *mut c_void,
    pick: impl FnOnce(&Shared) -> &Option<std::ffi::CString>,
) -> bool {
    with_shared::<K, _>(|sh| match pick(sh) {
        Some(d) => {
            // SAFETY: libretro: `data` is a `const char **`; the CString
            // lives as long as the game does.
            unsafe { *data.cast::<*const c_char>() = d.as_ptr() };
            true
        }
        None => false,
    })
}

pub(super) unsafe extern "C" fn video_refresh<K: LibretroCore>(
    data: *const c_void,
    width: c_uint,
    height: c_uint,
    pitch: usize,
) {
    if data.is_null() {
        return; // a duplicate frame: keep the last
    }
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || w > K::MAX_SIZE.0 * 2 || h > K::MAX_SIZE.1 * 2 {
        return;
    }
    with_shared::<K, ()>(|sh| {
        let Some(bpp) = video::bytes_per_pixel(sh.format) else {
            return;
        };
        if pitch < w * bpp {
            return;
        }
        // SAFETY: libretro: `h` rows of `w` pixels, `pitch` bytes apart
        // (the last row needs no padding).
        let src =
            unsafe { std::slice::from_raw_parts(data.cast::<u8>(), (h - 1) * pitch + w * bpp) };
        if video::convert(sh.format, src, w, h, pitch, &mut sh.video) {
            sh.width = w;
            sh.height = h;
        }
    });
}

pub(super) unsafe extern "C" fn audio_sample<K: LibretroCore>(l: i16, r: i16) {
    with_shared::<K, ()>(|sh| {
        if sh.audio_on {
            sh.audio
                .extend([f32::from(l) / 32768.0, f32::from(r) / 32768.0]);
        }
    });
}

pub(super) unsafe extern "C" fn audio_batch<K: LibretroCore>(
    data: *const i16,
    frames: usize,
) -> usize {
    with_shared::<K, ()>(|sh| {
        if sh.audio_on && !data.is_null() {
            // SAFETY: libretro: `frames` interleaved stereo frames.
            let pcm = unsafe { std::slice::from_raw_parts(data, frames * 2) };
            sh.audio.extend(pcm.iter().map(|&v| f32::from(v) / 32768.0));
        }
    });
    frames
}

pub(super) unsafe extern "C" fn input_poll() {}

pub(super) unsafe extern "C" fn input_state<K: LibretroCore>(
    port: c_uint,
    device: c_uint,
    _index: c_uint,
    id: c_uint,
) -> i16 {
    if port != 0 || device != r::RETRO_DEVICE_JOYPAD {
        return 0;
    }
    with_shared::<K, _>(|sh| match id {
        r::RETRO_DEVICE_ID_JOYPAD_MASK => sh.pad as i16,
        0..=15 => i16::from(sh.pad & (1 << id) != 0),
        _ => 0,
    })
}

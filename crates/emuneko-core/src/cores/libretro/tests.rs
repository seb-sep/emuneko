//! The generic frontend against `libretro-fake`'s cores: three copies of
//! one tiny core, each with its own prefix, name and pixel format.

use libretro_fake::{Debug, rgb565, rgb1555, text, xrgb};
use libretro_sys as r;

use super::*;
use crate::cores::snes::SnesButton;
use crate::cores::status_line;
use crate::saves::{MemStore, SETTLE_FRAMES};

macro_rules! fake {
    ($ty:ident, $slot:ident, $api:expr, $name:literal, $format:expr) => {
        struct $ty;
        static $slot: Slot = Slot::new();
        impl LibretroCore for $ty {
            type Button = SnesButton;
            const NAME: &'static str = $name;
            const CONSOLE: &'static str = "fake";
            const PIXEL_FORMATS: &'static [u32] = &[$format];
            const MAX_SIZE: (usize, usize) = (8, 4);
            const OPTIONS: &'static [(&'static str, &'static str)] =
                &[("fake_option", "two"), ("other_option", "x")];
            fn api() -> &'static r::RetroApi {
                &$api
            }
            fn slot() -> &'static Slot {
                &$slot
            }
            fn retro_id(b: SnesButton) -> u32 {
                match b {
                    SnesButton::Up => r::RETRO_DEVICE_ID_JOYPAD_UP,
                    SnesButton::Down => r::RETRO_DEVICE_ID_JOYPAD_DOWN,
                    SnesButton::A => r::RETRO_DEVICE_ID_JOYPAD_A,
                    SnesButton::Start => r::RETRO_DEVICE_ID_JOYPAD_START,
                    _ => r::RETRO_DEVICE_ID_JOYPAD_SELECT,
                }
            }
            fn version() -> String {
                "0.1".into()
            }
            fn save_label(size: usize) -> String {
                format!("fake {size}")
            }
        }
    };
}

fake!(
    Xrgb,
    XRGB_SLOT,
    xrgb::API,
    "Fake XRGB",
    r::retro_pixel_format_RETRO_PIXEL_FORMAT_XRGB8888
);
fake!(
    Rgb565,
    RGB565_SLOT,
    rgb565::API,
    "Fake 565",
    r::retro_pixel_format_RETRO_PIXEL_FORMAT_RGB565
);
fake!(
    Rgb1555,
    RGB1555_SLOT,
    rgb1555::API,
    "Fake 1555",
    r::retro_pixel_format_RETRO_PIXEL_FORMAT_0RGB1555
);

/// Claims to be another core than the one linked.
struct Wrong;
impl LibretroCore for Wrong {
    type Button = SnesButton;
    const NAME: &'static str = "Not Fake";
    const CONSOLE: &'static str = "fake";
    const PIXEL_FORMATS: &'static [u32] = &[r::retro_pixel_format_RETRO_PIXEL_FORMAT_XRGB8888];
    const MAX_SIZE: (usize, usize) = (8, 4);
    fn api() -> &'static r::RetroApi {
        &xrgb::API
    }
    fn slot() -> &'static Slot {
        &XRGB_SLOT
    }
    fn retro_id(_: SnesButton) -> u32 {
        0
    }
    fn version() -> String {
        String::new()
    }
    fn save_label(_: usize) -> String {
        String::new()
    }
}

fn load<K: LibretroCore>(store: &MemStore) -> LibretroFrontend<K> {
    load_with(store, LoadOptions::default())
}

fn load_with<K: LibretroCore>(store: &MemStore, opts: LoadOptions) -> LibretroFrontend<K> {
    let battery = Battery::open(store.clone()).unwrap();
    LibretroFrontend::load_content(Content::Bytes(vec![1, 2, 3]), battery, opts).unwrap()
}

fn frames<K: LibretroCore>(core: &mut LibretroFrontend<K>, n: u32) {
    for _ in 0..n {
        core.step(PadState::default()).unwrap();
    }
}

/// What the fake core learned (the frontend's thread holds the lock).
fn dbg<K: LibretroCore>(_: &LibretroFrontend<K>) -> Debug {
    // SAFETY: a fake core with a game loaded, on this thread.
    unsafe { Debug::read(K::api()) }
}

fn widen5(v: u32) -> u8 {
    ((v << 3) | (v >> 2)) as u8
}

/// What pixel `i` (not 0) of the fake frame should convert to.
fn expected(i: u32, format: u32) -> [u8; 4] {
    let (r, g, b) = (30 * i, 255 - 30 * i, 10 * i);
    match format {
        r::retro_pixel_format_RETRO_PIXEL_FORMAT_XRGB8888 => [r as u8, g as u8, b as u8, 255],
        r::retro_pixel_format_RETRO_PIXEL_FORMAT_RGB565 => {
            let g6 = g >> 2;
            [
                widen5(r >> 3),
                ((g6 << 2) | (g6 >> 4)) as u8,
                widen5(b >> 3),
                255,
            ]
        }
        _ => [widen5(r >> 3), widen5(g >> 3), widen5(b >> 3), 255],
    }
}

fn check_pixels<K: LibretroCore>(format: u32) {
    let store = MemStore::default();
    let mut core = load::<K>(&store);
    let f = core.step(PadState::default()).unwrap().video;
    assert_eq!((f.width(), f.height()), (4, 2));
    for i in 1..8u32 {
        let (x, y) = ((i % 4) as usize, (i / 4) as usize);
        let px = &f.row(y)[x * 4..x * 4 + 4];
        assert_eq!(px, expected(i, format), "pixel {i}");
    }
}

#[test]
fn every_pixel_format_converts_through_the_pitch() {
    check_pixels::<Xrgb>(r::retro_pixel_format_RETRO_PIXEL_FORMAT_XRGB8888);
    check_pixels::<Rgb565>(r::retro_pixel_format_RETRO_PIXEL_FORMAT_RGB565);
    check_pixels::<Rgb1555>(r::retro_pixel_format_RETRO_PIXEL_FORMAT_0RGB1555);
}

#[test]
fn the_core_names_match_and_a_mismatch_is_refused() {
    let store = MemStore::default();
    let battery = Battery::open(store.clone()).unwrap();
    let e = LibretroFrontend::<Wrong>::load_content(
        Content::Bytes(vec![1]),
        battery,
        LoadOptions::default(),
    );
    let e = format!("{:#}", e.err().unwrap());
    assert!(e.contains("Not Fake") && e.contains("Fake XRGB"), "{e}");
    // ... and the lock was released.
    let mut core = load::<Xrgb>(&store);
    frames(&mut core, 1);
    assert_eq!(core.emulator(), "Fake XRGB 0.1");
}

#[test]
fn input_goes_through_the_bitmask_and_per_button() {
    let store = MemStore::default();
    let mut core = load::<Xrgb>(&store);
    let mut pad = PadState::default();
    for b in [SnesButton::Up, SnesButton::A, SnesButton::Start] {
        pad.insert(b);
    }
    let bits = 1u32 << r::RETRO_DEVICE_ID_JOYPAD_UP
        | 1 << r::RETRO_DEVICE_ID_JOYPAD_A
        | 1 << r::RETRO_DEVICE_ID_JOYPAD_START;
    let f = core.step(pad).unwrap().video;
    let first = [f.row(0)[0], f.row(0)[1], f.row(0)[2]];
    assert_eq!(first, [bits as u8, (bits >> 8) as u8, 0x40]);
    let d = dbg(&core);
    assert_eq!(d.bitmasks, 1, "the frontend answers the bitmask query");
    assert_eq!((d.mask, d.mask_bits), (bits, bits));
}

#[test]
fn the_core_can_change_its_timing_while_running() {
    let store = MemStore::default();
    let mut core = load::<Xrgb>(&store);
    assert_eq!(core.video().frame_rate, 60.0);
    let out = core.step(PadState::default()).unwrap();
    assert_eq!(out.audio.unwrap().format().sample_rate, 22050);
    assert_eq!(core.video().frame_rate, 30.0);
}

#[test]
fn audio_comes_from_both_callbacks_and_can_be_off() {
    let store = MemStore::default();
    let mut core = load::<Xrgb>(&store);
    let out = core.step(PadState::default()).unwrap();
    let a = out.audio.unwrap();
    let want: Vec<f32> = [100, -100, 1, 2, 3, 4, 5, 6]
        .iter()
        .map(|&v| f32::from(v as i16) / 32768.0)
        .collect();
    assert_eq!(a.interleaved(), &want[..]);
    core.set_audio(None);
    assert!(core.step(PadState::default()).unwrap().audio.is_none());
}

#[test]
fn a_null_frame_keeps_the_last_one() {
    let store = MemStore::default();
    let mut core = load::<Xrgb>(&store);
    frames(&mut core, 3);
    let before = core.frame().row(0)[..3].to_vec();
    let mut pad = PadState::default();
    pad.insert(SnesButton::Up);
    // The fake sends its fourth frame as a duplicate: the held button
    // doesn't show, and the next frame does.
    assert_eq!(dbg(&core).can_dupe, 1);
    let f = core.step(pad).unwrap().video;
    assert_eq!(f.row(0)[..3], before[..]);
    let f = core.step(pad).unwrap().video;
    assert_ne!(f.row(0)[..3], before[..]);
}

#[test]
fn options_and_directories_are_answered_and_hardware_rendering_is_not() {
    let store = MemStore::default();
    let core = load_with::<Xrgb>(
        &store,
        LoadOptions {
            system_dir: Some("/tmp/sys".into()),
            save_dir: None,
        },
    );
    let d = dbg(&core);
    assert_eq!(text(&d.option), "two");
    assert_eq!(text(&d.sysdir), "/tmp/sys");
    assert_eq!(
        text(&d.savedir),
        "",
        "no save directory: the core is told so"
    );
    assert_eq!(d.hw_render_refused, 1);
    assert_eq!(d.game_size, 3);
    drop(core);
    let core = load::<Xrgb>(&store);
    assert_eq!(text(&dbg(&core).sysdir), "", "no system directory either");
}

#[test]
fn discs_can_be_counted_and_swapped() {
    let store = MemStore::default();
    let mut core = load::<Xrgb>(&store);
    assert_eq!((core.disc_count(), core.core_disc()), (3, 0));
    assert_eq!(core.status().as_deref(), Some("disc 1/3"));
    core.set_disc(2).unwrap();
    let d = dbg(&core);
    assert_eq!((d.disc_index, d.ejected), (0, 1), "tray open, old disc");
    assert_eq!(
        core.status().as_deref(),
        Some("disc 3/3"),
        "already says where to"
    );
    for _ in 0..DISC_SWAP_FRAMES {
        core.step(PadState::default()).unwrap();
    }
    assert_eq!(core.core_disc(), 2);
    let d = dbg(&core);
    assert_eq!((d.disc_index, d.ejected), (2, 0), "tray closed again");
    assert!(core.set_disc(3).is_err());
    assert_eq!(core.core_disc(), 2);
}

#[test]
fn snapshots_wait_for_cores_that_need_to_initialize() {
    let store = MemStore::default();
    let mut core = load::<Xrgb>(&store);
    let d = dbg(&core);
    assert_ne!(d.quirks & r::RETRO_SERIALIZATION_QUIRK_MUST_INITIALIZE, 0);
    let e = core.snapshot().unwrap_err().to_string();
    assert!(e.contains("yet"), "{e}");
    frames(&mut core, 3);
    let snap = core.snapshot().unwrap();
    assert_eq!(snap.len(), 16);
    frames(&mut core, 5);
    assert_eq!(dbg(&core).frames, 8);
    core.restore(&snap).unwrap();
    assert_eq!(dbg(&core).frames, 3);
    let e = core.restore(&snap[..4]).unwrap_err().to_string();
    assert!(e.contains("refused"), "{e}");
}

#[test]
fn save_memory_is_loaded_and_written_back() {
    let store = MemStore::default();
    {
        let mut core = load::<Xrgb>(&store);
        assert_eq!(status_line(&core).as_deref(), Some("save fake 8; disc 1/3"));
        // The fake changes its save memory every frame, so it never
        // settles: it is written when the game ends.
        frames(&mut core, SETTLE_FRAMES + 3);
        assert_eq!(core.save_writes(), 0);
    }
    let n = SETTLE_FRAMES as u8 + 3;
    assert_eq!(store.data.borrow().as_ref().map(|d| d[0]), Some(n));
    let mut core = load::<Xrgb>(&store);
    frames(&mut core, 1);
    drop(core);
    assert_eq!(store.data.borrow().as_ref().map(|d| d[0]), Some(n + 1));
}

#[test]
fn different_cores_run_side_by_side_and_the_same_one_twice_is_refused() {
    let store = MemStore::default();
    let mut a = load::<Xrgb>(&store);
    let mut b = load::<Rgb565>(&MemStore::default());
    frames(&mut a, 2);
    frames(&mut b, 5);
    assert_eq!(dbg(&a).frames, 2);
    assert_eq!(dbg(&b).frames, 5);
    let battery = Battery::open(store.clone()).unwrap();
    let e = LibretroFrontend::<Xrgb>::load_content(
        Content::Bytes(vec![1]),
        battery,
        LoadOptions::default(),
    );
    assert!(format!("{:#}", e.err().unwrap()).contains("one fake game"));
}

#[test]
fn another_thread_waits_for_its_turn() {
    let first = load::<Xrgb>(&MemStore::default());
    let t = thread::spawn(|| {
        let core = load::<Xrgb>(&MemStore::default());
        dbg(&core).frames
    });
    thread::sleep(std::time::Duration::from_millis(100));
    assert!(!t.is_finished(), "waits while the first game runs");
    drop(first);
    assert_eq!(t.join().unwrap(), 0);
}

#[test]
fn files_and_bytes_must_match_what_the_core_wants() {
    let store = MemStore::default();
    let battery = Battery::open(store.clone()).unwrap();
    let e = LibretroFrontend::<Xrgb>::load_content(
        Content::Path("/tmp/game.bin".into()),
        battery,
        LoadOptions::default(),
    );
    let e = format!("{:#}", e.err().unwrap());
    assert!(e.contains("in memory"), "{e}");
    let battery = Battery::open(store.clone()).unwrap();
    let e = LibretroFrontend::<Xrgb>::load_content(
        Content::Bytes(vec![]),
        battery,
        LoadOptions::default(),
    );
    assert!(format!("{:#}", e.err().unwrap()).contains("empty fake ROM"));
    frames(&mut load::<Xrgb>(&store), 1);
}

/// libretro cores use the API on one thread at a time, but a frame must
/// not leave state behind for the next game.
#[test]
fn a_new_game_starts_clean() {
    let store = MemStore::default();
    let mut a = load::<Xrgb>(&store);
    frames(&mut a, 4);
    drop(a);
    let core = load::<Xrgb>(&MemStore::default());
    assert_eq!(dbg(&core).frames, 0);
}

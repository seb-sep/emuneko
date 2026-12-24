//! Nintendo DS emulation via upstream melonDS (`crates/melonds-sys`).
//!
//! melonDS hands back two separate 256x192 BGRA framebuffers (top and bottom
//! screens) and takes native 0..255 x 0..191 touch coordinates. `NdsCore`
//! composites the two screens into one RGBA8 [`Frame`] according to the active
//! [`ScreenLayout`] and maps normalized [`Pointer`] coordinates straight onto
//! the bottom screen's pixels.

use std::ffi::CString;
use std::ptr;

use anyhow::{Result, bail, ensure};

use super::NdsButton;
use crate::cores::{
    AudioFormat, Channels, Core, Frame, FrameOutput, Pointer, Rect, Samples, VideoSpec,
};
use crate::pad::PadState;
use crate::saves::{Battery, SaveInfo, Settle};

/// Width and height of one DS screen, in pixels.
pub const SCREEN_W: usize = 256;
pub const SCREEN_H: usize = 192;
const SCREEN_PIXELS: usize = SCREEN_W * SCREEN_H;

/// Exact DS refresh rate: 33,513,982 Hz / (355 * 263 * 6) ≈ 59.8261 Hz.
const FRAME_RATE: f64 = 33_513_982.0 / (355.0 * 263.0 * 6.0);
const DEFAULT_AUDIO_RATE: u32 = 48_000;

/// How the two 256x192 DS screens are arranged in the composited frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenLayout {
    /// Top on the left, bottom on the right (512x192). Fits landscape terminals.
    SideBySide,
    /// Top above bottom (256x384), like the physical handheld.
    TopBottom,
    /// Top screen only (256x192).
    TopOnly,
    /// Bottom (touch) screen only (256x192).
    BottomOnly,
}

impl ScreenLayout {
    fn next(self) -> Self {
        match self {
            ScreenLayout::TopBottom => ScreenLayout::SideBySide,
            ScreenLayout::SideBySide => ScreenLayout::TopOnly,
            ScreenLayout::TopOnly => ScreenLayout::BottomOnly,
            ScreenLayout::BottomOnly => ScreenLayout::TopBottom,
        }
    }

    fn label(self) -> &'static str {
        match self {
            ScreenLayout::SideBySide => "side-by-side",
            ScreenLayout::TopBottom => "top-bottom",
            ScreenLayout::TopOnly => "top screen",
            ScreenLayout::BottomOnly => "bottom screen",
        }
    }

    fn size(self) -> (usize, usize) {
        match self {
            ScreenLayout::SideBySide => (SCREEN_W * 2, SCREEN_H),
            ScreenLayout::TopBottom => (SCREEN_W, SCREEN_H * 2),
            ScreenLayout::TopOnly | ScreenLayout::BottomOnly => (SCREEN_W, SCREEN_H),
        }
    }

    /// Map a normalized pointer (`0.0..=1.0`) over the composited frame to
    /// bottom-screen coordinates (`0..256`, `0..192`), or `None` if the pointer
    /// is outside the touchscreen.
    fn touch_xy(self, p: Pointer) -> Option<(u16, u16)> {
        if !(0.0..=1.0).contains(&p.x) || !(0.0..=1.0).contains(&p.y) {
            return None;
        }
        let (nx, ny) = match self {
            ScreenLayout::SideBySide => {
                if p.x < 0.5 {
                    return None;
                }
                ((p.x - 0.5) * 2.0, p.y)
            }
            ScreenLayout::TopBottom => {
                if p.y < 0.5 {
                    return None;
                }
                (p.x, (p.y - 0.5) * 2.0)
            }
            ScreenLayout::BottomOnly => (p.x, p.y),
            ScreenLayout::TopOnly => return None,
        };
        let x = ((nx * SCREEN_W as f32).floor() as i32).clamp(0, (SCREEN_W - 1) as i32) as u16;
        let y = ((ny * SCREEN_H as f32).floor() as i32).clamp(0, (SCREEN_H - 1) as i32) as u16;
        Some((x, y))
    }
}

struct NdsSave {
    battery: Battery,
    settle: Settle,
    initial: Vec<u8>,
}

pub struct NdsCore {
    ctx: *mut melonds_sys::MelonNds,
    layout: ScreenLayout,
    video: Vec<u8>,
    audio_on: bool,
    audio_rate: u32,
    audio_i16: Vec<i16>,
    audio: Vec<f32>,
    save: Option<NdsSave>,
}

// SAFETY: `MelonNds` owns all of its state with no thread-local affinity once
// moved between threads (melonDS only sets `NDS::Current` during `RunFrame`).
unsafe impl Send for NdsCore {}

impl NdsCore {
    pub fn load(name: &str, rom: &[u8], battery: Battery) -> Result<Self> {
        ensure!(!rom.is_empty(), "empty NDS ROM");
        let rom_len = u32::try_from(rom.len()).map_err(|_| anyhow::anyhow!("NDS ROM too large"))?;
        let cname = CString::new(name.replace('\0', "")).unwrap_or_default();
        let (save_ptr, save_len) = match battery.stored() {
            Some(s) if !s.is_empty() => (
                s.as_ptr(),
                u32::try_from(s.len()).map_err(|_| anyhow::anyhow!("NDS save too large"))?,
            ),
            _ => (ptr::null(), 0),
        };

        // SAFETY: `rom` and `save` are valid for their lengths; melonDS copies
        // both into its own buffers during `melonds_create`.
        let ctx = unsafe {
            melonds_sys::melonds_create(
                rom.as_ptr(),
                rom_len,
                cname.as_ptr(),
                save_ptr,
                save_len,
                f64::from(DEFAULT_AUDIO_RATE),
            )
        };
        if ctx.is_null() {
            bail!("melonDS couldn't load the NDS ROM (not a valid .nds image)");
        }

        let mut core = NdsCore {
            ctx,
            layout: ScreenLayout::TopBottom,
            video: vec![0; SCREEN_W * SCREEN_H * 2 * 4],
            audio_on: true,
            audio_rate: DEFAULT_AUDIO_RATE,
            audio_i16: vec![0; 4096 * 2],
            audio: Vec::with_capacity(4096),
            save: None,
        };
        if let Some(mem) = core.save_bytes() {
            core.save = Some(NdsSave {
                settle: Settle::new(mem),
                initial: mem.to_vec(),
                battery,
            });
        }
        Ok(core)
    }

    fn save_bytes(&self) -> Option<&[u8]> {
        let mut len: u32 = 0;
        // SAFETY: `ctx` is live; the returned slice points into the cart's save
        // buffer and is valid until the next emulation step or drop.
        let ptr = unsafe { melonds_sys::melonds_save_data(self.ctx, &mut len) };
        (!ptr.is_null() && len > 0)
            .then(|| unsafe { std::slice::from_raw_parts(ptr, len as usize) })
    }

    fn persist(&mut self, now: bool) {
        let Some(mut save) = self.save.take() else {
            return;
        };
        // Clear melonDS's dirty flag (Settle tracks exact contents).
        unsafe { melonds_sys::melonds_take_save_dirty(self.ctx) };
        if let Some(mem) = self.save_bytes() {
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

    /// Composite the latest melonDS top & bottom BGRA framebuffers into
    /// `self.video` as packed RGBA8 according to `self.layout`.
    fn composite(&mut self) {
        let mut top_ptr: *const u32 = ptr::null();
        let mut bot_ptr: *const u32 = ptr::null();
        // SAFETY: `ctx` is live; `melonds_get_framebuffers` fills both pointers
        // with `256 * 192` u32 BGRA pixels each.
        let ok = unsafe {
            melonds_sys::melonds_get_framebuffers(self.ctx, &mut top_ptr, &mut bot_ptr)
        };
        let (w, h) = self.layout.size();
        self.video.resize(w * h * 4, 0);
        if !ok || top_ptr.is_null() || bot_ptr.is_null() {
            return;
        }
        let top = unsafe { std::slice::from_raw_parts(top_ptr, SCREEN_PIXELS) };
        let bot = unsafe { std::slice::from_raw_parts(bot_ptr, SCREEN_PIXELS) };

        match self.layout {
            ScreenLayout::SideBySide => {
                for y in 0..SCREEN_H {
                    let dst_row = &mut self.video[y * w * 4..(y + 1) * w * 4];
                    blit_bgra_row(&top[y * SCREEN_W..(y + 1) * SCREEN_W], &mut dst_row[..SCREEN_W * 4]);
                    blit_bgra_row(&bot[y * SCREEN_W..(y + 1) * SCREEN_W], &mut dst_row[SCREEN_W * 4..]);
                }
            }
            ScreenLayout::TopBottom => {
                blit_bgra_row(top, &mut self.video[..SCREEN_PIXELS * 4]);
                blit_bgra_row(bot, &mut self.video[SCREEN_PIXELS * 4..]);
            }
            ScreenLayout::TopOnly => {
                blit_bgra_row(top, &mut self.video);
            }
            ScreenLayout::BottomOnly => {
                blit_bgra_row(bot, &mut self.video);
            }
        }
    }

    fn key_mask(pad: PadState<NdsButton>) -> u32 {
        // Active-low 12-bit mask: bit cleared = pressed.
        // Order matches melonDS `NDS::SetKeyMask`:
        // 0:A 1:B 2:Select 3:Start 4:Right 5:Left 6:Up 7:Down 8:R 9:L 10:X 11:Y
        let mut mask: u32 = 0xFFF;
        let bits = [
            (NdsButton::A, 0),
            (NdsButton::B, 1),
            (NdsButton::Select, 2),
            (NdsButton::Start, 3),
            (NdsButton::Right, 4),
            (NdsButton::Left, 5),
            (NdsButton::Up, 6),
            (NdsButton::Down, 7),
            (NdsButton::R, 8),
            (NdsButton::L, 9),
            (NdsButton::X, 10),
            (NdsButton::Y, 11),
        ];
        for (btn, bit) in bits {
            if pad.contains(btn) {
                mask &= !(1 << bit);
            }
        }
        mask
    }
}

/// Convert little-endian BGRA (`0xAARRGGBB`) pixels to RGBA8 with alpha 0xFF.
fn blit_bgra_row(src: &[u32], dst: &mut [u8]) {
    for (&px, out) in src.iter().zip(dst.chunks_exact_mut(4)) {
        out[0] = (px >> 16) as u8;
        out[1] = (px >> 8) as u8;
        out[2] = px as u8;
        out[3] = 0xFF;
    }
}

fn save_label(size: usize) -> String {
    if size >= 1024 && size.is_multiple_of(1024) {
        format!("{}K", size / 1024)
    } else {
        format!("{size}B")
    }
}

impl Core for NdsCore {
    type Button = NdsButton;

    fn video(&self) -> VideoSpec {
        VideoSpec {
            // Larger than any layout so `VideoSpec::crop` keeps every layout
            // whole without cropping.
            visible: Rect {
                x: 0,
                y: 0,
                w: SCREEN_W * 2,
                h: SCREEN_H * 2,
            },
            frame_rate: FRAME_RATE,
            square_pixels: true,
        }
    }

    fn set_audio(&mut self, rate: Option<u32>) {
        match rate {
            Some(r) if r > 0 => {
                self.audio_on = true;
                if self.audio_rate != r {
                    self.audio_rate = r;
                    unsafe { melonds_sys::melonds_set_sample_rate(self.ctx, f64::from(r)) };
                }
            }
            _ => {
                self.audio_on = false;
                self.audio.clear();
                unsafe { melonds_sys::melonds_drain_audio(self.ctx) };
            }
        }
    }

    fn step(&mut self, pad: PadState<NdsButton>) -> Result<FrameOutput<'_>> {
        let mask = Self::key_mask(pad);
        unsafe {
            melonds_sys::melonds_set_keys(self.ctx, mask);
            melonds_sys::melonds_run_frame(self.ctx);
        }
        self.composite();
        self.persist(false);

        let audio = if self.audio_on {
            self.audio.clear();
            let max_frames = (self.audio_i16.len() / 2) as std::ffi::c_int;
            loop {
                let got = unsafe {
                    melonds_sys::melonds_read_audio(
                        self.ctx,
                        self.audio_i16.as_mut_ptr(),
                        max_frames,
                    )
                };
                if got <= 0 {
                    break;
                }
                let count = (got as usize) * 2;
                self.audio
                    .extend(self.audio_i16[..count].iter().map(|&v| f32::from(v) / 32768.0));
                if got < max_frames {
                    break;
                }
            }
            let format = AudioFormat {
                sample_rate: self.audio_rate,
                channels: Channels::Stereo,
            };
            Some(Samples::new(&self.audio, format)?)
        } else {
            unsafe { melonds_sys::melonds_drain_audio(self.ctx) };
            None
        };

        let (w, h) = self.layout.size();
        Ok(FrameOutput {
            video: Frame::packed(&self.video, w, h).expect("nds frame size"),
            audio,
        })
    }

    fn frame(&mut self) -> Frame<'_> {
        let (w, h) = self.layout.size();
        Frame::packed(&self.video, w, h).expect("nds frame size")
    }

    fn reset(&mut self) {
        unsafe { melonds_sys::melonds_reset(self.ctx) };
    }

    fn save(&self) -> Option<SaveInfo> {
        let s = self.save.as_ref()?;
        Some(SaveInfo::of(save_label(s.initial.len()), &s.battery))
    }

    fn emulator(&self) -> String {
        format!("melonDS {}", melonds_sys::VERSION)
    }

    fn snapshot(&mut self) -> Result<Vec<u8>> {
        let mut len: u32 = 0;
        let ptr = unsafe { melonds_sys::melonds_snapshot(self.ctx, &mut len) };
        ensure!(!ptr.is_null() && len > 0, "melonDS couldn't save the state");
        let out = unsafe { std::slice::from_raw_parts(ptr, len as usize) }.to_vec();
        unsafe { melonds_sys::melonds_free_buf(ptr) };
        Ok(out)
    }

    fn restore(&mut self, state: &[u8]) -> Result<()> {
        let len = u32::try_from(state.len()).map_err(|_| anyhow::anyhow!("snapshot too large"))?;
        let ok = unsafe { melonds_sys::melonds_restore(self.ctx, state.as_ptr(), len) };
        ensure!(
            ok,
            "melonDS refused the snapshot ({} bytes): damaged, or from another melonDS version",
            state.len()
        );
        unsafe { melonds_sys::melonds_drain_audio(self.ctx) };
        self.composite();
        Ok(())
    }

    fn status(&self) -> Option<String> {
        Some(self.layout.label().to_string())
    }

    fn has_pointer(&self) -> bool {
        true
    }

    fn set_pointer(&mut self, pointer: Option<Pointer>) {
        match pointer.and_then(|p| self.layout.touch_xy(p)) {
            Some((x, y)) => unsafe { melonds_sys::melonds_touch(self.ctx, x, y) },
            None => unsafe { melonds_sys::melonds_release_touch(self.ctx) },
        }
    }

    fn next_layout(&mut self) -> Option<&'static str> {
        self.layout = self.layout.next();
        self.composite();
        Some(self.layout.label())
    }
}

impl Drop for NdsCore {
    fn drop(&mut self) {
        self.persist(true);
        unsafe { melonds_sys::melonds_destroy(self.ctx) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_mapping_respects_layout() {
        // SideBySide: left half is top screen (ignored), right half is bottom screen.
        assert_eq!(
            ScreenLayout::SideBySide.touch_xy(Pointer { x: 0.25, y: 0.5 }),
            None
        );
        assert_eq!(
            ScreenLayout::SideBySide.touch_xy(Pointer { x: 0.5, y: 0.0 }),
            Some((0, 0))
        );
        assert_eq!(
            ScreenLayout::SideBySide.touch_xy(Pointer { x: 0.75, y: 0.5 }),
            Some((128, 96))
        );
        assert_eq!(
            ScreenLayout::SideBySide.touch_xy(Pointer { x: 1.0, y: 1.0 }),
            Some((255, 191))
        );

        // TopBottom: top half ignored, bottom half maps 0..255 x 0..191.
        assert_eq!(
            ScreenLayout::TopBottom.touch_xy(Pointer { x: 0.5, y: 0.25 }),
            None
        );
        assert_eq!(
            ScreenLayout::TopBottom.touch_xy(Pointer { x: 0.5, y: 0.75 }),
            Some((128, 96))
        );

        // BottomOnly: whole frame; TopOnly: never.
        assert_eq!(
            ScreenLayout::BottomOnly.touch_xy(Pointer { x: 0.5, y: 0.5 }),
            Some((128, 96))
        );
        assert_eq!(
            ScreenLayout::TopOnly.touch_xy(Pointer { x: 0.5, y: 0.5 }),
            None
        );
    }

    #[test]
    fn rejects_invalid_rom() {
        let bat = Battery::open(crate::saves::Detached).unwrap();
        assert!(NdsCore::load("bad.nds", &[0u8; 64], bat).is_err());
    }

    /// Minimal valid `.nds` image: ARM9 and ARM7 each execute `b .` (`0xEAFFFFFE`).
    fn minimal_nds_rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x4000];
        let put = |buf: &mut [u8], off: usize, v: u32| {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        put(&mut rom, 0x20, 0x0400); // ARM9 ROM offset
        put(&mut rom, 0x24, 0x0200_0000); // ARM9 entry
        put(&mut rom, 0x28, 0x0200_0000); // ARM9 RAM address
        put(&mut rom, 0x2C, 4); // ARM9 size
        put(&mut rom, 0x30, 0x0500); // ARM7 ROM offset
        put(&mut rom, 0x34, 0x0380_0000); // ARM7 entry
        put(&mut rom, 0x38, 0x0380_0000); // ARM7 RAM address
        put(&mut rom, 0x3C, 4); // ARM7 size
        put(&mut rom, 0x0400, 0xEAFF_FFFE); // ARM9: b .
        put(&mut rom, 0x0500, 0xEAFF_FFFE); // ARM7: b .
        rom
    }

    #[test]
    fn boots_steps_layouts_touch_and_snapshots() {
        let rom = minimal_nds_rom();
        let bat = Battery::open(crate::saves::Detached).unwrap();
        let mut core = NdsCore::load("minimal.nds", &rom, bat).unwrap();
        assert!(core.has_pointer());
        assert!(core.video().square_pixels);

        let out = core.step(PadState::default()).unwrap();
        assert_eq!((out.video.width(), out.video.height()), (256, 384));
        assert!(out.audio.is_some());

        // Touch + release and layout cycling.
        core.set_pointer(Some(Pointer { x: 0.5, y: 0.75 }));
        core.step(PadState::default()).unwrap();
        core.set_pointer(None);
        assert_eq!(core.next_layout(), Some("side-by-side"));
        let out = core.step(PadState::default()).unwrap();
        assert_eq!((out.video.width(), out.video.height()), (512, 192));

        // Snapshot round-trip and bad snapshot rejection.
        let state = core.snapshot().unwrap();
        assert!(!state.is_empty());
        core.restore(&state).unwrap();
        assert!(core.restore(b"not a melonDS savestate").is_err());
    }
}

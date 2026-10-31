//! The boundary between an emulator core and the frontend.
//!
//! A [`Core`] takes one controller snapshot per frame and hands back a video
//! [`Frame`] plus that frame's audio [`Samples`]. Renderers, audio output and
//! input only see these types, never the emulator behind them, so any core
//! that can produce RGBA8 pixels and f32 PCM can be plugged in.

use anyhow::{Result, bail, ensure};

use crate::input::{PadButton, PadState};

// --------------------------------------------------------------------------
// Video
// --------------------------------------------------------------------------

/// Bytes per pixel. The format is fixed: RGBA8 (bytes R, G, B, A), sRGB.
/// Alpha is ignored; frames are treated as opaque.
pub const BYTES_PER_PIXEL: usize = 4;

/// A rectangle in pixels, used to pick the visible part of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

/// A borrowed, strided RGBA8 image.
///
/// Pixel `(x, y)` occupies bytes `y * pitch + x * 4 .. + 4`. Rows run top to
/// bottom; each row holds `width` pixels followed by optional padding up to
/// `pitch` bytes. The constructor checks the layout once, so readers can
/// index without re-validating.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
    pitch: usize,
}

impl<'a> Frame<'a> {
    /// `pitch` is the distance in bytes from the start of one row to the
    /// next. Requires `pitch >= width * 4` and enough data for every row; the
    /// last row's padding need not exist (so cropped views can end early).
    pub fn new(data: &'a [u8], width: usize, height: usize, pitch: usize) -> Result<Self> {
        ensure!(width > 0 && height > 0, "empty frame ({width}x{height})");
        let row = width * BYTES_PER_PIXEL;
        ensure!(
            pitch >= row,
            "pitch {pitch} B is shorter than a {width}-pixel row ({row} B)"
        );
        let need = pitch * (height - 1) + row;
        ensure!(
            data.len() >= need,
            "{width}x{height} frame with pitch {pitch} needs {need} B, got {}",
            data.len()
        );
        Ok(Self {
            data,
            width,
            height,
            pitch,
        })
    }

    /// A tightly packed frame: `pitch == width * 4`.
    pub fn packed(data: &'a [u8], width: usize, height: usize) -> Result<Self> {
        Self::new(data, width, height, width * BYTES_PER_PIXEL)
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// Row `y`: exactly `width * 4` bytes, padding excluded.
    pub fn row(&self, y: usize) -> &'a [u8] {
        let start = y * self.pitch;
        &self.data[start..start + self.width * BYTES_PER_PIXEL]
    }

    /// A zero-copy view of `r`, keeping the same pitch.
    pub fn crop(&self, r: Rect) -> Result<Frame<'a>> {
        if r.w == 0 || r.h == 0 || r.x + r.w > self.width || r.y + r.h > self.height {
            bail!(
                "crop {}x{}+{}+{} is outside the {}x{} frame",
                r.w,
                r.h,
                r.x,
                r.y,
                self.width,
                self.height
            );
        }
        let start = r.y * self.pitch + r.x * BYTES_PER_PIXEL;
        Frame::new(&self.data[start..], r.w, r.h, self.pitch)
    }
}

/// What a core's video looks like, known before the first frame. The frame
/// size itself isn't here: a core may change resolution mid-game, so
/// consumers take it from each [`Frame`].
#[derive(Clone, Copy, Debug)]
pub struct VideoSpec {
    /// The part of the frame normally shown (e.g. without NES overscan).
    pub visible: Rect,
    /// Frames per second.
    pub frame_rate: f64,
}

// --------------------------------------------------------------------------
// Audio
// --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
    Mono,
    #[allow(dead_code)] // no stereo core yet
    Stereo,
}

impl Channels {
    pub fn count(self) -> usize {
        match self {
            Channels::Mono => 1,
            Channels::Stereo => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    /// Sample frames per second.
    pub sample_rate: u32,
    pub channels: Channels,
}

/// PCM produced by one emulated frame.
///
/// Samples are f32, interleaved (`L, R, L, R` for stereo), nominally in
/// `[-1.0, 1.0]`. Cores may overshoot; consumers clamp at the output.
#[derive(Clone, Copy, Debug)]
pub struct Samples<'a> {
    data: &'a [f32],
    format: AudioFormat,
}

impl<'a> Samples<'a> {
    /// Requires a whole number of sample frames.
    pub fn new(data: &'a [f32], format: AudioFormat) -> Result<Self> {
        let ch = format.channels.count();
        ensure!(
            data.len().is_multiple_of(ch),
            "{} samples isn't a whole number of {ch}-channel frames",
            data.len()
        );
        Ok(Self { data, format })
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    /// Raw interleaved samples, not clamped.
    pub fn interleaved(&self) -> &'a [f32] {
        self.data
    }

    /// One value per sample frame (channels averaged), clamped to `[-1, 1]`.
    pub fn mono(&self) -> impl Iterator<Item = f32> + 'a {
        let ch = self.format.channels.count();
        self.data
            .chunks_exact(ch)
            .map(move |f| (f.iter().sum::<f32>() / ch as f32).clamp(-1.0, 1.0))
    }
}

// --------------------------------------------------------------------------
// The core trait
// --------------------------------------------------------------------------

/// Everything one call to [`Core::step`] produces.
pub struct FrameOutput<'a> {
    pub video: Frame<'a>,
    /// `None` when audio is off (see [`Core::set_audio`]).
    pub audio: Option<Samples<'a>>,
}

/// An emulator, as the frontend sees it.
pub trait Core {
    /// The console's controller buttons (see [`PadButton`]).
    type Button: PadButton;

    fn video(&self) -> VideoSpec;

    /// Ask for audio at `rate` Hz, or `None` to skip audio entirely (muted,
    /// headless). A core that can't resample reports its own rate in the
    /// returned [`Samples::format`].
    fn set_audio(&mut self, rate: Option<u32>);

    /// Emulate one frame with `pad` held for its duration.
    fn step(&mut self, pad: PadState<Self::Button>) -> Result<FrameOutput<'_>>;

    /// The most recent frame again, without emulating (redraw while paused or
    /// after a resize).
    fn frame(&mut self) -> Frame<'_>;

    /// Soft reset (the console's reset button).
    fn reset(&mut self);
}

/// The part of `frame` to show: `spec.visible` unless `full`, falling back to
/// the whole frame if the core changed resolution and the rect no longer fits.
pub fn visible<'a>(frame: Frame<'a>, spec: &VideoSpec, full: bool) -> Frame<'a> {
    if full {
        return frame;
    }
    frame.crop(spec.visible).unwrap_or(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3x2 image where each pixel's red byte is its index.
    fn img(pitch: usize) -> Vec<u8> {
        let mut v = vec![0xEE; pitch * 2];
        for y in 0..2 {
            for x in 0..3 {
                v[y * pitch + x * 4] = (y * 3 + x) as u8;
            }
        }
        v
    }

    #[test]
    fn rows_skip_padding() {
        let data = img(16);
        let f = Frame::new(&data, 3, 2, 16).unwrap();
        assert_eq!(f.row(1).len(), 12);
        assert_eq!(f.row(1)[0], 3);
        assert_eq!(f.row(1)[8], 5);
    }

    #[test]
    fn crop_is_a_view() {
        let data = img(16);
        let f = Frame::new(&data, 3, 2, 16).unwrap();
        let c = f
            .crop(Rect {
                x: 1,
                y: 1,
                w: 2,
                h: 1,
            })
            .unwrap();
        assert_eq!((c.width(), c.height()), (2, 1));
        assert_eq!(c.row(0)[0], 4);
        assert_eq!(c.row(0)[4], 5);
        assert!(
            f.crop(Rect {
                x: 2,
                y: 0,
                w: 2,
                h: 1
            })
            .is_err()
        );
    }

    #[test]
    fn rejects_bad_layouts() {
        let data = img(12);
        assert!(Frame::packed(&data, 3, 2).is_ok());
        assert!(Frame::new(&data, 3, 2, 8).is_err()); // pitch < row
        assert!(Frame::packed(&data, 3, 3).is_err()); // too short
        assert!(Frame::packed(&data, 0, 2).is_err());
        // Last row's padding may be missing: 16 B first row + 12 B last row.
        let padded = img(16);
        assert!(Frame::new(&padded[..28], 3, 2, 16).is_ok());
        assert!(Frame::new(&padded[..27], 3, 2, 16).is_err());
    }

    #[test]
    fn samples_downmix_and_clamp() {
        let fmt = AudioFormat {
            sample_rate: 48_000,
            channels: Channels::Stereo,
        };
        let s = Samples::new(&[1.0, 0.0, 2.0, 2.0], fmt).unwrap();
        assert_eq!(s.mono().collect::<Vec<_>>(), [0.5, 1.0]);
        assert!(Samples::new(&[0.0; 3], fmt).is_err());
    }
}
